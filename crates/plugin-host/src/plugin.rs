use craft_plugin::{CoreCall, RasterCall};
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use craft_plugin::{AppEvent, ControlsReply, Invoke, Overlay, PanelReply, Trigger};
use craft_plugin::{
    Call, Contributions, FrameDesc, HookKind, HookReply, Layout, LogLevel, Manifest, Outcome, Permission, Pixel, Plan, PlanImage, PlanPass, RasterCx,
    Rect, Rendered, TaskState, Value, Window,
};
use rayon::prelude::*;
use serde::de::DeserializeOwned;

use crate::host::{CallHost, CoreCallHost, CoreHost, Headless, Origin, RasterCallHost};
use crate::journal::{LogLine, LogPage};
use crate::kernels::{self, Image, Step};
use crate::registry::{Bundle, Refusal};
use crate::runtime::{Engine, Staged};

const MIN_BAND_ROWS: usize = 64;
const STAGED_BYTES: usize = 1 << 30;
const SEPARATE_INSTANCES_LEVEL: u32 = 2;

mod frames {
    use super::Pixel;
    use std::ops::Range;
    use std::sync::Mutex;

    const KEPT: usize = 2;
    const KEPT_BYTES: usize = 128 << 20;

    type Entry = (Vec<Pixel>, Range<usize>);

    pub(super) struct Pool {
        kept: Vec<Entry>,
        count: usize,
        bytes: usize,
    }

    static POOL: Mutex<Pool> = Mutex::new(Pool::new(KEPT, KEPT_BYTES));

    fn size(buffer: &Vec<Pixel>) -> usize {
        buffer.capacity() * size_of::<Pixel>()
    }

    impl Pool {
        pub(super) const fn new(count: usize, bytes: usize) -> Self {
            Self { kept: Vec::new(), count, bytes }
        }

        /// Takes a buffer of `len` pixels and the pixel range that may be non-zero; everything outside that range is zero.
        pub(super) fn take(&mut self, len: usize) -> Entry {
            let best =
                self.kept.iter().enumerate().filter(|(_, entry)| entry.0.len() == len).min_by_key(|(_, entry)| entry.1.len()).map(|(at, _)| at);
            match best {
                Some(at) => self.kept.swap_remove(at),
                None => {
                    self.kept.clear();
                    (vec![[0.0; 4]; len], 0..0)
                }
            }
        }

        /// Keeps a buffer whose pixels outside `dirty` are zero. It evicts dirtier entries only when it will then be admitted.
        pub(super) fn give(&mut self, buffer: Vec<Pixel>, dirty: Range<usize>) {
            if buffer.is_empty() || buffer.capacity() > 2 * buffer.len() {
                return;
            }
            let mut order: Vec<usize> = (0..self.kept.len()).collect();
            order.sort_by_key(|&at| std::cmp::Reverse(self.kept[at].1.len()));
            let mut evicted = Vec::new();
            let mut held = self.kept.len();
            let mut used: usize = self.kept.iter().map(|entry| size(&entry.0)).sum();
            for at in order {
                if held < self.count && used + size(&buffer) <= self.bytes {
                    break;
                }
                if self.kept[at].1.len() <= dirty.len() {
                    return;
                }
                held -= 1;
                used -= size(&self.kept[at].0);
                evicted.push(at);
            }
            if held >= self.count || used + size(&buffer) > self.bytes {
                return;
            }
            evicted.sort_unstable_by(|a, b| b.cmp(a));
            for at in evicted {
                self.kept.swap_remove(at);
            }
            self.kept.push((buffer, dirty));
        }

        pub(super) fn held(&self) -> usize {
            self.kept.len()
        }
    }

    pub(super) fn take(len: usize) -> (Vec<Pixel>, Range<usize>) {
        POOL.lock().map_or_else(|_| (vec![[0.0; 4]; len], 0..0), |mut pool| pool.take(len))
    }

    pub(super) fn give(buffer: Vec<Pixel>, dirty: Range<usize>) {
        if let Ok(mut pool) = POOL.lock() {
            pool.give(buffer, dirty);
        }
    }

    /// Returns a buffer whose content is unknown.
    pub(super) fn give_used(buffer: Vec<Pixel>) {
        let len = buffer.len();
        give(buffer, 0..len);
    }

    pub(super) fn held() -> usize {
        POOL.lock().map_or(0, |pool| pool.held())
    }
}

#[doc(hidden)]
pub fn pooled_generator_buffers() -> usize {
    frames::held()
}

fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub fn validate(manifest: &Manifest, contributions: &Contributions) -> Result<(), String> {
    if manifest.id.starts_with("ec.") {
        return Err("plugin ids starting with `ec.` are reserved for built-in effects".into());
    }
    if let Some(built) = contributions.api.filter(|built| *built > manifest.effective_api()) {
        return Err(format!(
            "plugin.json asks for api {}, but the plugin was built with the api {built} SDK; set \"api\": {built}",
            manifest.effective_api()
        ));
    }
    match contributions.effects.iter().find(|e| !plain_id(&e.id)) {
        Some(effect) => Err(format!("effect id `{}` may only use lower case letters, digits, `-` and `_`", effect.id)),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PluginError {
    #[error("the plugin could not be loaded: {0}")]
    Load(String),
    #[error("the plugin stopped: {0}")]
    Trap(String),
    #[error("{0}")]
    Failed(String),
    #[error("the plugin sent a reply this app does not understand: {0}")]
    Protocol(String),
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("the render was called off")]
    Cancelled,
}

/// Cache writes of one call held apart from the plugin's cache (see [`Plugin::call_staged`]).
#[derive(Default)]
pub struct Memo(Staged);

#[cfg_attr(target_family = "wasm", expect(dead_code, reason = "no engine reads pixels in the web build"))]
pub(crate) struct Scope<'a> {
    pub cancel: Option<Arc<AtomicBool>>,
    pub memo: Option<&'a Staged>,
    pub dispatch: Dispatch<'a>,
}

/// How a call entered the kit: on one of the app's lanes, which may wait for an answer the app gives later, or blocking.
#[derive(Clone, Copy)]
pub(crate) enum Dispatch<'a> {
    Lane(&'a crate::Tickets),
    Blocking,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Instance {
    Main,
    Tool,
    Pooled,
    Hook,
}

pub(crate) enum Io<'a> {
    None,
    InPlace(&'a mut [Pixel]),
    Region { input: &'a [Pixel], output: &'a mut [Pixel], skip: usize },
    Render { input: &'a [Pixel], out: &'a mut [Pixel], at: Rect, blank: bool },
    Draw { out: &'a mut [Pixel], at: Rect },
    Pass { src: &'a [Pixel], aux: &'a [Pixel], out: &'a mut [Pixel] },
}

impl Image<'_> {
    fn window(&self, band: Window, reach: Option<u32>) -> Window {
        let (height, out_height) = (u64::from(self.size[1]), u64::from(band.size[1]).max(1));
        let Some(reach) = reach.map(u64::from) else { return Window { size: self.size, first_row: 0, rows: self.size[1] } };
        let first = (u64::from(band.first_row) * height / out_height).saturating_sub(reach).min(height);
        let end = ((u64::from(band.first_row) + u64::from(band.rows)) * height).div_ceil(out_height).saturating_add(reach).min(height);
        Window { size: self.size, first_row: first as u32, rows: end.saturating_sub(first) as u32 }
    }

    fn held(&self, window: Window) -> &[Pixel] {
        let width = self.size[0] as usize;
        &self.pixels[window.first_row as usize * width..(window.first_row + window.rows) as usize * width]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub interactive: Duration,
    pub work: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { interactive: Duration::from_secs(2), work: Duration::from_secs(60) }
    }
}

struct Failed {
    inputs: u64,
    error: PluginError,
}

pub struct Plugin {
    manifest: Manifest,
    engine: Arc<Engine>,
    limits: Limits,
    contributions: Contributions,
    warned_gradients: Mutex<HashMap<String, u64>>,
    idle: crate::idle::Idle,
    failures: Mutex<HashMap<(String, u64), Failed>>,
}

impl Plugin {
    pub fn load(bundle: &Bundle, grants: BTreeSet<Permission>, data_dir: PathBuf, limits: Limits) -> Result<Plugin, PluginError> {
        let digest = bundle.digest().map_err(|e| PluginError::Load(e.to_string()))?;
        Plugin::open(bundle, &digest, grants, data_dir, limits)
    }

    pub fn open(bundle: &Bundle, digest: &str, grants: BTreeSet<Permission>, data_dir: PathBuf, limits: Limits) -> Result<Plugin, PluginError> {
        let engine = Engine::open(bundle, digest, grants, data_dir, None, limits)?;
        Plugin::described(bundle.manifest.clone(), &bundle.dir, engine, limits)
    }

    pub fn open_with_protected_paths(
        bundle: &Bundle,
        digest: &str,
        grants: BTreeSet<Permission>,
        data_dir: PathBuf,
        limits: Limits,
        protected_paths: Vec<PathBuf>,
    ) -> Result<Plugin, PluginError> {
        let engine = Engine::open(bundle, digest, grants, data_dir, Some(protected_paths), limits)?;
        Plugin::described(bundle.manifest.clone(), &bundle.dir, engine, limits)
    }

    #[cfg(all(feature = "testing", not(target_family = "wasm")))]
    pub fn in_process(
        manifest: Manifest,
        plugin: craft_plugin::Plugin,
        dir: PathBuf,
        data_dir: PathBuf,
        limits: Limits,
    ) -> Result<Plugin, PluginError> {
        let engine = Engine::in_process(plugin, &manifest.id, dir.clone(), manifest.permissions.clone(), data_dir, limits);
        Plugin::described(manifest, &dir, engine, limits)
    }

    fn described(manifest: Manifest, dir: &Path, engine: Arc<Engine>, limits: Limits) -> Result<Plugin, PluginError> {
        let mut plugin = Plugin {
            manifest,
            engine,
            limits,
            contributions: Contributions::default(),
            warned_gradients: Mutex::default(),
            failures: Mutex::default(),
            idle: crate::idle::Idle::default(),
        };
        let kept = plugin.engine.described().and_then(|reply| parse::<Contributions>(&reply).ok().filter(|found| found.check().is_ok()));
        plugin.contributions = match kept {
            Some(contributions) => contributions,
            None => {
                let seen = plugin.engine.journal().latest();
                let reply = plugin.answer(&Call::Core(CoreCall::Describe), Io::None, CallHost::Core(&mut Headless), None, None, Dispatch::Blocking);
                let answered = reply.as_deref().map_err(Clone::clone).and_then(parse).map_err(|error| match error {
                    PluginError::Failed(why) => PluginError::Load(why),
                    other => other,
                });
                let contributions: Contributions = plugin.logged(&Call::Core(CoreCall::Describe), seen, answered)?;
                contributions.check().map_err(PluginError::Load)?;
                if let Ok(reply) = reply {
                    plugin.engine.keep_described(&reply);
                }
                contributions
            }
        };
        plugin.contributions.check_settings(plugin.manifest.settings.as_deref()).map_err(PluginError::Load)?;
        plugin.engine.know_tasks(plugin.contributions.tasks.iter().map(|task| task.id.clone()).collect());
        plugin.idle = crate::idle::Idle::new(&plugin.contributions.timers);
        let (words, unread) = crate::locale::localise(&plugin.manifest, dir, &mut plugin.contributions);
        plugin.engine.keep_words(words);
        plugin.contributions.warnings().into_iter().chain(unread).for_each(|warning| plugin.warn(warning));
        Ok(plugin)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn module_digest(&self) -> Option<&str> {
        self.engine.module_digest()
    }

    pub fn granted(&self, permission: Permission) -> bool {
        self.engine.granted(permission)
    }

    pub fn started(&self) -> bool {
        self.engine.started()
    }

    pub fn failure(&self) -> Option<String> {
        self.engine.failure()
    }

    pub fn cached(&self, key: &str) -> Option<std::sync::Arc<[u8]>> {
        self.engine.cached(key)
    }

    pub fn image(&self, key: &str) -> Option<std::sync::Arc<crate::images::PluginImage>> {
        self.engine.image(key)
    }

    pub fn cache_generation(&self) -> u64 {
        self.engine.cache_generation()
    }

    pub fn uncache(&self, key: &str) {
        self.engine.uncache(key);
    }

    pub fn warn_dropped_stops(&self, effect: &str, param: &str, value: &craft_plugin::Value) {
        let key = format!("{effect}/{param}");
        let Ok(mut warned) = self.warned_gradients.lock() else { return };
        let craft_plugin::Value::Gradient(gradient) = value else { return };
        let dropped = gradient.dropped_stops();
        if dropped == 0 {
            warned.remove(&key);
            return;
        }
        let mut hasher = DefaultHasher::new();
        format!("{gradient:?}").hash(&mut hasher);
        if warned.insert(key, hasher.finish()) != Some(hasher.finish()) {
            let limit = craft_plugin::MAX_GRADIENT_STOPS;
            self.engine.journal().push(
                LogLevel::Warn,
                format!("effect `{effect}`: gradient parameter `{param}` has {dropped} stops beyond the limit of {limit}; the plugin received only the first {limit} colour and opacity stops"),
            );
        }
    }

    pub fn contributions(&self) -> &Contributions {
        &self.contributions
    }

    pub fn words(&self) -> Option<&craft_plugin::Words> {
        self.engine.words()
    }

    /// Asks the plugin before a save or export to `path`. A plugin that did not declare `kind` is not called.
    /// Runs a command with how it was called and what was clicked or selected; returns what the command returns.
    pub fn run_command(&self, host: &mut dyn CoreCallHost, command: &str, invoke: Invoke) -> Result<serde_json::Value, PluginError> {
        self.call(&Call::Core(CoreCall::Command { command: command.into(), invoke }), None, CallHost::Core(host))
    }

    /// Tells the plugin's listeners about an app event. A plugin that listens to no such topic is not called.
    pub fn event(&self, host: &mut dyn CoreCallHost, event: AppEvent, invoke: Invoke) -> Result<(), PluginError> {
        if !self.contributions.listens.contains(&event.topic()) {
            return Ok(());
        }
        self.call(&Call::Core(CoreCall::Event { invoke: Invoke { from: Trigger::Event(event), ..invoke } }), None, CallHost::Core(host))
    }

    /// The plugin's timers due at `now` (any fixed clock the app keeps), each at most once however many ticks passed,
    /// leaving out a timer whose last run has not finished. The first call only starts the clock.
    pub fn due_timers(&self, now: Duration) -> Vec<String> {
        self.idle.due(now)
    }

    /// When [`Plugin::due_timers`] next has something to give; `Some(0)` before the clock starts, `None` with no timers.
    pub fn next_timer(&self) -> Option<Duration> {
        self.idle.next_due()
    }

    /// Runs timer `name`. Returns `Ok(false)` without calling the plugin when the same timer is still running.
    pub fn timer(&self, host: &mut dyn CoreCallHost, name: &str, invoke: Invoke) -> Result<bool, PluginError> {
        if !self.idle.declared(name) {
            return Err(PluginError::Failed(format!("the plugin declares no timer `{name}`")));
        }
        let Some(_running) = self.idle.start(name) else { return Ok(false) };
        self.call::<()>(&Call::Core(CoreCall::Timer { invoke: Invoke { from: Trigger::Timer(name.into()), ..invoke } }), None, CallHost::Core(host))?;
        Ok(true)
    }

    pub fn hook(&self, host: &mut dyn CoreCallHost, kind: HookKind, path: &str) -> Result<HookReply, PluginError> {
        self.hook_files(host, kind, path, &[])
    }

    /// [`Plugin::hook`] naming the files the moment made, such as the outputs of [`HookKind::AfterRender`]. Each hook
    /// call runs on a fresh instance of its own, so it never waits on a panel or command call and keeps no state.
    pub fn hook_files(&self, host: &mut dyn CoreCallHost, kind: HookKind, path: &str, files: &[String]) -> Result<HookReply, PluginError> {
        if !self.contributions.hooks.contains(&kind) {
            return Ok(HookReply::Continue);
        }
        self.call(&Call::Core(CoreCall::Hook { kind, path: path.into(), files: files.to_vec() }), None, CallHost::Core(host))
    }

    /// Whether `effect` declares that it changes nothing at these param values, so its input can be used as is.
    pub fn passes_through(&self, effect: &str, params: &BTreeMap<String, Value>) -> bool {
        self.contributions.effects.iter().any(|spec| spec.id == effect && spec.is_identity(params))
    }

    pub fn call<R: DeserializeOwned + 'static>(&self, call: &Call, pixels: Option<&mut [Pixel]>, host: CallHost<'_>) -> Result<R, PluginError> {
        if matches!(call, Call::Raster(RasterCall::Render { .. })) {
            return Err(PluginError::Failed("a render call stages its frame through Plugin::render; call render".into()));
        }
        let io = pixels.map_or(Io::None, Io::InPlace);
        self.exchange(call, io, host, None, None)
    }

    /// [`Plugin::call`] from one of the app's lanes: a command, file dialog or form the app answers `Later` blocks this
    /// thread until [`crate::lifecycle::Lifecycle::answer`] answers its ticket, the plugin stops or the project closes.
    pub fn call_on_lane<R: DeserializeOwned + 'static>(
        &self,
        call: &Call,
        pixels: Option<&mut [Pixel]>,
        host: CallHost<'_>,
        tickets: &crate::Tickets,
    ) -> Result<R, PluginError> {
        if matches!(call, Call::Raster(RasterCall::Render { .. })) {
            return Err(PluginError::Failed("a render call stages its frame through Plugin::render; call render".into()));
        }
        let io = pixels.map_or(Io::None, Io::InPlace);
        self.exchange_on(call, io, host, None, None, Dispatch::Lane(tickets))
    }

    /// [`Plugin::call`] whose cache writes and removals go to `memo` instead of the plugin's
    /// cache: [`Plugin::cached_in`] reads them back, and [`Plugin::keep`] makes them visible
    /// to every later call.
    pub fn call_staged<R: DeserializeOwned + 'static>(&self, call: &Call, host: CallHost<'_>, memo: &Memo) -> Result<R, PluginError> {
        if matches!(call, Call::Raster(RasterCall::Render { .. })) {
            return Err(PluginError::Failed("a render call stages its frame through Plugin::render; call render".into()));
        }
        self.exchange(call, Io::None, host, Some(&memo.0), None)
    }

    pub fn cached_in(&self, memo: &Memo, key: &str) -> Option<std::sync::Arc<[u8]>> {
        self.engine.cached_in(&memo.0, key)
    }

    pub fn keep(&self, memo: Memo) {
        self.engine.commit(memo.0);
    }

    /// When the host's call-off flag stops this call it returns `PluginError::Cancelled`. On that or any other error
    /// `pixels` is exactly as it was and no cache write of the call is kept; the journal's errors are untouched by a
    /// cancelled call.
    ///
    /// A failure is remembered for the effect instance (`cx.instance`): the same render is answered with that error
    /// without running the plugin, until `cx`, `layout`, `area`, `pixels` or the plugin's cache change.
    pub fn render<H: RasterCallHost>(
        &self,
        effect: &str,
        cx: &RasterCx,
        layout: &Layout,
        area: Option<Rect>,
        pixels: &mut Vec<Pixel>,
        make_host: impl Fn() -> H + Sync,
    ) -> Result<Rect, PluginError> {
        let key = (effect.to_string(), cx.instance);
        let inputs = |pixels: &[Pixel]| {
            let mut hasher = DefaultHasher::new();
            serde_json::to_vec(&(cx, layout, area)).unwrap_or_default().hash(&mut hasher);
            self.cache_generation().hash(&mut hasher);
            bytemuck::cast_slice::<Pixel, u8>(pixels).hash(&mut hasher);
            hasher.finish()
        };
        let failures = || self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let remembered = failures().get(&key).map(|failed| (failed.inputs, failed.error.clone()));
        let before = remembered.map(|(failed, error)| (failed, error, inputs(pixels)));
        if let Some((failed, error, now)) = &before
            && failed == now
        {
            return Err(error.clone());
        }
        let rendered = self.render_once(effect, cx, layout, area, pixels, make_host);
        match &rendered {
            Ok(_) => {
                failures().remove(&key);
            }
            Err(PluginError::Cancelled) => {}
            Err(PluginError::Trap(why)) if why.contains("time limit") => {}
            Err(error) => {
                let inputs = before.map_or_else(|| inputs(pixels), |(_, _, now)| now);
                failures().insert(key, Failed { inputs, error: error.clone() });
            }
        }
        rendered
    }

    /// Why the last render of this effect instance failed, until a render of it succeeds.
    pub fn render_error(&self, effect: &str, instance: u64) -> Option<String> {
        let failures = self.failures.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        failures.get(&(effect.to_string(), instance)).map(|failed| failed.error.to_string())
    }

    fn render_once<H: RasterCallHost>(
        &self,
        effect: &str,
        cx: &RasterCx,
        layout: &Layout,
        area: Option<Rect>,
        pixels: &mut Vec<Pixel>,
        make_host: impl Fn() -> H + Sync,
    ) -> Result<Rect, PluginError> {
        let (width, height) = (cx.size[0] as usize, cx.size[1] as usize);
        if cx.size.iter().any(|&side| i32::try_from(side).is_err()) {
            return Err(PluginError::Failed(format!(
                "a {width}x{height} frame is larger than a plugin can address; each side must be under {} pixels",
                1u64 << 31
            )));
        }
        if pixels.len() != width.saturating_mul(height) {
            return Err(PluginError::Protocol(format!("{} pixels for a {width}x{height} frame", pixels.len())));
        }
        let full = Rect::of_size(cx.size);
        if self.passes_through(effect, &cx.params) {
            return Ok(full);
        }
        let separate = self.contributions.separate_input;
        let mut area = area.map_or(full, |area| area.clipped(cx.size));
        let pointwise = layout.reach == Some(0) && !(separate && layout.maps_input);
        let ignores = layout.ignores_input && separate;
        if !separate {
            (area.left, area.right) = (full.left, full.right);
        }
        if pixels.is_empty() || area.is_empty() {
            *pixels = Vec::new();
            return Ok(area);
        }
        let (rows, out_width) = (area.height() as usize, area.width() as usize);
        let bands = (rows / MIN_BAND_ROWS).clamp(1, rayon::current_num_threads());
        let even_rows = rows.div_ceil(bands);
        let memo = Staged::default();
        let ends = Instant::now().checked_add(self.limits.work);
        if pointwise && out_width == width && !ignores {
            let (top, bottom) = (area.top as usize, area.bottom as usize);
            let call = |band: usize, rows: &[Pixel]| {
                let frame = FrameDesc {
                    width: cx.size[0],
                    height: (rows.len() / width) as u32,
                    origin: [0, (top + band * even_rows) as u32],
                    ..Default::default()
                };
                Call::Raster(RasterCall::Render { effect: effect.into(), cx: cx.clone(), frame })
            };
            let (mut kept, _) = frames::take((bottom - top) * width);
            kept.copy_from_slice(&pixels[top * width..bottom * width]);
            let drawn = pixels[top * width..bottom * width]
                .par_chunks_mut(even_rows * width)
                .enumerate()
                .map(|(band, rows)| {
                    let mut host = make_host();
                    let reply = self.exchange(&call(band, rows), Io::InPlace(rows), CallHost::Raster(&mut host), Some(&memo), ends)?;
                    host.finish(rows);
                    let first = (top + band * even_rows) as i32;
                    Ok(drawn_in(reply, Rect { top: first, bottom: first + (rows.len() / width) as i32, ..area }))
                })
                .collect::<Result<Vec<Rect>, PluginError>>()
                .and_then(|drawn| self.commit(memo, &make_host()).map(|()| drawn));
            let drawn = match drawn {
                Ok(drawn) => drawn,
                Err(error) => {
                    pixels[top * width..bottom * width].copy_from_slice(&kept);
                    frames::give_used(kept);
                    return Err(error);
                }
            };
            frames::give_used(kept);
            pixels.truncate(bottom * width);
            pixels.drain(..top * width);
            let unknown = 0..pixels.len();
            return Ok(cropped(pixels, area, &drawn, unknown));
        }
        let reach = layout.reach.map(|reach| reach as usize);
        let band_rows = match reach {
            _ if separate && layout.maps_input => even_rows,
            Some(_) if ignores => even_rows,
            Some(reach) if separate => copied_band_rows(area, height, width, reach, bands, STAGED_BYTES),
            Some(reach) if even_rows.max(reach + 1) + 2 * reach < rows => even_rows.max(reach + 1),
            _ => rows,
        };
        let input: &[Pixel] = pixels;
        let starts_blank = separate && (ignores || !pointwise);
        let (mut output, dirty) = frames::take(out_width * rows);
        if pointwise && !ignores {
            for (shown, row) in output.chunks_exact_mut(out_width).zip(input.chunks_exact(width).skip(area.top as usize)) {
                shown.copy_from_slice(&row[area.left as usize..area.right as usize]);
            }
        }
        let wide = AtomicBool::new(false);
        let drawn = output.par_chunks_mut(band_rows * out_width).enumerate().map(|(band, written)| {
            let top = area.top + (band * band_rows) as i32;
            let out = Rect { top, bottom: top + (written.len() / out_width) as i32, ..area };
            if starts_blank {
                let base = band * band_rows * out_width;
                let (from, to) = (dirty.start.saturating_sub(base).min(written.len()), dirty.end.saturating_sub(base).min(written.len()));
                written[from..to].fill([0.0; 4]);
            }
            let (first, held): (usize, &[Pixel]) = if ignores {
                (top as usize, &[])
            } else {
                let needed = match (layout.maps_input && separate, layout.reach) {
                    (true, _) => self.exchange::<Rect>(
                        &Call::Raster(RasterCall::Input { effect: effect.into(), cx: cx.clone(), out }),
                        Io::None,
                        CallHost::Raster(&mut make_host()),
                        Some(&memo),
                        ends,
                    )?,
                    (false, Some(reach)) => out.grown(reach),
                    (false, None) => full,
                };
                let needed = needed.union(out).clipped(cx.size);
                (needed.top as usize, &input[needed.top as usize * width..needed.bottom as usize * width])
            };
            let last = first + held.len() / width;
            let mut host = make_host();
            let reply = if !separate {
                let frame = FrameDesc { width: cx.size[0], height: (last - first) as u32, origin: [0, first as u32], ..Default::default() };
                let call = Call::Raster(RasterCall::Render { effect: effect.into(), cx: cx.clone(), frame });
                let io = Io::Region { input: held, output: written, skip: (top as usize - first) * width };
                self.exchange(&call, io, CallHost::Raster(&mut host), Some(&memo), ends)?
            } else {
                let window = Window { size: cx.size, first_row: first as u32, rows: (last - first) as u32 };
                let origin = [area.left as u32, top as u32];
                let frame =
                    FrameDesc { width: out_width as u32, height: (written.len() / out_width) as u32, origin, input: Some(window), spread: false };
                let call = Call::Raster(RasterCall::Render { effect: effect.into(), cx: cx.clone(), frame });
                if ignores {
                    self.exchange(&call, Io::Draw { out: written, at: out }, CallHost::Raster(&mut host), Some(&memo), ends)?
                } else {
                    self.exchange(
                        &call,
                        Io::Render { input: held, out: written, at: out, blank: !pointwise },
                        CallHost::Raster(&mut host),
                        Some(&memo),
                        ends,
                    )?
                }
            };
            let drawn = drawn_in(reply, out);
            if host.finish_writes() {
                wide.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            host.finish(written);
            Ok(drawn)
        });
        let drawn = match drawn.collect::<Result<Vec<Rect>, PluginError>>().and_then(|drawn| self.commit(memo, &make_host()).map(|()| drawn)) {
            Ok(drawn) => drawn,
            Err(error) => {
                frames::give_used(output);
                return Err(error);
            }
        };
        let left_dirty = if !starts_blank || wide.load(std::sync::atomic::Ordering::Relaxed) {
            0..output.len()
        } else {
            let rows = drawn.iter().filter(|band| !band.is_empty()).fold(None, |all: Option<Range<i32>>, band| {
                Some(all.map_or(band.top..band.bottom, |all| all.start.min(band.top)..all.end.max(band.bottom)))
            });
            rows.map_or(0..0, |rows| (rows.start - area.top) as usize * out_width..(rows.end - area.top) as usize * out_width)
        };
        frames::give_used(std::mem::replace(pixels, output));
        Ok(cropped(pixels, area, &drawn, left_dirty))
    }

    pub fn accept_drop(&self, path: &std::path::Path) -> Result<(), String> {
        self.engine.accept_drop(path)
    }

    pub fn start(&self, task: &str, args: serde_json::Value, host: &dyn CoreHost) -> Result<u64, PluginError> {
        self.engine.start(task, args, host.project_closed()).map_err(PluginError::Failed)
    }

    pub fn tasks(&self) -> Vec<TaskState> {
        self.engine.tasks()
    }

    pub fn running_tasks(&self) -> usize {
        self.engine.running_tasks()
    }

    pub fn cancel(&self, id: u64) -> bool {
        self.engine.cancel(id)
    }

    pub fn cancel_all(&self) {
        self.engine.cancel_all();
    }

    pub fn pump(&self, host: &mut dyn CoreCallHost) -> usize {
        self.engine.pump(host)
    }

    /// When the host's call-off flag stops this call it returns `PluginError::Cancelled`. On that or any other error
    /// `pixels` is exactly as it was and no cache write of the call is kept; the journal's errors are untouched by a
    /// cancelled call.
    pub fn run_passes<H: RasterCallHost>(
        &self,
        effect: &str,
        cx: &RasterCx,
        plan: &Plan,
        pixels: &mut Vec<Pixel>,
        make_host: impl Fn() -> H + Sync,
    ) -> Result<(), PluginError> {
        let area = |size: [u32; 2]| (size[0] as usize).saturating_mul(size[1] as usize);
        if pixels.len() != area(cx.size) {
            return Err(PluginError::Protocol(format!("{} pixels for a {}x{} frame", pixels.len(), cx.size[0], cx.size[1])));
        }
        if pixels.is_empty() {
            return Ok(());
        }
        plan.check(cx.size).map_err(PluginError::Failed)?;
        if !plan.sources.is_empty() && !make_host().effect().reads.contains(&craft_plugin::Read::OtherFrames) {
            return Err(PluginError::Failed("the plan reads source frames at other times; declare `.reads_other_frames()` on the effect".into()));
        }
        let mut sources: Vec<Vec<Pixel>> = Vec::with_capacity(plan.sources.len());
        for time in &plan.sources {
            if called_off(&make_host()) {
                return Err(PluginError::Cancelled);
            }
            let frame = make_host()
                .time()
                .and_then(|time_reads| time_reads.source(*time))
                .filter(|frame| [frame.width, frame.height] == cx.size && frame.data.len() == area(cx.size));
            sources.push(frame.map_or_else(|| vec![[0.0; 4]; area(cx.size)], |frame| frame.data));
        }
        let cancel = make_host().cancel();
        let stop = || cancel.as_ref().is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Relaxed));
        let sizes: Vec<[u32; 2]> = [cx.size].into_iter().chain(plan.images.iter().copied()).collect();
        let mut written: Vec<Vec<Pixel>> = vec![Vec::new(); sizes.len()];
        let slot = |image: PlanImage| match image {
            PlanImage::Source => None,
            PlanImage::Output => Some(0),
            PlanImage::Scratch(index) => Some(index as usize + 1),
            PlanImage::Texture(_) | PlanImage::Layer(_) | PlanImage::SourceAt(_) => None,
        };
        let mut spare: Vec<Vec<Pixel>> = Vec::new();
        let memo = Staged::default();
        let ends = Instant::now().checked_add(self.limits.work);
        for step in kernels::steps(plan, cx.size) {
            if called_off(&make_host()) {
                return Err(PluginError::Cancelled);
            }
            let (out_image, inputs, end) = match &step {
                Step::Single(index) => {
                    let pass = &plan.passes[*index];
                    (pass.out, [Some(pass.src), pass.aux].into_iter().flatten().collect(), index + 1)
                }
                Step::Fused(fused) => (fused.out, fused.inputs.clone(), fused.passes.end),
            };
            let Some(target) = slot(out_image) else { continue };
            for index in inputs.iter().filter_map(|image| slot(*image)) {
                if written[index].is_empty() {
                    written[index] = vec![[0.0; 4]; area(sizes[index])];
                }
            }
            let writes_every_pixel = !matches!(&step, Step::Single(index) if plan.passes[*index].host.is_none());
            let mut out = if inputs.contains(&out_image) || written[target].is_empty() {
                let size = area(sizes[target]);
                match spare.iter().position(|buffer| writes_every_pixel && buffer.len() == size) {
                    Some(at) => spare.swap_remove(at),
                    None => vec![[0.0; 4]; size],
                }
            } else {
                std::mem::take(&mut written[target])
            };
            let read = |image: PlanImage| match (image, slot(image)) {
                (PlanImage::SourceAt(index), _) => Image { size: cx.size, pixels: &sources[index as usize] },
                (_, None) => Image { size: cx.size, pixels },
                (_, Some(index)) => Image { size: sizes[index], pixels: &written[index] },
            };
            crate::measure::add(|live| &live.plan_steps, 1);
            match &step {
                Step::Fused(fused) => crate::measure::add(|live| &live.fused_passes, fused.passes.len() as u64),
                Step::Single(index) if plan.passes[*index].host.is_some() => crate::measure::add(|live| &live.host_kernel_passes, 1),
                Step::Single(_) => crate::measure::add(|live| &live.plugin_passes, 1),
            }
            let ran = match &step {
                Step::Fused(fused) => {
                    let inputs: Vec<Image> = fused.inputs.iter().map(|image| read(*image)).collect();
                    match kernels::run_fused(fused, &inputs, sizes[target][0] as usize, &mut out, &stop) {
                        true => Ok(()),
                        false => Err(PluginError::Cancelled),
                    }
                }
                Step::Single(index) => {
                    let pass = &plan.passes[*index];
                    match &pass.host {
                        Some(kernel) => match kernels::run(kernel, read(pass.src), pass.aux.map(read), sizes[target], &mut out, &stop) {
                            true => Ok(()),
                            false => Err(PluginError::Cancelled),
                        },
                        None => self.run_pass(effect, cx, pass, read(pass.src), pass.aux.map(read), sizes[target], &mut out, &make_host, &memo, ends),
                    }
                }
            };
            written[target] = out;
            ran?;
            for (index, buffer) in written.iter_mut().enumerate().skip(1) {
                if !buffer.is_empty() && !kernels::live_after(&plan.passes[end..], PlanImage::Scratch(index as u32 - 1)) {
                    spare.push(std::mem::take(buffer));
                }
            }
        }
        self.commit(memo, &make_host())?;
        *pixels = match std::mem::take(&mut written[0]) {
            unwritten if unwritten.is_empty() => vec![[0.0; 4]; pixels.len()],
            output => output,
        };
        Ok(())
    }

    #[expect(clippy::too_many_arguments, reason = "one pass: its plan entry, the images it reads and the image it writes")]
    fn run_pass<H: RasterCallHost>(
        &self,
        effect: &str,
        cx: &RasterCx,
        pass: &PlanPass,
        src: Image,
        aux: Option<Image>,
        size: [u32; 2],
        out: &mut [Pixel],
        make_host: &(impl Fn() -> H + Sync),
        memo: &Staged,
        ends: Option<Instant>,
    ) -> Result<(), PluginError> {
        let (width, height) = (size[0] as usize, size[1] as usize);
        let bands = if pass.reach.is_some() { (height / MIN_BAND_ROWS).clamp(1, rayon::current_num_threads()) } else { 1 };
        let band_rows = height.div_ceil(bands);
        out.par_chunks_mut(band_rows * width).enumerate().try_for_each(|(index, rows)| {
            let band = Window { size, first_row: (index * band_rows) as u32, rows: (rows.len() / width) as u32 };
            let src_window = src.window(band, pass.reach);
            let aux_window = aux.as_ref().map(|aux| aux.window(band, pass.aux_reach.or(pass.reach)));
            let (src_held, aux_held) = (src.held(src_window), aux.as_ref().zip(aux_window).map_or(&[][..], |(aux, window)| aux.held(window)));
            let call = Call::Raster(RasterCall::Pass {
                effect: effect.into(),
                cx: cx.clone(),
                kernel: pass.kernel.clone(),
                f: pass.f.clone(),
                u: pass.u.clone(),
                src: src_window,
                aux: aux_window,
                out: band,
                spread: false,
            });
            self.exchange::<()>(&call, Io::Pass { src: src_held, aux: aux_held, out: rows }, CallHost::Raster(&mut make_host()), Some(memo), ends)
        })
    }

    fn budget(&self, call: &Call) -> Duration {
        match call {
            Call::Core(CoreCall::Describe)
            | Call::Raster(RasterCall::Layout { .. })
            | Call::Raster(RasterCall::Input { .. })
            | Call::Core(CoreCall::Panel { .. })
            | Call::Core(CoreCall::Controls { .. })
            | Call::Raster(RasterCall::Overlay { .. })
            | Call::Raster(RasterCall::Drag { .. })
            | Call::Core(CoreCall::Migrate { .. })
            | Call::Core(CoreCall::Tool { .. }) => self.limits.interactive,
            Call::Raster(RasterCall::Render { .. })
            | Call::Raster(RasterCall::Pass { .. })
            | Call::Core(CoreCall::Command { .. })
            | Call::Core(CoreCall::Event { .. })
            | Call::Core(CoreCall::Timer { .. })
            | Call::Raster(RasterCall::Button { .. })
            | Call::Core(CoreCall::Task { .. })
            | Call::Core(CoreCall::Hook { .. }) => self.limits.work,
        }
    }

    pub fn logs(&self, after: u64) -> Vec<LogLine> {
        self.engine.journal().page(after, None).lines
    }

    pub fn log_page(&self, after: u64, load: Option<u64>) -> LogPage {
        self.engine.journal().page(after, load)
    }

    pub fn warn(&self, message: String) {
        self.engine.journal().push(LogLevel::Warn, message);
    }

    fn commit(&self, memo: Staged, host: &dyn CoreHost) -> Result<(), PluginError> {
        if called_off(host) {
            return Err(PluginError::Cancelled);
        }
        self.engine.commit(memo);
        Ok(())
    }

    fn exchange<R: DeserializeOwned + 'static>(
        &self,
        call: &Call,
        io: Io,
        host: CallHost<'_>,
        memo: Option<&Staged>,
        ends: Option<Instant>,
    ) -> Result<R, PluginError> {
        self.exchange_on(call, io, host, memo, ends, Dispatch::Blocking)
    }

    fn exchange_on<R: DeserializeOwned + 'static>(
        &self,
        call: &Call,
        io: Io,
        mut host: CallHost<'_>,
        memo: Option<&Staged>,
        ends: Option<Instant>,
        dispatch: Dispatch<'_>,
    ) -> Result<R, PluginError> {
        let renders = matches!(call, Call::Raster(RasterCall::Render { .. }) | Call::Raster(RasterCall::Pass { .. }));
        if renders && called_off(host.core_ref()) {
            return Err(PluginError::Cancelled);
        }
        let seen = self.engine.journal().latest();
        let answered = self.answer(call, io, host.reborrow(), memo, ends, dispatch).and_then(|reply| parse(&reply)).map(|mut reply| {
            self.localise(&mut reply);
            reply
        });
        let answered = answered.map_err(|error| if renders && called_off(host.core_ref()) { PluginError::Cancelled } else { error });
        self.logged(call, seen, answered)
    }

    fn localise<R: 'static>(&self, reply: &mut R) {
        let Some(words) = self.engine.words() else { return };
        let reply: &mut dyn Any = reply;
        if let Some(panel) = reply.downcast_mut::<PanelReply>() {
            panel.localise(words);
        } else if let Some(controls) = reply.downcast_mut::<ControlsReply>() {
            controls.localise(words);
        } else if let Some(overlay) = reply.downcast_mut::<Overlay>() {
            overlay.localise(words);
        } else if let Some(hook) = reply.downcast_mut::<HookReply>() {
            hook.localise(words);
        }
    }

    fn logged<R>(&self, call: &Call, seen: u64, answered: Result<R, PluginError>) -> Result<R, PluginError> {
        let answered = answered.map_err(|error| match error {
            PluginError::Trap(_) => self
                .engine
                .journal()
                .page(seen, None)
                .lines
                .into_iter()
                .find(|line| line.message.starts_with("the plugin panicked"))
                .map_or(error, |line| PluginError::Trap(line.message)),
            other => other,
        });
        if let Err(error) = &answered
            && !matches!(error, PluginError::Cancelled)
        {
            self.engine.journal().push(LogLevel::Error, format!("{} failed: {error}", what(call)));
        }
        answered
    }

    fn answer(
        &self,
        call: &Call,
        io: Io,
        host: CallHost<'_>,
        memo: Option<&Staged>,
        ends: Option<Instant>,
        dispatch: Dispatch<'_>,
    ) -> Result<Vec<u8>, PluginError> {
        let request = serde_json::to_vec(call).map_err(|e| PluginError::Protocol(e.to_string()))?;
        let cancel = if matches!(call, Call::Raster(RasterCall::Render { .. }) | Call::Raster(RasterCall::Pass { .. })) {
            host.core_ref().cancel()
        } else {
            None
        };
        let mut budget = self.budget(call);
        if let Some(ends) = ends {
            budget = budget.min(ends.saturating_duration_since(Instant::now()));
            if budget.is_zero() {
                return Err(PluginError::Trap("the plugin passed its time limit".into()));
            }
        }
        self.engine.call(&request, io, host, origin(call, self.contributions().event_level()), budget, Scope { cancel, memo, dispatch })
    }
}

fn parse<R: DeserializeOwned>(reply: &[u8]) -> Result<R, PluginError> {
    let outcome: Outcome<R> = serde_json::from_slice(reply).map_err(|e| PluginError::Protocol(e.to_string()))?;
    Result::from(outcome).map_err(PluginError::Failed)
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.engine.cancel_all();
    }
}

fn called_off(host: &dyn CoreHost) -> bool {
    host.cancel().is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Relaxed))
}

pub(crate) fn drawn_in(reply: Option<Rendered>, band: Rect) -> Rect {
    reply.and_then(|reply| reply.drawn).map_or(band, |drawn| drawn.intersection(band))
}

fn cropped(pixels: &mut Vec<Pixel>, area: Rect, bands: &[Rect], dirty: Range<usize>) -> Rect {
    let (rect, kept) = cropped_from(pixels, area, bands);
    if let Some(kept) = kept {
        frames::give(std::mem::replace(pixels, kept), dirty);
    }
    rect
}

fn cropped_from(pixels: &[Pixel], area: Rect, bands: &[Rect]) -> (Rect, Option<Vec<Pixel>>) {
    let size = |rect: &Rect| rect.width() as usize * rect.height() as usize;
    if bands.iter().map(size).sum::<usize>() == size(&area) {
        return (area, None);
    }
    let drawn: Vec<Rect> = bands.iter().copied().filter(|band| !band.is_empty()).collect();
    let Some(union) = drawn.iter().copied().reduce(Rect::union) else {
        return (Rect { right: area.left, bottom: area.top, ..area }, Some(Vec::new()));
    };
    let mut kept = Vec::with_capacity(size(&union));
    for (y, row) in (area.top..).zip(pixels.chunks_exact(area.width() as usize)).filter(|(y, _)| (union.top..union.bottom).contains(y)) {
        let band = drawn.iter().find(|band| (band.top..band.bottom).contains(&y)).map_or(union.left..union.left, |band| band.left..band.right);
        kept.resize(kept.len() + (band.start - union.left) as usize, [0.0; 4]);
        kept.extend_from_slice(&row[(band.start - area.left) as usize..(band.end - area.left) as usize]);
        kept.resize(kept.len() + (union.right - band.end) as usize, [0.0; 4]);
    }
    (union, Some(kept))
}

fn copied_band_rows(area: Rect, height: usize, width: usize, reach: usize, bands: usize, budget: usize) -> usize {
    let (rows, top, bottom) = (area.height() as usize, area.top as usize, area.bottom as usize);
    let staged = |band_rows: usize| {
        (0..rows).step_by(band_rows).fold((rows * area.width() as usize, true), |(pixels, covers), start| {
            let first = (top + start).saturating_sub(reach);
            let last = (top + start + band_rows).min(bottom).saturating_add(reach).min(height);
            (pixels + (last - first) * width, covers && last - first == height)
        })
    };
    (1..=bands)
        .rev()
        .map(|bands| rows.div_ceil(bands))
        .find(|&band_rows| matches!(staged(band_rows), (pixels, false) if pixels.saturating_mul(size_of::<Pixel>()) <= budget))
        .unwrap_or(rows)
}

fn what(call: &Call) -> String {
    match call {
        Call::Core(CoreCall::Describe) => "describing the plugin".into(),
        Call::Raster(RasterCall::Layout { effect, .. }) => format!("layout of effect `{effect}`"),
        Call::Raster(RasterCall::Render { effect, .. }) => format!("render of effect `{effect}`"),
        Call::Raster(RasterCall::Input { effect, .. }) => format!("input area of effect `{effect}`"),
        Call::Raster(RasterCall::Pass { effect, kernel, .. }) => format!("pass `{kernel}` of effect `{effect}`"),
        Call::Core(CoreCall::Panel { panel, .. }) => format!("panel `{panel}`"),
        Call::Core(CoreCall::Command { command, .. }) => format!("command `{command}`"),
        Call::Core(CoreCall::Event { invoke }) => match &invoke.from {
            Trigger::Event(event) => format!("listener for {:?} events", event.topic()),
            _ => "listener".into(),
        },
        Call::Core(CoreCall::Timer { invoke }) => match &invoke.from {
            Trigger::Timer(name) => format!("timer `{name}`"),
            _ => "timer".into(),
        },
        Call::Core(CoreCall::Task { task, .. }) => format!("task `{task}`"),
        Call::Core(CoreCall::Controls { effect, param, .. }) => format!("controls of `{param}` in effect `{effect}`"),
        Call::Raster(RasterCall::Overlay { effect, .. }) => format!("overlay of effect `{effect}`"),
        Call::Raster(RasterCall::Drag { effect, key, .. }) => format!("drag of handle `{key}` in effect `{effect}`"),
        Call::Core(CoreCall::Tool { tool, .. }) => format!("tool `{tool}`"),
        Call::Raster(RasterCall::Button { effect, param, .. }) => format!("button `{param}` of effect `{effect}`"),
        Call::Core(CoreCall::Migrate { effect, from, .. }) => format!("migration of effect `{effect}` from state version {from}"),
        Call::Core(CoreCall::Hook { kind, path, .. }) => format!("{kind:?} hook for `{path}`"),
    }
}

fn origin(call: &Call, level: u32) -> (Origin, Instance) {
    match call {
        Call::Core(CoreCall::Tool { .. }) | Call::Raster(RasterCall::Overlay { .. }) | Call::Raster(RasterCall::Drag { .. })
            if level < SEPARATE_INSTANCES_LEVEL =>
        {
            (Origin::Interactive, Instance::Main)
        }
        Call::Core(CoreCall::Describe)
        | Call::Core(CoreCall::Panel { .. })
        | Call::Core(CoreCall::Controls { .. })
        | Call::Core(CoreCall::Command { .. })
        | Call::Core(CoreCall::Event { .. })
        | Call::Core(CoreCall::Timer { .. })
        | Call::Raster(RasterCall::Button { .. })
        | Call::Core(CoreCall::Migrate { .. }) => (Origin::Interactive, Instance::Main),
        Call::Core(CoreCall::Hook { .. }) => (Origin::Interactive, Instance::Hook),
        Call::Core(CoreCall::Tool { .. }) => (Origin::Interactive, Instance::Tool),
        Call::Raster(RasterCall::Overlay { .. }) | Call::Raster(RasterCall::Drag { .. }) => (Origin::Interactive, Instance::Pooled),
        Call::Raster(RasterCall::Layout { .. })
        | Call::Raster(RasterCall::Input { .. })
        | Call::Raster(RasterCall::Render { .. })
        | Call::Raster(RasterCall::Pass { .. }) => (Origin::Render, Instance::Pooled),
        Call::Core(CoreCall::Task { .. }) => (Origin::Task, Instance::Pooled),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(len: usize, dirty: Range<usize>) -> Vec<Pixel> {
        let mut buffer = vec![[0.0; 4]; len];
        buffer[dirty].fill([1.0; 4]);
        buffer
    }

    #[test]
    fn the_pool_hands_back_the_cleanest_buffer_keeps_at_most_two_and_its_byte_budget_and_drops_one_of_the_wrong_size() {
        let mut pool = frames::Pool::new(2, 7 * 2 * size_of::<Pixel>());
        let (first, second) = (filled(7, 0..7), filled(7, 0..2));
        let (first_at, second_at) = (first.as_ptr(), second.as_ptr());
        pool.give(first, 0..7);
        pool.give(second, 0..2);
        pool.give(filled(7, 0..7), 0..7);
        assert_eq!(pool.held(), 2);
        let (mut again, dirty) = pool.take(7);
        assert_eq!((again.as_ptr(), dirty), (second_at, 0..2));
        again[1] = [0.0; 4];
        pool.give(again, 0..1);
        pool.give(filled(7, 0..0), 0..0);
        assert_eq!(pool.held(), 2);
        let (cleanest, dirty) = pool.take(7);
        assert_eq!(dirty, 0..0);
        assert_ne!(cleanest.as_ptr(), first_at);
        assert_eq!(pool.take(9), (vec![[0.0; 4]; 9], 0..0));
        assert_eq!(pool.held(), 0);
    }

    #[test]
    fn a_buffer_the_pool_cannot_admit_evicts_nothing() {
        let mut pool = frames::Pool::new(2, 8 * size_of::<Pixel>());
        pool.give(filled(4, 0..4), 0..4);
        pool.give(filled(4, 0..4), 0..4);
        pool.give(vec![[0.0; 4]; 9], 0..0);
        assert_eq!(pool.held(), 2);
        let mut roomy = Vec::with_capacity(64);
        roomy.resize(4, [0.0; 4]);
        pool.give(roomy, 0..0);
        assert_eq!(pool.held(), 2);
        let (_, dirty) = pool.take(4);
        assert_eq!(dirty, 0..4);
        pool.give(vec![[0.0; 4]; 5], 0..0);
        assert_eq!(pool.held(), 1);
    }

    #[test]
    fn bands_that_drew_different_rectangles_are_cropped_to_their_union_and_transparent_where_none_drew() {
        let area = Rect { left: 10, top: 20, right: 14, bottom: 23 };
        let pixels: Vec<Pixel> = (0..12).map(|i| [i as f32; 4]).collect();
        let bands = [Rect { left: 11, top: 20, right: 12, bottom: 21 }, Rect { left: 12, top: 22, right: 14, bottom: 23 }];
        let (rect, kept) = cropped_from(&pixels, area, &bands);
        assert_eq!(rect, Rect { left: 11, top: 20, right: 14, bottom: 23 });
        assert_eq!(kept.unwrap().iter().map(|pixel| pixel[0]).collect::<Vec<_>>(), [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 10.0, 11.0]);
        let whole: Vec<Pixel> = vec![[1.0; 4]; 12];
        assert_eq!(cropped_from(&whole, area, &[Rect { bottom: 21, ..area }, Rect { top: 21, ..area }]), (area, None));
        let (rect, kept) = cropped_from(&whole, area, &[Rect { right: 10, ..area }]);
        assert_eq!(rect, Rect { right: 10, bottom: 20, ..area });
        assert!(kept.unwrap().is_empty());
    }

    #[test]
    fn a_sandboxed_render_uses_one_band_when_its_reach_covers_the_frame_and_bounds_what_its_bands_stage() {
        let frame = Rect::of_size([64, 256]);
        assert_eq!(copied_band_rows(frame, 256, 64, 1000, 4, usize::MAX), 256, "a reach over the frame");
        assert_eq!(copied_band_rows(frame, 256, 64, 8, 4, usize::MAX), 64, "a short reach");
        assert_eq!(copied_band_rows(frame, 256, 64, 100, 4, 1_064_960), 64, "four bands stage 1,064,960 bytes");
        assert_eq!(copied_band_rows(frame, 256, 64, 100, 4, 800_000), 128, "two bands stage 729,088 bytes");
        assert_eq!(copied_band_rows(frame, 256, 64, 100, 4, 1000), 256, "nothing fits: one band");
    }

    #[test]
    fn a_manifest_that_asks_for_an_older_api_than_its_sdk_fails_validation() {
        let manifest = |api: u32| {
            Manifest::parse(&format!(r#"{{"id":"test.api","name":"Api","version":"1.0.0","api":{api},"entry":{{"wasm":"a.wasm"}}}}"#)).unwrap()
        };
        let built = |api: Option<u32>| Contributions { api, ..Contributions::default() };
        assert_eq!(validate(&manifest(craft_plugin::API), &built(Some(craft_plugin::API))), Ok(()));
        assert_eq!(validate(&manifest(craft_plugin::API), &built(None)), Ok(()), "a plugin that does not report its SDK is taken at its manifest");
        let lower = validate(&manifest(craft_plugin::API), &built(Some(craft_plugin::API + 1))).unwrap_err();
        let asked = format!("plugin.json asks for api {}", craft_plugin::API);
        assert!(lower.contains(&asked) && lower.contains(&format!("\"api\": {}", craft_plugin::API + 1)), "{lower}");
    }

    #[test]
    fn a_descriptor_from_an_sdk_without_limits_still_loads_but_keeps_the_structural_checks() {
        let effect = |ids: Vec<String>| {
            craft_plugin::EffectSpec::new("glow", "Glow", "Stylize").params(ids.iter().map(|id| craft_plugin::Param::checkbox(id, "On", true)))
        };
        let many = (0..513).map(|i| format!("p{i}")).collect::<Vec<_>>();
        let older = Contributions { effects: vec![effect(many)], bounded: false, ..Contributions::default() };
        assert_eq!(older.check(), Ok(()));
        assert_eq!(
            Contributions { bounded: true, ..older }.check(),
            Err("effect `glow` declares 513 parameters; at most 512 are allowed".to_string())
        );
        let hollow = Contributions { effects: vec![effect(vec!["a//b".into()])], bounded: false, ..Contributions::default() };
        assert_eq!(hollow.check(), Err("effect `glow`: parameter id `a//b` has an empty part; each part between `/` needs a name".to_string()));
    }
}
