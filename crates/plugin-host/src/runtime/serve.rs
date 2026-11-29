use craft_plugin::{CoreHostCall, DocHostCall, RasterHostCall, SceneHostCall, TimeReadsHostCall};
use std::collections::BTreeSet;
use std::fs::File;
#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use craft_plugin::{AudioDesc, AuxDesc, Channel, FileError, HostCall, ImageDesc, LogLevel, MAX_DATA_VALUE, Outcome, Permission, Pixel, Root, Words};
use craft_plugin::{MAX_AUX_BYTES, PlaneDesc};
use same_file::Handle;
use serde_json::{Value, json};

use super::tasks::{Slot, Tasks};
use super::{Engine, gate};
use crate::cache::{Cache, Staged};
use serde::de::DeserializeOwned;

use crate::host::{Answer, CallHost, Origin, Pixels};
use crate::images::Images;
use crate::plugin::Dispatch;

pub(crate) struct Identity {
    pub id: String,
    pub dir: PathBuf,
    pub data_dir: PathBuf,
    pub protected_paths: Option<Vec<PathBuf>>,
    pub grants: BTreeSet<Permission>,
    pub cache: Arc<Cache>,
    pub tasks: Tasks,
    pub picked: Mutex<Vec<Picked>>,
    pub images: Images,
    pub journal: crate::journal::Journal,
    pub words: OnceLock<Words>,
}

pub(crate) struct Picked {
    path: PathBuf,
    writable: bool,
    held: Option<Arc<Handle>>,
    folder: Option<Arc<Folder>>,
}

#[cfg(unix)]
type Folder = std::os::fd::OwnedFd;
#[cfg(not(unix))]
type Folder = Handle;

#[cfg(unix)]
fn pin_folder(dir: &Path) -> std::io::Result<Folder> {
    use rustix::fs::{Mode, OFlags};
    Ok(rustix::fs::open(dir, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?)
}

#[cfg(not(unix))]
fn pin_folder(dir: &Path) -> std::io::Result<Folder> {
    Handle::from_path(dir)
}

#[cfg(unix)]
fn create_in(folder: &Folder, path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::openat(folder, name, flags, Mode::from_raw_mode(0o666))?))
}

#[cfg(not(unix))]
fn create_in(folder: &Folder, path: &Path) -> std::io::Result<File> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    if Handle::from_path(parent)? != *folder {
        return Err(std::io::Error::other("the folder it was picked in has moved"));
    }
    OpenOptions::new().write(true).create_new(true).open(path)
}

impl Picked {
    fn matches(&self, path: &Path, write: bool) -> bool {
        self.path == path && (self.writable || !write)
    }
}

impl Identity {
    pub fn text(&self, marked: String) -> String {
        self.words.get().and_then(|words| words.text(&marked)).unwrap_or(marked)
    }

    pub fn picked(&self, path: &str, write: bool) -> bool {
        self.picked.lock().is_ok_and(|picked| picked.iter().any(|chosen| chosen.matches(Path::new(path), write)))
    }

    pub fn remember_pick(&self, path: PathBuf, writable: bool) -> Result<(), String> {
        user_path(self, &path)?;
        let held = Handle::from_path(&path).ok().map(Arc::new);
        let folder = match (writable, &held, path.parent()) {
            (true, None, Some(parent)) => Some(Arc::new(pin_folder(parent).map_err(|e| format!("{}: {e}", parent.display()))?)),
            _ => None,
        };
        let mut picked = self.picked.lock().map_err(|_| "the picked files are unavailable")?;
        picked.retain(|chosen| chosen.path != path);
        picked.push(Picked { path, writable, held, folder });
        Ok(())
    }

    fn open_picked(&self, path: &str, write: bool) -> Result<File, FileError> {
        let (held, folder) = {
            let picked = self.picked.lock().map_err(|_| FileError::other("the picked files are unavailable"))?;
            let chosen =
                picked.iter().find(|chosen| chosen.matches(Path::new(path), write)).ok_or(FileError::other(format!("`{path}` was not picked")))?;
            (chosen.held.clone(), chosen.folder.clone())
        };
        let opened = match (write, &held, folder) {
            (true, Some(_), _) => open_file(&user_path(self, Path::new(path)).map_err(FileError::other)?, FileAccess::Write),
            (false, Some(_), _) => open_file(&user_path(self, Path::new(path)).map_err(FileError::other)?, FileAccess::Read),
            (true, None, Some(folder)) => create_in(&folder, Path::new(path)),
            _ => return Err(FileError::other(format!("{path}: the picked file did not exist when it was picked"))),
        };
        let file = opened.map_err(|e| FileError::of(path, &e))?;
        let found = file.try_clone().and_then(Handle::from_file).map_err(|e| FileError::of(path, &e))?;
        match held {
            Some(held) if *held != found => {
                Err(FileError::other(format!("`{path}` is no longer the file the user picked; ask the user to pick it again")))
            }
            Some(_) => {
                regular(&file).map_err(|error| FileError::of(path, &error))?;
                Ok(file)
            }
            None => {
                let mut picked = self.picked.lock().map_err(|_| FileError::other("the picked files are unavailable"))?;
                if let Some(chosen) = picked.iter_mut().find(|chosen| chosen.matches(Path::new(path), write)) {
                    chosen.held = Some(Arc::new(found));
                }
                Ok(file)
            }
        }
    }
}

pub(crate) struct HostCx<'a, 'h> {
    pub host: CallHost<'h>,
    pub plugin: &'a Identity,
    pub engine: &'a Arc<Engine>,
    pub origin: Origin,
    pub task: Option<Arc<Slot>>,
    pub on_task_thread: bool,
    pub paused: Duration,
    pub deadline: Option<Instant>,
    pub memo: Option<&'a Staged>,
    pub dispatch: Dispatch<'a>,
}

pub(crate) enum Bulk {
    None,
    Bytes(Vec<u8>),
    Shared(Arc<[u8]>),
    Pixels(Vec<Pixel>),
    Floats(Vec<f32>),
}

impl Bulk {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Bulk::None => &[],
            Bulk::Bytes(bytes) => bytes,
            Bulk::Shared(bytes) => bytes,
            Bulk::Pixels(pixels) => bytemuck::cast_slice(pixels),
            Bulk::Floats(samples) => bytemuck::cast_slice(samples),
        }
    }
}

fn needs_the_app(call: &HostCall) -> bool {
    matches!(
        call,
        HostCall::Core(CoreHostCall::Command { .. })
            | HostCall::Core(CoreHostCall::Notify { .. })
            | HostCall::TimeReads(TimeReadsHostCall::Frame { .. })
            | HostCall::TimeReads(TimeReadsHostCall::Audio { .. })
            | HostCall::Core(CoreHostCall::ClipboardRead)
            | HostCall::Core(CoreHostCall::ClipboardWrite { .. })
            | HostCall::Core(CoreHostCall::DataGet { .. })
            | HostCall::Core(CoreHostCall::DataSet { .. })
            | HostCall::Core(CoreHostCall::ShowPanel { .. })
            | HostCall::Core(CoreHostCall::ClosePanel { .. })
            | HostCall::Core(CoreHostCall::CommandState { .. })
            | HostCall::Doc(DocHostCall::Read { .. })
            | HostCall::Doc(DocHostCall::Edit { .. })
    )
}

pub(crate) fn guarded(cx: &mut HostCx, request: &[u8], bulk: &[u8]) -> (Vec<u8>, Bulk) {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    crate::measure::host_call(request, bulk.len());
    let (reply, bulk) = catch_unwind(AssertUnwindSafe(|| serve(cx, request, bulk))).unwrap_or_else(|_| refusal("the app failed to answer"));
    crate::measure::add(|live| &live.bytes_to_plugin, (reply.len() + bulk.bytes().len()) as u64);
    (reply, bulk)
}

pub(crate) fn refusal(why: &str) -> (Vec<u8>, Bulk) {
    reply(Err(why.into()))
}

fn serve(cx: &mut HostCx, request: &[u8], bulk: &[u8]) -> (Vec<u8>, Bulk) {
    let call = match serde_json::from_slice::<HostCall>(request) {
        Ok(call) => call,
        Err(e) => return reply(Err(format!("malformed host call: {e}"))),
    };
    if let Some(refused) = oversized(&call, bulk.len()) {
        return reply(Err(refused));
    }
    if cx.origin == Origin::Render
        && !matches!(call, HostCall::Core(CoreHostCall::Cancelled))
        && cx.host.core_ref().cancel().is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Relaxed))
    {
        return reply(Err("the render was called off".into()));
    }
    if cx.on_task_thread
        && needs_the_app(&call)
        && let Some(task) = cx.task.clone()
    {
        return cx.plugin.tasks.forward(&task, request, bulk, cx.deadline).unwrap_or_else(|e| reply(Err(e)));
    }
    reply(answer(cx, call, bulk))
}

fn memo_get(cx: &HostCx, key: &str) -> Option<Arc<[u8]>> {
    match cx.memo.and_then(|memo| memo.get(key)) {
        Some(staged) => staged,
        None => cx.plugin.cache.get(key),
    }
}

pub(crate) fn refuse_oversized(request: &[u8], bulk: usize) -> Option<(Vec<u8>, Bulk)> {
    match serde_json::from_slice::<HostCall>(request) {
        Ok(call) => oversized(&call, bulk).map(|refused| refusal(&refused)),
        Err(error) => Some(refusal(&format!("malformed host call: {error}"))),
    }
}

fn oversized(call: &HostCall, bulk: usize) -> Option<String> {
    let (limit, refused) = match call {
        HostCall::Core(CoreHostCall::WriteFile { .. }) | HostCall::Core(CoreHostCall::CachePut { .. }) => return None,
        HostCall::Core(CoreHostCall::UploadImage { width, height, .. }) => {
            let wanted = (*width as usize).saturating_mul(*height as usize).saturating_mul(4);
            (wanted, format!("a {width}x{height} image has {wanted} bytes, not {bulk}"))
        }
        HostCall::Core(CoreHostCall::DataSet { remove: false, key, .. }) => (
            MAX_DATA_VALUE,
            format!(
                "`{key}` would hold {bulk} bytes, and one data value holds at most {} KiB; split it over several keys or keep it in a file under Root::Data",
                MAX_DATA_VALUE >> 10
            ),
        ),
        _ => (0, format!("this host call takes no data, and {bulk} bytes came with it; send it without data")),
    };
    (bulk > limit).then_some(refused)
}

fn aux_reply(found: crate::AuxPlanes, asked: &[Channel], first_row: u32) -> Result<(Value, Bulk), String> {
    let pixels = found.width as usize * found.height as usize;
    let mut planes: Vec<(Channel, Vec<f32>)> = Vec::with_capacity(asked.len());
    for (channel, plane) in found.planes {
        if asked.contains(&channel)
            && !planes.iter().any(|(kept, _)| *kept == channel)
            && Some(plane.len()) == pixels.checked_mul(channel.components())
        {
            planes.push((channel, plane));
        }
    }
    let kept: Vec<Channel> = planes.iter().map(|(channel, _)| channel.clone()).collect();
    Channel::read_bytes(found.width, found.height, &kept)?;
    let mut floats = Vec::with_capacity(planes.iter().map(|(_, plane)| plane.len()).sum());
    planes.iter().for_each(|(_, plane)| floats.extend_from_slice(plane));
    let channels = planes.into_iter().map(|(channel, _)| channel).collect();
    Ok((json!(AuxDesc { width: found.width, height: found.height, first_row, channels }), Bulk::Floats(floats)))
}

fn coverage_reply(found: crate::Coverage, first_row: u32) -> Result<(Value, Bulk), String> {
    let pixels = (found.width as usize).checked_mul(found.height as usize);
    if pixels.and_then(|pixels| pixels.checked_mul(4)).is_none_or(|bytes| bytes > MAX_AUX_BYTES) {
        return Err(format!(
            "mask coverage for {} rows of {} pixels is over the {} MiB a read may take; read it in render, where each band reads only its own rows",
            found.height,
            found.width,
            MAX_AUX_BYTES >> 20
        ));
    }
    if pixels != Some(found.values.len()) {
        return Err(format!("the app sent {} coverage values for a {}x{} plane", found.values.len(), found.width, found.height));
    }
    Ok((json!(PlaneDesc { width: found.width, height: found.height, first_row }), Bulk::Floats(found.values)))
}

fn reply(answered: Result<(Value, Bulk), String>) -> (Vec<u8>, Bulk) {
    let (outcome, bulk) = match answered {
        Ok((value, bulk)) => (Outcome::Ok(value), bulk),
        Err(message) => (Outcome::Err(message), Bulk::None),
    };
    (serde_json::to_vec(&outcome).unwrap_or_default(), bulk)
}

fn answer(cx: &mut HostCx, call: HostCall, bulk: &[u8]) -> Result<(Value, Bulk), String> {
    gate::check(&call, &cx.host, cx.plugin, cx.origin)?;
    let plain = |value: Value| Ok((value, Bulk::None));
    match call {
        HostCall::Core(CoreHostCall::Log { level: asked, message }) => {
            let level = match asked {
                LogLevel::Info => log::Level::Info,
                LogLevel::Warn => log::Level::Warn,
                LogLevel::Panic | LogLevel::Error => log::Level::Error,
            };
            log::log!(target: "plugin", level, "[{}] {message}", cx.plugin.id);
            cx.plugin.journal.push(asked, message);
            plain(Value::Null)
        }
        HostCall::Core(CoreHostCall::Notify { message }) => {
            cx.host.core().notify(&cx.plugin.text(message));
            plain(Value::Null)
        }
        HostCall::Core(CoreHostCall::Command { id, params }) => {
            let answer = cx.host.core().command(&id, params);
            answered(cx, "a command", answer)
        }
        .map(|value| (value, Bulk::None)),
        HostCall::Raster(RasterHostCall::Layer { param }) => image(cx.host.raster()?.layer(&param)),
        HostCall::Raster(RasterHostCall::File { param }) => cx.host.raster()?.file(&param).map(|bytes| (Value::Null, Bulk::Bytes(bytes))),
        HostCall::TimeReads(TimeReadsHostCall::LayerAt { param, time }) => image(cx.host.time()?.layer_at(&param, time)),
        HostCall::TimeReads(TimeReadsHostCall::Source { time }) => image(cx.host.time()?.source(time)),
        HostCall::Raster(RasterHostCall::Masks) if !reads_masks(&cx.host) => plain(json!([])),
        HostCall::Raster(RasterHostCall::MaskCoverage { .. }) if !reads_masks(&cx.host) => plain(Value::Null),
        HostCall::Raster(RasterHostCall::Masks) => plain(json!(cx.host.raster()?.masks())),
        HostCall::Raster(RasterHostCall::MaskCoverage { mask, rows, size }) => {
            let first_row = rows.map_or(0, |[first, _]| first);
            cx.host.raster()?.mask_coverage(mask, rows, size)?.map_or(Ok((Value::Null, Bulk::None)), |found| coverage_reply(found, first_row))
        }
        HostCall::Raster(RasterHostCall::Aux { channels, rows, size }) => {
            let channels = Channel::unique(&channels);
            let first_row = rows.map_or(0, |[first, _]| first);
            cx.host.raster()?.aux(&channels, rows, size)?.map_or(Ok((Value::Null, Bulk::None)), |found| aux_reply(found, &channels, first_row))
        }
        HostCall::Scene(SceneHostCall::Scene) => cx.host.scene()?.scene().map(|scene| (json!(scene), Bulk::None)).ok_or("no scene here".into()),
        HostCall::Scene(SceneHostCall::SceneAt { time }) => {
            cx.host.scene()?.scene_at(time).map(|scene| (json!(scene), Bulk::None)).ok_or("no scene here".into())
        }
        HostCall::Scene(SceneHostCall::Placement { param, time }) => {
            cx.host.scene()?.placement(&param, time).map(|placement| (json!(placement), Bulk::None)).ok_or(format!("no layer is chosen in {param}"))
        }
        HostCall::Core(CoreHostCall::ReadFile { root, path, error_kind }) => {
            let file = if root == Root::User && !cx.plugin.grants.contains(&Permission::FilesRead) {
                cx.plugin.open_picked(&path, false)
            } else {
                resolve(cx.plugin, root, &path).and_then(|at| open_file(&at, FileAccess::Read).map_err(|e| FileError::of(&path, &e)))
            };
            let read = file.and_then(|file| read_file(file, cx.deadline.is_some()).map_err(|e| FileError::of(&path, &e)));
            match read {
                Ok(bytes) => Ok((Value::Null, Bulk::Bytes(bytes))),
                Err(failed) if error_kind == Some(true) => plain(json!(craft_plugin::ReadFailed { failed })),
                Err(failed) => Err(failed.message),
            }
        }
        HostCall::Core(CoreHostCall::WriteFile { root: Root::User, path }) if !cx.plugin.grants.contains(&Permission::FilesWrite) => {
            let mut file = cx.plugin.open_picked(&path, true)?;
            file.set_len(0).and_then(|()| file.write_all(bulk)).map_err(|e| format!("{path}: {e}"))?;
            plain(Value::Null)
        }
        HostCall::Core(CoreHostCall::WriteFile { root, path }) => {
            let at = resolve(cx.plugin, root, &path)?;
            let mut file = open_file(&at, FileAccess::Create).map_err(|e| format!("{path}: {e}"))?;
            regular(&file).and_then(|()| file.set_len(0)).and_then(|()| file.write_all(bulk)).map_err(|e| format!("{path}: {e}"))?;
            plain(Value::Null)
        }
        HostCall::Core(CoreHostCall::ListFiles { root, path }) => {
            let dir = resolve(cx.plugin, root, &path)?;
            let mut names = list_files(&dir).map_err(|e| format!("{path}: {e}"))?;
            names.sort();
            plain(json!(names))
        }
        HostCall::Core(CoreHostCall::CacheGet { key }) => Ok(match memo_get(cx, &key) {
            Some(bytes) => (Value::Bool(true), Bulk::Shared(bytes)),
            None => (Value::Bool(false), Bulk::None),
        }),
        HostCall::Core(CoreHostCall::CachePut { key }) => {
            match cx.memo {
                Some(memo) => cx.plugin.cache.check(&key, bulk).map(|()| memo.set(key, Some(bulk.into())))?,
                None => cx.plugin.cache.put(key, bulk)?,
            }
            if cx.origin != Origin::Render {
                cx.plugin.cache.changed_outside_a_render();
            }
            plain(Value::Null)
        }
        HostCall::Core(CoreHostCall::CacheHas { key }) => plain(Value::Bool(memo_get(cx, &key).is_some())),
        HostCall::Core(CoreHostCall::CacheRemove { key }) => {
            match cx.memo {
                Some(memo) => memo.set(key, None),
                None => cx.plugin.cache.remove(&key),
            }
            if cx.origin != Origin::Render {
                cx.plugin.cache.changed_outside_a_render();
            }
            plain(Value::Null)
        }
        HostCall::Core(CoreHostCall::Start { task, args }) => {
            let project = cx.task.as_ref().map_or_else(|| cx.host.core_ref().project_closed(), |task| task.project());
            cx.engine.start(&task, args, project).map(|id| (json!(id), Bulk::None))
        }
        HostCall::Core(CoreHostCall::Task { id }) => {
            cx.plugin.tasks.get(id).map(|slot| (json!(slot.state()), Bulk::None)).ok_or(format!("no task {id}"))
        }
        HostCall::Core(CoreHostCall::Cancel { id }) => match cx.plugin.tasks.cancel(id) {
            true => plain(Value::Null),
            false => Err(format!("no task {id}")),
        },
        HostCall::Core(CoreHostCall::Progress { fraction, message }) => {
            let task = cx.task.as_ref().ok_or("only a task reports progress; run the work with host::start so it is a task")?;
            task.progress(fraction, cx.plugin.text(message)).map(|()| (Value::Null, Bulk::None))
        }
        HostCall::TimeReads(TimeReadsHostCall::Frame { request }) => image(Some(cx.host.time()?.frame(&request)?)),
        HostCall::TimeReads(TimeReadsHostCall::Audio { request }) => {
            let audio = cx.host.time()?.audio(&request)?;
            Ok((json!(AudioDesc { channels: audio.channels, rate: audio.rate }), Bulk::Floats(audio.samples)))
        }
        HostCall::Core(CoreHostCall::PickFile { request }) => {
            let started = Instant::now();
            let answer = cx.host.core().pick_file(&request);
            let chosen = answered(cx, "a file dialog", answer);
            cx.paused += started.elapsed();
            let chosen = chosen?;
            if let Some(path) = &chosen {
                cx.plugin.remember_pick(path.clone(), request.save)?;
            }
            plain(json!(chosen.map(|path| path.to_string_lossy().into_owned())))
        }
        HostCall::Core(CoreHostCall::Form { mut form }) => {
            form.check()?;
            if let Some(words) = cx.plugin.words.get() {
                form.localise(words);
            }
            let started = Instant::now();
            let answer = cx.host.core().form(&form);
            let answer = answered(cx, "a form", answer);
            cx.paused += started.elapsed();
            plain(json!(answer?.map(|values| form.answer(values)).transpose()?))
        }
        HostCall::Core(CoreHostCall::Locale) => plain(json!(crate::locale::locale())),
        HostCall::Core(CoreHostCall::CommandState { command, enabled, checked }) => {
            cx.host.core().command_state(&command, enabled, checked).map(|()| (Value::Null, Bulk::None))
        }
        HostCall::Core(CoreHostCall::ShowPanel { panel, instance }) => {
            cx.host.core().panel(&panel, instance.as_deref(), true).map(|()| (Value::Null, Bulk::None))
        }
        HostCall::Core(CoreHostCall::ClosePanel { panel, instance }) => {
            cx.host.core().panel(&panel, instance.as_deref(), false).map(|()| (Value::Null, Bulk::None))
        }
        HostCall::Core(CoreHostCall::UploadImage { key, width, height }) => {
            cx.plugin.images.put(key, width, height, bulk).map(|()| (Value::Null, Bulk::None))
        }
        HostCall::Core(CoreHostCall::RemoveImage { key }) => plain(json!(cx.plugin.images.remove(&key))),
        HostCall::Core(CoreHostCall::Cancelled) => {
            plain(json!(cx.host.core_ref().cancel().is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Relaxed))))
        }
        HostCall::TimeReads(TimeReadsHostCall::ParamsAt { time }) => {
            cx.host.time()?.params_at(time).map(|answer| (json!(answer), Bulk::None)).ok_or("no parameters at that time".into())
        }
        HostCall::Core(CoreHostCall::ClipboardRead) => cx.host.core().clipboard().map(|text| (json!(text), Bulk::None)),
        HostCall::Core(CoreHostCall::ClipboardWrite { text }) => cx.host.core().set_clipboard(&text).map(|()| (Value::Null, Bulk::None)),
        HostCall::Core(CoreHostCall::DataGet { place, key }) => Ok(match cx.host.core().data(&cx.plugin.id, place, &key)? {
            Some(bytes) => (Value::Bool(true), Bulk::Bytes(bytes)),
            None => (Value::Bool(false), Bulk::None),
        }),
        HostCall::Core(CoreHostCall::DataSet { place, key, remove }) => {
            cx.host.core().set_data(&cx.plugin.id, place, &key, (!remove).then(|| bulk.to_vec()))?;
            plain(Value::Null)
        }
        HostCall::Doc(DocHostCall::Read { reads }) => {
            super::doc::read(cx.host.doc()?, &cx.plugin.id, &reads).map(|answers| (json!(answers), Bulk::None))
        }
        HostCall::Doc(DocHostCall::Edit { edit }) => super::doc::edit(cx.host.doc()?, &cx.plugin.id, &edit).map(|made| (json!(made), Bulk::None)),
    }
}

/// The app's answer now, or, on a lane, later: the lane thread waits for its ticket. Off a lane this run has no window.
fn answered<T: DeserializeOwned>(cx: &mut HostCx, call: &str, answer: Answer<T>) -> Result<T, String> {
    match (answer, cx.dispatch) {
        (Answer::Now(value), _) => Ok(value),
        (Answer::Refused(why), _) => Err(why),
        (Answer::Later(ticket), Dispatch::Lane(tickets)) => {
            let started = Instant::now();
            let closed = cx.host.core_ref().project_closed();
            let tasks = &cx.plugin.tasks;
            let gone = || tasks.stopped() || closed.as_ref().is_some_and(|closed| closed.load(std::sync::atomic::Ordering::Acquire));
            let reply = tickets.wait(ticket, &gone);
            cx.paused += started.elapsed();
            serde_json::from_value(reply?).map_err(|e| format!("the app answered {call} with something else: {e}"))
        }
        (Answer::Later(_), Dispatch::Blocking) => Err(format!("{call} needs a window, and this run has none")),
    }
}

fn reads_masks(host: &CallHost) -> bool {
    host.effect().is_none_or(|spec| spec.reads.contains(&craft_plugin::Read::Masks))
}

fn image(pixels: Option<Pixels>) -> Result<(Value, Bulk), String> {
    let pixels = pixels.ok_or("no image available")?;
    Ok((json!(ImageDesc { width: pixels.width, height: pixels.height }), Bulk::Pixels(pixels.data)))
}

fn user_path(plugin: &Identity, path: &Path) -> Result<PathBuf, String> {
    let protected = plugin.protected_paths.as_ref().ok_or("the app must supply its protected paths before the plugin can access user files")?;
    if !path.is_absolute() {
        return Err("a user file needs an absolute path; for the plugin's own files use Root::Data or Root::Bundle".into());
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(format!("`{}` must not contain `..`", path.display()));
    }
    let real = canonical_target(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for folder in protected {
        let canonical = canonical_target(folder).map_err(|e| format!("could not check a protected app path: {e}"))?;
        if path.starts_with(folder) || real.starts_with(canonical) {
            return Err("that folder belongs to the app".into());
        }
    }
    Ok(real)
}

pub(super) fn canonical_target(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let existing = path.ancestors().find(|ancestor| ancestor.symlink_metadata().is_ok()).ok_or(std::io::ErrorKind::NotFound)?;
    let remainder = path.strip_prefix(existing).map_err(std::io::Error::other)?;
    Ok(existing.canonicalize()?.join(remainder))
}

fn resolve(plugin: &Identity, root: Root, path: &str) -> Result<PathBuf, FileError> {
    let base = match root {
        Root::User => return user_path(plugin, Path::new(path)).map_err(FileError::other),
        Root::Bundle => &plugin.dir,
        Root::Data => {
            std::fs::create_dir_all(&plugin.data_dir).map_err(|e| FileError::other(e.to_string()))?;
            &plugin.data_dir
        }
    };
    let relative = Path::new(path);
    if !relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(FileError::other(format!("`{path}` must be a plain relative path inside the plugin's folder, such as `presets/look.json`")));
    }
    let base = base.canonicalize().map_err(|e| FileError::other(e.to_string()))?;
    let joined = base.join(relative);
    if joined.symlink_metadata().is_ok_and(|found| found.file_type().is_symlink()) {
        return Err(FileError::other(format!("`{path}` is a link")));
    }
    let anchor = if joined.exists() { joined.clone() } else { joined.parent().unwrap_or(&base).to_path_buf() };
    let anchor = anchor.canonicalize().map_err(|e| FileError::of(path, &e))?;
    anchor.starts_with(&base).then_some(joined).ok_or(FileError::other(format!("`{path}` leaves the plugin's folder")))
}

#[cfg(unix)]
fn open_path(path: &Path, flags: rustix::fs::OFlags, mode: rustix::fs::Mode) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let mut parts = path.components().peekable();
    let root = parts.next().ok_or(std::io::ErrorKind::InvalidInput)?;
    let protect = OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | protect;
    let mut dir = open(root.as_os_str(), directory, Mode::empty())?;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            return Ok(File::from(openat(&dir, part.as_os_str(), flags | protect, mode)?));
        }
        dir = openat(&dir, part.as_os_str(), directory, Mode::empty())?;
    }
    Ok(File::from(dir))
}

#[derive(Clone, Copy)]
enum FileAccess {
    Read,
    Write,
    Create,
}

#[cfg(unix)]
fn open_file(path: &Path, mode: FileAccess) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let (access, mode) = match mode {
        FileAccess::Read => (OFlags::RDONLY, Mode::empty()),
        FileAccess::Write => (OFlags::WRONLY, Mode::empty()),
        FileAccess::Create => (OFlags::WRONLY | OFlags::CREATE, Mode::from_raw_mode(0o666)),
    };
    open_path(path, access | OFlags::NONBLOCK, mode)
}

#[cfg(not(unix))]
fn open_file(path: &Path, mode: FileAccess) -> std::io::Result<File> {
    OpenOptions::new()
        .read(matches!(mode, FileAccess::Read))
        .write(matches!(mode, FileAccess::Write | FileAccess::Create))
        .create(matches!(mode, FileAccess::Create))
        .open(path)
}

fn regular(file: &File) -> std::io::Result<()> {
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("the path is not a regular file"));
    }
    Ok(())
}

fn read_file(file: File, from_helper: bool) -> std::io::Result<Vec<u8>> {
    regular(&file)?;
    let mut bytes = Vec::new();
    if from_helper {
        const LIMIT: u64 = 64 << 20;
        let oversized = || std::io::Error::other("the helper can read at most 64 MiB per file");
        if file.metadata()?.len() > LIMIT {
            return Err(oversized());
        }
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(oversized());
        }
    } else {
        (&file).read_to_end(&mut bytes)?;
    }
    Ok(bytes)
}

#[cfg(unix)]
fn list_files(path: &Path) -> std::io::Result<Vec<String>> {
    use rustix::fs::{Dir, Mode, OFlags};
    let file = open_path(path, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty())?;
    let entries = Dir::read_from(file)?;
    Ok(entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_str().ok()?;
            (!matches!(name, "." | "..")).then(|| name.to_string())
        })
        .collect())
}

#[cfg(not(unix))]
fn list_files(path: &Path) -> std::io::Result<Vec<String>> {
    Ok(std::fs::read_dir(path)?.filter_map(|entry| entry.ok()?.file_name().into_string().ok()).collect())
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::mpsc::channel;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::{Identity, refuse_oversized};
    use crate::cache::{BUDGET, Cache};
    use crate::images::{IMAGE_BUDGET, Images};

    fn identity(dir: &std::path::Path) -> Identity {
        Identity {
            id: "test.serve".into(),
            dir: dir.to_path_buf(),
            data_dir: dir.join("data"),
            protected_paths: Some(vec![dir.join("app")]),
            grants: Default::default(),
            cache: Arc::new(Cache::new(BUDGET)),
            tasks: Default::default(),
            picked: Mutex::new(Vec::new()),
            images: Images::new(IMAGE_BUDGET),
            journal: Default::default(),
            words: Default::default(),
        }
    }

    #[test]
    fn a_picked_file_replaced_by_a_fifo_is_refused_without_waiting_for_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let picked = dir.path().join("picked.txt");
        std::fs::write(&picked, "chosen").unwrap();
        let identity = identity(dir.path());
        identity.remember_pick(picked.clone(), false).unwrap();
        std::fs::remove_file(&picked).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&picked).status().unwrap().success());
        let path = picked.to_str().unwrap();
        std::thread::scope(|scope| {
            let (send, answered) = channel();
            let identity = &identity;
            scope.spawn(move || send.send(identity.open_picked(path, false).map(drop).map_err(String::from)));
            let answer = answered.recv_timeout(Duration::from_secs(5));
            if matches!(answer, Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                drop(std::fs::OpenOptions::new().write(true).open(&picked));
            }
            assert_eq!(answer, Ok(Err(format!("`{path}` is no longer the file the user picked; ask the user to pick it again"))));
            assert!(identity.picked(path, false));
        });
    }

    #[test]
    fn a_missing_protected_file_is_refused_through_its_canonical_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let alias = dir.path().join("alias");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let mut plugin = identity(dir.path());
        plugin.protected_paths = Some(vec![alias.join("state.json")]);
        assert_eq!(super::user_path(&plugin, &real.join("state.json")), Err("that folder belongs to the app".into()));
    }

    #[test]
    fn a_data_write_over_its_limit_is_refused_from_the_request_before_its_bytes_are_read() {
        let refused = |request: &str, bulk| refuse_oversized(request.as_bytes(), bulk).map(|(reply, _)| String::from_utf8(reply).unwrap());
        let set = r#"{"profile":"core","call":"data_set","place":"project","key":"track","remove":false}"#;
        assert_eq!(refused(set, 256 << 10), None);
        assert_eq!(
            refused(set, usize::MAX).unwrap(),
            r#"{"err":"`track` would hold 18446744073709551615 bytes, and one data value holds at most 16384 KiB; split it over several keys or keep it in a file under Root::Data"}"#
        );
        assert_eq!(refused(r#"{"profile":"core","call":"upload_image","key":"k","width":2,"height":3}"#, 24), None);
        assert_eq!(
            refused(r#"{"profile":"core","call":"upload_image","key":"k","width":2,"height":3}"#, 25).unwrap(),
            r#"{"err":"a 2x3 image has 24 bytes, not 25"}"#
        );
        assert_eq!(refused(r#"{"profile":"core","call":"cache_put","key":"k"}"#, 1 << 30), None);
        assert_eq!(
            refused(r#"{"profile":"core","call":"log","level":"info","message":"hi"}"#, 1).unwrap(),
            r#"{"err":"this host call takes no data, and 1 bytes came with it; send it without data"}"#
        );
    }
}
