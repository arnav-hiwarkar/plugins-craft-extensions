mod doc;
mod gate;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod helper;
mod pixels;
mod serve;
mod tasks;
mod wasm;

use craft_plugin::CoreCall;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use craft_plugin::{Call, Outcome, Permission, RunMode, TaskState};
use serde_json::Value;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use self::helper::Helper;
use self::serve::{HostCx, Identity};
use self::tasks::{PROJECT_CLOSED, Project, Slot, Tasks};
use self::wasm::{WasmGuest, WasmModule};
pub(crate) use crate::cache::Staged;
use crate::cache::{BUDGET, Cache};
use crate::host::{CallHost, CoreCallHost, Headless, Origin};
use crate::images::{IMAGE_BUDGET, Images, PluginImage};
use crate::plugin::Dispatch;
use crate::plugin::{Instance, Io, Limits, PluginError, Scope};
use crate::registry::Bundle;

const COMPILED_DIR: &str = ".compiled";

fn compile_cache(data_dir: &Path) -> PathBuf {
    data_dir.parent().unwrap_or(data_dir).join(COMPILED_DIR)
}

struct LazyModule {
    bundle: Bundle,
    digest: String,
    record: String,
    cache: PathBuf,
    kept: Option<(String, Vec<u8>)>,
    module: OnceLock<Result<(String, WasmModule), PluginError>>,
}

impl LazyModule {
    fn bytes(&self) -> Result<Vec<u8>, String> {
        self.bundle.entry_if_unchanged(&self.digest)
    }

    fn get(&self) -> Result<&WasmModule, PluginError> {
        let loaded = self.module.get_or_init(|| {
            let (name, bytes) = match &self.kept {
                Some((name, _)) => (name.clone(), None),
                None => {
                    let bytes = self.bytes().map_err(PluginError::Load)?;
                    (wasm::name_of(&bytes)?, Some(bytes))
                }
            };
            let module = WasmModule::load(&name, &self.cache, || bytes.map_or_else(|| self.bytes(), Ok))?;
            Ok((name, module))
        });
        loaded.as_ref().map(|(_, module)| module).map_err(Clone::clone)
    }

    fn name(&self) -> Option<&str> {
        match &self.kept {
            Some((name, _)) => Some(name),
            None => self.module.get()?.as_ref().ok().map(|(name, _)| name.as_str()),
        }
    }

    fn instantiate(&self) -> Result<WasmGuest, PluginError> {
        self.get()?.instantiate()
    }
}

enum Kind {
    Wasm {
        module: Box<LazyModule>,
        main: Mutex<Option<Box<WasmGuest>>>,
        tool: Mutex<Option<Box<WasmGuest>>>,
        pool: Mutex<Vec<WasmGuest>>,
    },
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Helper(Box<Helper>),
    #[cfg(feature = "testing")]
    Static(Box<craft_plugin::Plugin>),
}

pub(crate) struct Engine {
    identity: Identity,
    kind: Kind,
    work_budget: Duration,
}

impl Engine {
    pub fn open(
        bundle: &Bundle,
        digest: &str,
        grants: BTreeSet<Permission>,
        data_dir: PathBuf,
        protected_paths: Option<Vec<PathBuf>>,
        limits: Limits,
    ) -> Result<Arc<Engine>, PluginError> {
        let protected_paths = match (bundle.protected_paths(), protected_paths) {
            (Some(registry_paths), extra) => Some(registry_paths.iter().cloned().chain(extra.into_iter().flatten()).collect()),
            (None, extra) => extra,
        };
        let mut dir = bundle.dir.clone();
        let kind = if bundle.mode == RunMode::Sandboxed {
            let (record, cache) = (wasm::name_of(digest.as_bytes())?, compile_cache(&data_dir));
            let kept = wasm::described(&cache, &record);
            let module = LazyModule { bundle: bundle.clone(), digest: digest.to_string(), record, cache, kept, module: OnceLock::new() };
            Kind::Wasm { module: Box::new(module), main: Mutex::new(None), tool: Mutex::new(None), pool: Mutex::new(Vec::new()) }
        } else {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                let helper = Helper::new(bundle, digest, &data_dir, protected_paths.as_deref().unwrap_or_default())?;
                dir = helper.dir().to_path_buf();
                Kind::Helper(Box::new(helper))
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            return Err(PluginError::Load("native helpers are available on Linux and macOS".into()));
        };
        Ok(Engine::with(kind, &bundle.manifest.id, dir, grants, data_dir, protected_paths, limits.work))
    }

    #[cfg(feature = "testing")]
    pub fn in_process(
        plugin: craft_plugin::Plugin,
        id: &str,
        dir: PathBuf,
        grants: BTreeSet<Permission>,
        data_dir: PathBuf,
        limits: Limits,
    ) -> Arc<Engine> {
        Engine::with(Kind::Static(Box::new(plugin)), id, dir, grants, data_dir, Some(Vec::new()), limits.work)
    }

    fn with(
        kind: Kind,
        id: &str,
        dir: PathBuf,
        grants: BTreeSet<Permission>,
        data_dir: PathBuf,
        mut protected_paths: Option<Vec<PathBuf>>,
        work_budget: Duration,
    ) -> Arc<Engine> {
        if let Some(paths) = &mut protected_paths {
            paths.extend([dir.clone(), data_dir.clone(), compile_cache(&data_dir)]);
        }
        let identity = Identity {
            id: id.into(),
            dir,
            protected_paths,
            data_dir,
            grants,
            cache: Arc::new(Cache::new(BUDGET)),
            tasks: Tasks::default(),
            picked: Mutex::new(Vec::new()),
            images: Images::new(IMAGE_BUDGET),
            journal: Default::default(),
            words: OnceLock::new(),
        };
        Arc::new(Engine { identity, kind, work_budget })
    }

    pub fn keep_words(&self, words: craft_plugin::Words) {
        let _ = self.identity.words.set(words);
    }

    pub fn words(&self) -> Option<&craft_plugin::Words> {
        self.identity.words.get()
    }

    pub fn journal(&self) -> &crate::journal::Journal {
        &self.identity.journal
    }

    pub fn granted(&self, permission: Permission) -> bool {
        self.identity.grants.contains(&permission)
    }

    pub fn module_digest(&self) -> Option<&str> {
        match &self.kind {
            Kind::Wasm { module, .. } => module.name(),
            _ => None,
        }
    }

    pub fn started(&self) -> bool {
        match &self.kind {
            Kind::Wasm { module, .. } => matches!(module.module.get(), Some(Ok(_))),
            _ => true,
        }
    }

    pub fn failure(&self) -> Option<String> {
        match &self.kind {
            Kind::Wasm { module, .. } => module.module.get()?.as_ref().err().map(ToString::to_string),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Kind::Helper(helper) => helper.failure(),
            #[cfg(feature = "testing")]
            Kind::Static(_) => None,
        }
    }

    pub fn described(&self) -> Option<Vec<u8>> {
        match &self.kind {
            Kind::Wasm { module, .. } => module.kept.as_ref().map(|(_, reply)| reply.clone()),
            _ => None,
        }
    }

    pub fn keep_described(&self, reply: &[u8]) {
        if let Kind::Wasm { module, .. } = &self.kind
            && let Some(name) = module.name()
        {
            wasm::keep_described(&module.cache, &module.record, name, reply);
        }
    }

    pub fn cached(&self, key: &str) -> Option<Arc<[u8]>> {
        self.identity.cache.get(key)
    }

    pub fn image(&self, key: &str) -> Option<Arc<PluginImage>> {
        self.identity.images.get(key)
    }

    pub fn uncache(&self, key: &str) {
        self.identity.cache.remove(key);
        self.identity.cache.changed_outside_a_render();
    }

    pub fn cached_in(&self, memo: &Staged, key: &str) -> Option<Arc<[u8]>> {
        memo.get(key).unwrap_or_else(|| self.cached(key))
    }

    pub fn commit(&self, memo: Staged) {
        self.identity.cache.commit(memo);
    }

    pub fn cache_generation(&self) -> u64 {
        self.identity.cache.generation()
    }

    pub fn call(
        self: &Arc<Self>,
        request: &[u8],
        io: Io,
        host: CallHost<'_>,
        (origin, instance): (Origin, Instance),
        budget: Duration,
        Scope { cancel, memo, dispatch }: Scope,
    ) -> Result<Vec<u8>, PluginError> {
        crate::measure::plugin_call(request);
        let reply = self.answer(request, io, host, (origin, instance), budget, Scope { cancel, memo, dispatch });
        if let Ok(reply) = &reply {
            crate::measure::add(|live| &live.bytes_from_plugin, reply.len() as u64);
        }
        reply
    }

    fn answer(
        self: &Arc<Self>,
        request: &[u8],
        io: Io,
        host: CallHost<'_>,
        (origin, instance): (Origin, Instance),
        budget: Duration,
        Scope { cancel, memo, dispatch }: Scope,
    ) -> Result<Vec<u8>, PluginError> {
        let mut cx = HostCx {
            host,
            plugin: &self.identity,
            engine: self,
            origin,
            task: None,
            on_task_thread: false,
            paused: Duration::ZERO,
            deadline: None,
            memo,
            dispatch,
        };
        match &self.kind {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Kind::Helper(helper) => {
                let cancelled = || cancel.as_ref().is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Relaxed));
                helper.call(request, io, &mut cx, budget, cancel.as_ref().map(|_| &cancelled as &dyn Fn() -> bool))
            }
            #[cfg(feature = "testing")]
            Kind::Static(plugin) => Ok(test_guest(plugin, request, io, &mut cx)),
            Kind::Wasm { module, .. } if instance == Instance::Hook => module.instantiate()?.call(request, io, &mut cx, budget, cancel),
            Kind::Wasm { module, main, tool, .. } if instance != Instance::Pooled => {
                let kept = if instance == Instance::Tool { tool } else { main };
                let mut slot = kept.lock().map_err(|_| PluginError::Trap("an earlier call panicked".into()))?;
                let mut guest = match slot.take() {
                    Some(guest) => guest,
                    None => Box::new(module.instantiate()?),
                };
                let reply = guest.call(request, io, &mut cx, budget, cancel)?;
                *slot = Some(guest);
                Ok(reply)
            }
            Kind::Wasm { module, pool, .. } => {
                let pooled = pool.lock().ok().and_then(|mut pool| pool.pop());
                let mut guest = match pooled {
                    Some(guest) => guest,
                    None => module.instantiate()?,
                };
                let reply = guest.call(request, io, &mut cx, budget, cancel)?;
                if let Ok(mut pool) = pool.lock()
                    && pool.len() < rayon::current_num_threads()
                    && guest.may_stay_idle()
                {
                    pool.push(guest);
                }
                Ok(reply)
            }
        }
    }

    pub fn accept_drop(&self, path: &Path) -> Result<(), String> {
        self.identity.remember_pick(path.to_path_buf(), false)
    }

    pub fn know_tasks(&self, names: Vec<String>) {
        self.identity.tasks.know(names);
    }

    pub fn start(self: &Arc<Self>, task: &str, args: Value, project: Project) -> Result<u64, String> {
        let request = serde_json::to_vec(&Call::Core(CoreCall::Task { task: task.into(), args })).map_err(|e| e.to_string())?;
        let (id, slot) = self.identity.tasks.add(task, project)?;
        let (engine, running) = (self.clone(), slot.clone());
        let name = task.to_string();
        let spawned = std::thread::Builder::new().name(format!("craft-plugin-task-{id}")).spawn(move || {
            let outcome = engine.run_task(&request, &running);
            if let Err(error) = &outcome {
                engine.identity.journal.push(craft_plugin::LogLevel::Error, format!("task `{name}` failed: {error}"));
            }
            running.finish(outcome);
        });
        if let Err(error) = spawned {
            slot.finish(Err(error.to_string()));
        }
        Ok(id)
    }

    fn run_task(self: &Arc<Self>, request: &[u8], slot: &Arc<Slot>) -> Result<Value, String> {
        let mut detached = Headless;
        let mut cx = HostCx {
            host: CallHost::Core(&mut detached),
            plugin: &self.identity,
            engine: self,
            origin: Origin::Task,
            task: Some(slot.clone()),
            on_task_thread: true,
            paused: Duration::ZERO,
            deadline: None,
            memo: None,
            dispatch: Dispatch::Blocking,
        };
        let reply = match &self.kind {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Kind::Helper(helper) => helper
                .call(request, Io::None, &mut cx, self.work_budget, Some(&|| slot.overdue() || slot.project_closed()))
                .map_err(|e| e.to_string())?,
            #[cfg(feature = "testing")]
            Kind::Static(plugin) => test_guest(plugin, request, Io::None, &mut cx),
            Kind::Wasm { module, .. } => {
                module.instantiate().and_then(|mut guest| guest.run_task(request, &mut cx, slot.clone())).map_err(|e| e.to_string())?
            }
        };
        let outcome: Outcome<Value> = serde_json::from_slice(&reply).map_err(|e| e.to_string())?;
        outcome.into()
    }

    pub fn tasks(&self) -> Vec<TaskState> {
        self.identity.tasks.list()
    }

    pub fn running_tasks(&self) -> usize {
        self.identity.tasks.running()
    }

    pub fn cancel(&self, id: u64) -> bool {
        self.identity.tasks.cancel(id)
    }

    pub fn cancel_all(&self) {
        self.identity.tasks.cancel_all();
    }

    pub fn pump(self: &Arc<Self>, host: &mut dyn CoreCallHost) -> usize {
        let queue = self.identity.tasks.take_queue();
        let served = queue.len();
        for forwarded in queue {
            if forwarded.deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                continue;
            }
            if forwarded.task.project_closed() {
                let _ =
                    forwarded.reply.send((serde_json::to_vec(&Outcome::<Value>::Err(PROJECT_CLOSED.into())).unwrap_or_default(), serve::Bulk::None));
                continue;
            }
            let mut cx = HostCx {
                host: CallHost::Core(&mut *host),
                plugin: &self.identity,
                engine: self,
                origin: Origin::Task,
                task: Some(forwarded.task.clone()),
                on_task_thread: false,
                paused: Duration::ZERO,
                deadline: None,
                memo: None,
                dispatch: Dispatch::Blocking,
            };
            let answer = serve::guarded(&mut cx, &forwarded.request, &forwarded.bulk);
            let _ = forwarded.reply.send(answer);
        }
        self.identity.tasks.cancel_orphans();
        served
    }
}

#[cfg(feature = "testing")]
fn test_guest(plugin: &craft_plugin::Plugin, request: &[u8], io: Io<'_>, cx: &mut HostCx<'_, '_>) -> Vec<u8> {
    let mut io = pixels::Pixels::from(io);
    let (parts, blank) = io.parts(true);
    let mut pixels = parts.concat();
    pixels.resize(pixels.len() + blank / size_of::<craft_plugin::Pixel>(), [0.0; 4]);
    let mut respond = |request: &[u8], bulk: &[u8]| {
        let (reply, bulk) = serve::guarded(cx, request, bulk);
        (reply, bulk.bytes().to_vec())
    };
    let reply = craft_plugin_helper::testing::dispatch(plugin, request, &mut pixels, &mut respond);
    if let Some((skip, out)) = io.written(&reply)
        && let Some(returned) = pixels.get(skip..skip + out.len())
    {
        out.copy_from_slice(returned);
    }
    reply
}
