mod migrate;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use craft_ext_core::catalogue::{Revocation, Severity};
use craft_ext_core::version::Version;
use craft_ext_market::SNAPSHOT;
use craft_ext_store::App;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use craft_plugin::{AppCap, Contributions, Manifest, Read};

use crate::{Bundle, BundleError, Consent, Limits, Offer, Permission, Plugin, RasterRegistry, Refusal, Registry, RunMode};

pub const POLL_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_ISSUES: &str = "https://github.com/arnav-hiwarkar/craft-plugins/issues";
const NATIVE_UNAVAILABLE: &str = "native plug-ins run only on Linux and macOS, so this one cannot start on this system";

pub struct Loaded {
    pub plugin: Plugin,
    pub bundle: Bundle,
    pub data_dir: PathBuf,
    pub revision: u64,
    render_errors: Mutex<BTreeMap<String, String>>,
    command_states: Mutex<BTreeMap<String, (bool, Option<bool>)>>,
    stopped: AtomicBool,
}

impl Loaded {
    pub fn set_command_state(&self, command: &str, enabled: bool, checked: Option<bool>) -> Result<(), String> {
        let commands = &self.plugin.contributions().commands;
        if !commands.iter().any(|spec| spec.id == command) {
            let known: Vec<&str> = commands.iter().map(|spec| spec.id.as_str()).collect();
            return Err(format!("this plugin has no command `{command}`; its commands are {known:?}"));
        }
        let mut states = self.command_states.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        states.insert(command.to_string(), (enabled, checked));
        Ok(())
    }

    pub fn command_state(&self, command: &str) -> (bool, Option<bool>) {
        let states = self.command_states.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        states.get(command).copied().unwrap_or((true, None))
    }

    pub fn runnable(&self, command: &str) -> Result<(), String> {
        if self.command_state(command).0 {
            return Ok(());
        }
        let commands = &self.plugin.contributions().commands;
        let title = commands.iter().find(|spec| spec.id == command).map_or(command, |spec| spec.title.as_str());
        Err(format!("{} turned its command `{title}` off for now, so it did not run", self.bundle.manifest.name))
    }

    pub fn report(&self, effect: &str, error: Option<String>) -> bool {
        let Ok(mut errors) = self.render_errors.lock() else { return false };
        match error {
            Some(error) => {
                let new = errors.get(effect) != Some(&error);
                if new {
                    log::warn!("plugin `{}` effect `{effect}`: {error}", self.bundle.manifest.id);
                }
                errors.insert(effect.to_string(), error);
                new
            }
            None => errors.remove(effect).is_some(),
        }
    }

    pub fn render_error(&self, effect: &str) -> Option<String> {
        self.render_errors.lock().ok()?.get(effect).cloned()
    }

    pub fn local_effect(&self, effect_id: &str) -> Option<&str> {
        let plugin = &self.bundle.manifest.id;
        self.plugin.contributions().effects.iter().map(|e| e.id.as_str()).find(|local| self::effect_id(plugin, local) == effect_id)
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

pub fn effect_id(plugin: &str, effect: &str) -> String {
    format!("{plugin}.{effect}")
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    Running,
    NeedsApproval,
    Disabled,
    Quarantined,
    Unavailable,
    Failed,
}

#[derive(Serialize, Clone, Debug)]
pub struct PermissionInfo {
    pub name: &'static str,
    pub summary: &'static str,
}

#[derive(Serialize, Clone, Debug)]
pub struct Contribution {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<bool>,
}

#[derive(Serialize, Clone, Debug)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub sandboxed: bool,
    pub can_unsandbox: bool,
    pub permissions: Vec<PermissionInfo>,
    pub state: PluginState,
    pub error: Option<String>,
    pub session_only: bool,
    pub effects: Vec<Contribution>,
    pub panels: Vec<Contribution>,
    pub commands: Vec<Contribution>,
    pub path: PathBuf,
    pub digest: Option<String>,
    pub installation: Option<String>,
}

pub enum PluginStatus {
    Running(Arc<Loaded>),
    Data,
    Failed(String),
    Unavailable,
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug)]
pub struct AppId {
    pub id: &'static str,
    pub name: &'static str,
    pub version: Version,
}

impl AppId {
    fn store(&self) -> App {
        App::new(self.id, self.name, &self.version.to_string())
    }
}

/// The app's side of the kit. Each profile it offers is an accessor that answers `Some`; the kit computes its caps
/// from them with [`caps`].
pub trait AppAdapter: Send + Sync + 'static {
    fn app(&self) -> AppId;

    fn raster(&self) -> Option<&dyn RasterRegistry>;

    fn time_reads(&self) -> Option<&dyn Offer>;

    fn scene(&self) -> Option<&dyn Offer>;

    fn doc(&self) -> Option<&dyn Offer>;

    fn runs_native(&self) -> bool {
        cfg!(any(target_os = "linux", target_os = "macos"))
    }

    fn check_data(&self, _bundle: &Bundle) -> Result<(), String> {
        Err(format!("{} has no data-only plug-ins", self.app().name))
    }

    fn register_data(&self, bundle: &Bundle) -> Result<(), String> {
        self.check_data(bundle)
    }

    fn unregister_data(&self, _plugin: &str) {}
}

/// What `app` offers plugins: one cap per profile it answers, and mask detail when its raster profile reads masks.
pub fn caps(app: &dyn AppAdapter) -> BTreeSet<AppCap> {
    let profiles = [
        (AppCap::Raster, app.raster().is_some()),
        (AppCap::TimeReads, app.time_reads().is_some()),
        (AppCap::Scene, app.scene().is_some()),
        (AppCap::Doc, app.doc().is_some()),
        (AppCap::MaskDetail, app.raster().is_some_and(|raster| raster.offers(&Read::Masks))),
    ];
    profiles.into_iter().filter_map(|(cap, offered)| offered.then_some(cap)).collect()
}

/// What a plugin needs of the app: rendering for effects, each declared read's profile, the document for document permissions.
pub fn needs(manifest: &Manifest, contributions: &Contributions) -> BTreeSet<AppCap> {
    let effects = (!contributions.effects.is_empty()).then_some(AppCap::Raster);
    let reads = contributions.effects.iter().flat_map(|effect| effect.reads.iter().map(Read::profile));
    let doc = manifest
        .permissions
        .iter()
        .any(|permission| matches!(permission, Permission::DocumentRead | Permission::DocumentWrite))
        .then_some(AppCap::Doc);
    effects.into_iter().chain(reads).chain(doc).collect()
}

/// Refuses a plugin that needs a cap `app` does not offer, or declares a read its profile does not answer.
fn check_needs(app: &dyn AppAdapter, manifest: &Manifest, contributions: &Contributions) -> Result<(), String> {
    let name = app.app().name;
    let offered = caps(app);
    if let Some(cap) = needs(manifest, contributions).into_iter().find(|cap| !offered.contains(cap)) {
        return Err(format!("plugin needs {cap}, which {name} does not offer; it cannot be installed here"));
    }
    let profile = |read: &Read| match read.profile() {
        AppCap::Raster => app.raster().map(|raster| raster as &dyn Offer),
        AppCap::TimeReads => app.time_reads(),
        AppCap::Scene => app.scene(),
        AppCap::Doc => app.doc(),
        AppCap::MaskDetail => None,
    };
    let reads = contributions.effects.iter().flat_map(|effect| &effect.reads);
    match reads.into_iter().find(|read| !profile(read).is_some_and(|offer| offer.offers(read))) {
        Some(read) => Err(format!("plugin needs to read {read:?}, which {name} does not offer; it cannot be installed here")),
        None => Ok(()),
    }
}

pub enum StoreAt {
    Private(PathBuf),
    Suite { root: PathBuf, legacy: Option<PathBuf> },
}

pub struct Options {
    pub store: StoreAt,
    pub safe_mode: bool,
    pub revocations: fn(&Path) -> Vec<Revocation>,
    pub poll_interval: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub effects: bool,
    pub items: bool,
}

#[derive(PartialEq, Debug)]
struct Installed {
    consent: Option<Consent>,
    digest: Option<String>,
    installation: Option<String>,
}

struct Entry {
    status: PluginStatus,
    catalogue_disabled: bool,
}

enum StartSource<'a> {
    Store(&'a Bundle),
    Development(&'a Bundle),
}

struct State {
    registry: Registry,
    run_registry: Registry,
    suite: Option<PathBuf>,
    generation: u64,
    seen: BTreeMap<String, Installed>,
    catalogue_modified: Option<SystemTime>,
    revocations: Vec<Revocation>,
    read_revocations: fn(&Path) -> Vec<Revocation>,
    last_poll: Instant,
    poll_interval: Duration,
    session_only: Vec<Bundle>,
    plugins: BTreeMap<String, Entry>,
    safe_mode: bool,
    changed: Changed,
}

pub struct Lifecycle<A: AppAdapter> {
    app: A,
    state: Mutex<State>,
    tickets: crate::Tickets,
}

fn load(app: &dyn AppAdapter, registry: &Registry, bundle: &Bundle, digest: &str, grants: BTreeSet<Permission>) -> Result<Arc<Loaded>, String> {
    let id = &bundle.manifest.id;
    let data_dir = registry.data_dir(id);
    let plugin = Plugin::open_with_protected_paths(bundle, digest, grants, data_dir.clone(), Limits::default(), registry.protected_paths(id))
        .map_err(|e| e.to_string())?;
    let mut hasher = DefaultHasher::new();
    bundle.manifest.version.hash(&mut hasher);
    digest.hash(&mut hasher);
    crate::validate(&bundle.manifest, plugin.contributions())?;
    check_needs(app, &bundle.manifest, plugin.contributions())?;
    if let Some(raster) = app.raster() {
        crate::admit(raster, plugin.contributions())?;
    }
    let loaded = Loaded {
        bundle: bundle.clone(),
        plugin,
        data_dir,
        revision: hasher.finish(),
        render_errors: Mutex::new(BTreeMap::new()),
        command_states: Mutex::default(),
        stopped: AtomicBool::new(false),
    };
    Ok(Arc::new(loaded))
}

fn catalogue_modified(suite: &Path) -> Option<SystemTime> {
    fs::metadata(suite.join(craft_ext_store::CATALOGUE_DIR).join(SNAPSHOT)).ok()?.modified().ok()
}

fn issues_url(source: &str) -> Option<String> {
    let mut url = url::Url::parse(source).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    if path.split('/').filter(|part| !part.is_empty()).count() < 2 {
        return None;
    }
    let path = path.strip_suffix(".git").unwrap_or(path);
    let suffix = if url.host_str() == Some("gitlab.com") { "/-/issues" } else { "/issues" };
    let path = if path.ends_with(suffix) { path.to_string() } else { format!("{path}{suffix}") };
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

impl State {
    fn take_changed(&mut self) -> Changed {
        std::mem::take(&mut self.changed)
    }

    fn running(&self, id: &str) -> Option<&Arc<Loaded>> {
        match &self.plugins.get(id)?.status {
            PluginStatus::Running(loaded) => Some(loaded),
            _ => None,
        }
    }

    fn running_plugins(&self) -> impl Iterator<Item = &Arc<Loaded>> {
        self.plugins.values().filter_map(|entry| match &entry.status {
            PluginStatus::Running(loaded) => Some(loaded),
            _ => None,
        })
    }

    fn start(&mut self, app: &impl AppAdapter, source: StartSource<'_>) {
        let bundle = match source {
            StartSource::Store(bundle) | StartSource::Development(bundle) => bundle,
        };
        let id = bundle.manifest.id.clone();
        self.stop(app, &id);
        if self.safe_mode {
            return;
        }
        let catalogue_disabled = self.catalogue_disables(bundle);
        let status = self.starting(app, source, &id);
        self.changed.items = true;
        self.plugins.insert(id, Entry { status, catalogue_disabled });
    }

    fn starting(&mut self, app: &impl AppAdapter, source: StartSource<'_>, id: &str) -> PluginStatus {
        let (bundle, grants, digest) = match source {
            StartSource::Development(bundle) => match Bundle::read(&bundle.dir) {
                Ok((read, digest)) if read.manifest.id == id => {
                    self.session_only.iter_mut().filter(|kept| kept.manifest.id == id).for_each(|kept| *kept = read.clone());
                    match self.registry.revocation_of(&read) {
                        Ok(Some(revocation)) if revocation.severity == Severity::Disable => {
                            return PluginStatus::Refused(Refusal::Revoked(Severity::Disable));
                        }
                        Ok(_) => {}
                        Err(error) => return PluginStatus::Failed(error.to_string()),
                    }
                    (read.clone().with_mode(RunMode::Sandboxed), read.manifest.permissions.clone(), digest)
                }
                Ok(_) => return PluginStatus::Failed("its manifest now names another plug-in; load it for this session again".into()),
                Err(error) => return PluginStatus::Failed(error.to_string()),
            },
            StartSource::Store(bundle) => match self.registry.approved(bundle) {
                Ok(approved) => (approved.bundle, approved.grants, approved.digest),
                Err(refusal) => return PluginStatus::Refused(refusal),
            },
        };
        let named = app.app();
        if !bundle.manifest.supports(named.id, &named.version.to_string()) {
            return PluginStatus::Failed(format!("this plug-in does not support {} {}", named.name, named.version));
        }
        if bundle.manifest.is_data_only() {
            return match app.register_data(&bundle) {
                Ok(()) => PluginStatus::Data,
                Err(error) => {
                    log::warn!("plugin `{id}` did not load: {error}");
                    PluginStatus::Failed(error)
                }
            };
        }
        if bundle.mode != RunMode::Sandboxed && !app.runs_native() {
            return PluginStatus::Unavailable;
        }
        if bundle.mode == RunMode::Unsandboxed
            && let Err(error) = self.write_run_marker(Some((id, &digest)))
        {
            return PluginStatus::Failed(error.to_string());
        }
        match load(app, &self.registry, &bundle, &digest, grants) {
            Ok(loaded) => {
                if let Some(raster) = app.raster() {
                    raster.register(&loaded);
                }
                self.changed.effects = true;
                PluginStatus::Running(loaded)
            }
            Err(error) => {
                log::warn!("plugin `{id}` did not load: {error}");
                PluginStatus::Failed(error)
            }
        }
    }

    fn stop(&mut self, app: &impl AppAdapter, id: &str) {
        let Some(entry) = self.plugins.remove(id) else { return };
        self.changed.items = true;
        match entry.status {
            PluginStatus::Data => app.unregister_data(id),
            PluginStatus::Running(loaded) => {
                loaded.stopped.store(true, Ordering::Release);
                loaded.plugin.cancel_all();
                if let Some(raster) = app.raster() {
                    raster.unregister(id);
                }
                self.changed.effects = true;
            }
            PluginStatus::Failed(_) | PluginStatus::Unavailable | PluginStatus::Refused(_) => {}
        }
    }

    fn sync_store_if_changed(&mut self, app: &impl AppAdapter, name: &AppId) {
        if self.store_changed() {
            self.reconcile_store(app, name, None);
        }
    }

    /// A store that cannot be read has not changed: the running plug-ins stay as they are until it can.
    fn store_changed(&self) -> bool {
        let Ok(generation) = self.registry.generation() else { return false };
        generation != self.generation || self.suite.as_deref().is_some_and(|suite| catalogue_modified(suite) != self.catalogue_modified)
    }

    fn installed_state(&self, bundles: &[Bundle]) -> BTreeMap<String, Installed> {
        let state = |bundle: &Bundle| {
            let id = bundle.manifest.id.clone();
            let installed = Installed {
                consent: self.registry.consent(&id).cloned(),
                digest: bundle.digest().ok(),
                installation: bundle.installation().map(str::to_owned),
            };
            (id, installed)
        };
        bundles.iter().map(state).collect()
    }

    fn catalogue_disables(&self, bundle: &Bundle) -> bool {
        matches!(self.registry.revocation_of(bundle), Ok(Some(revocation)) if revocation.severity >= Severity::Disable)
    }

    fn catalogue_changed(&self, installed: &[Bundle]) -> BTreeSet<String> {
        let installed = installed.iter().filter(|bundle| !self.is_session_only(&bundle.manifest.id)).cloned();
        let effective = installed.chain(self.session_only.iter().cloned());
        let moved =
            |bundle: &Bundle| self.plugins.get(&bundle.manifest.id).is_some_and(|entry| entry.catalogue_disabled != self.catalogue_disables(bundle));
        effective.filter(moved).map(|bundle| bundle.manifest.id).collect()
    }

    fn reconcile_store(&mut self, app: &impl AppAdapter, name: &AppId, restart: Option<&str>) -> bool {
        self.refresh_store(name);
        let Some(bundles) = self.readable_installed() else { return false };
        let mut forced = self.catalogue_changed(&bundles);
        forced.extend(restart.map(String::from));
        let now = self.installed_state(&bundles);
        let mut changed: BTreeSet<String> =
            self.seen.keys().chain(now.keys()).filter(|id| self.seen.get(*id) != now.get(*id) && !self.is_session_only(id)).cloned().collect();
        changed.extend(forced.iter().cloned());
        let starts: Vec<Bundle> =
            bundles.into_iter().filter(|bundle| changed.contains(&bundle.manifest.id) && !self.is_session_only(&bundle.manifest.id)).collect();
        let development: Vec<_> = self.session_only.iter().filter(|bundle| forced.contains(&bundle.manifest.id)).cloned().collect();
        changed.iter().for_each(|id| self.stop(app, id));
        self.start_bundles(app, &starts, &development);
        self.record_running();
        self.seen = now;
        !changed.is_empty()
    }

    fn refresh_store(&mut self, name: &AppId) {
        if let Ok(generation) = self.registry.generation() {
            self.generation = generation;
        }
        let Some(suite) = &self.suite else {
            self.registry = Registry::open(self.registry.root(), &name.store());
            return;
        };
        self.registry = Registry::for_app(suite, &name.store());
        let modified = catalogue_modified(suite);
        if modified != self.catalogue_modified {
            self.revocations = (self.read_revocations)(suite);
            self.catalogue_modified = modified;
        }
        self.registry.set_revocations(self.revocations.clone());
    }

    fn poll_store(&mut self, app: &impl AppAdapter, name: &AppId) -> bool {
        if self.last_poll.elapsed() < self.poll_interval {
            return false;
        }
        self.last_poll = Instant::now();
        self.store_changed() && self.reconcile_store(app, name, None)
    }

    fn is_session_only(&self, id: &str) -> bool {
        self.session_only.iter().any(|bundle| bundle.manifest.id == id)
    }

    fn forget_session_copy(&mut self, id: &str) -> bool {
        let before = self.session_only.len();
        self.session_only.retain(|bundle| bundle.manifest.id != id);
        self.session_only.len() != before
    }

    fn installed(&self) -> Result<Vec<Bundle>, BundleError> {
        Ok(self.registry.bundles()?.into_iter().flatten().collect())
    }

    fn readable_installed(&self) -> Option<Vec<Bundle>> {
        let unreadable = |error: &BundleError| log::warn!("the plug-in store cannot be read, so the running plug-ins are left as they are: {error}");
        self.installed().inspect_err(unreadable).ok()
    }

    fn reload(&mut self, app: &impl AppAdapter, name: &AppId) {
        self.refresh_store(name);
        let Some(mut bundles) = self.readable_installed() else { return };
        self.seen = self.installed_state(&bundles);
        let known: Vec<String> = self.plugins.keys().cloned().collect();
        known.iter().for_each(|id| self.stop(app, id));
        bundles.retain(|bundle| !self.is_session_only(&bundle.manifest.id));
        self.start_bundles(app, &bundles, &self.session_only.clone());
        self.record_running();
    }

    fn start_bundles(&mut self, app: &impl AppAdapter, installed: &[Bundle], development: &[Bundle]) {
        let mut sources: Vec<_> = installed.iter().map(StartSource::Store).chain(development.iter().map(StartSource::Development)).collect();
        sources.sort_by_key(|source| match source {
            StartSource::Store(bundle) | StartSource::Development(bundle) => bundle.manifest.is_data_only(),
        });
        for source in sources {
            self.start(app, source);
        }
    }

    fn write_run_marker(&mut self, starting: Option<(&str, &str)>) -> Result<(), BundleError> {
        let mut native = self
            .running_plugins()
            .filter(|loaded| loaded.bundle.mode == RunMode::Unsandboxed)
            .filter_map(|loaded| Some((loaded.bundle.manifest.id.clone(), loaded.bundle.folder_digest()?)))
            .collect::<BTreeMap<_, _>>();
        native.extend(starting.map(|(id, digest)| (id.to_owned(), digest.to_owned())));
        if native.is_empty() { self.run_registry.end_run() } else { self.run_registry.mark_running(&native) }
    }

    fn record_running(&mut self) {
        if let Err(error) = self.write_run_marker(None) {
            log::warn!("the plug-in run marker could not be updated: {error}");
        }
    }

    fn find(&self, id: &str) -> Result<Bundle, String> {
        if let Some(session) = self.session_only.iter().find(|bundle| bundle.manifest.id == id) {
            return Ok(session.clone());
        }
        self.registry.bundle(id).map_err(|error| error.to_string())?.ok_or_else(|| format!("plugin `{id}` is not installed"))
    }

    fn info(&self, name: &AppId, bundle: &Bundle, session_only: bool) -> PluginInfo {
        let manifest = &bundle.manifest;
        let status = self.plugins.get(&manifest.id).map(|entry| &entry.status);
        let loaded = match status {
            Some(PluginStatus::Running(loaded)) => Some(loaded),
            _ => None,
        };
        let (state, error) = match status {
            Some(PluginStatus::Running(loaded)) => match loaded.plugin.failure() {
                Some(error) => (PluginState::Failed, Some(error)),
                None => (PluginState::Running, None),
            },
            Some(PluginStatus::Data) => (PluginState::Running, None),
            Some(PluginStatus::Failed(error)) => (PluginState::Failed, Some(error.clone())),
            Some(PluginStatus::Unavailable) => (PluginState::Unavailable, Some(NATIVE_UNAVAILABLE.to_string())),
            Some(PluginStatus::Refused(Refusal::Disabled)) => (PluginState::Disabled, None),
            Some(PluginStatus::Refused(refusal @ Refusal::Quarantined(_))) => (PluginState::Quarantined, Some(refusal.to_string())),
            Some(PluginStatus::Refused(Refusal::NotApproved)) => (PluginState::NeedsApproval, None),
            Some(PluginStatus::Refused(refusal)) => (PluginState::NeedsApproval, Some(refusal.to_string())),
            None if self.safe_mode => (PluginState::Disabled, Some(format!("{} started in safe mode, so no plug-ins were started", name.name))),
            None => (PluginState::NeedsApproval, None),
        };
        let found = loaded.map(|l| l.plugin.contributions().clone()).unwrap_or_default();
        let named = |id: &str, title: &str| Contribution { id: id.to_string(), title: title.to_string(), enabled: None, checked: None };
        PluginInfo {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            author: manifest.author.clone(),
            description: manifest.description.clone(),
            sandboxed: if session_only { true } else { self.registry.mode(manifest) == RunMode::Sandboxed },
            can_unsandbox: !session_only && manifest.can_choose_unsandboxed(),
            permissions: manifest.permissions.iter().map(|p| PermissionInfo { name: p.name(), summary: p.summary() }).collect(),
            state,
            error,
            session_only,
            effects: found.effects.iter().map(|e| named(&effect_id(&manifest.id, &e.id), &e.name)).collect(),
            panels: found.panels.iter().map(|p| named(&p.id, &p.title)).collect(),
            commands: found
                .commands
                .iter()
                .map(|c| {
                    let (enabled, checked) = loaded.map_or((true, None), |loaded| loaded.command_state(&c.id));
                    Contribution { enabled: Some(enabled), checked, ..named(&c.id, &c.title) }
                })
                .collect(),
            path: bundle.dir.clone(),
            digest: if session_only { None } else { bundle.folder_digest() },
            installation: bundle.installation().map(str::to_owned),
        }
    }
}

impl<A: AppAdapter> Lifecycle<A> {
    pub fn open(app: A, options: Options) -> Lifecycle<A> {
        let name = app.app();
        let (mut registry, suite) = match options.store {
            StoreAt::Private(root) => (Registry::open(&root, &name.store()), None),
            StoreAt::Suite { root, legacy } => {
                if let Some(legacy) = legacy
                    && let Err(error) = migrate::migrate(&name, &legacy, &root, options.revocations)
                {
                    log::warn!("the old plug-in store was not migrated: {error}");
                }
                (Registry::for_app(&root, &name.store()), Some(root))
            }
        };
        if let Err(error) = migrate::recover(&mut registry, &name) {
            log::warn!("the last run's plug-in marker was not read: {error}");
        }
        let run_registry =
            suite.as_deref().map_or_else(|| Registry::open(registry.root(), &name.store()), |root| Registry::for_app(root, &name.store()));
        let mut state = State {
            registry,
            run_registry,
            suite,
            generation: 0,
            seen: BTreeMap::new(),
            catalogue_modified: None,
            revocations: Vec::new(),
            read_revocations: options.revocations,
            last_poll: Instant::now(),
            poll_interval: options.poll_interval,
            session_only: Vec::new(),
            plugins: BTreeMap::new(),
            safe_mode: options.safe_mode,
            changed: Changed::default(),
        };
        state.reload(&app, &name);
        Lifecycle { app, state: Mutex::new(state), tickets: crate::Tickets::default() }
    }

    /// The table the app issues [`crate::Ticket`]s from when it answers a host call later; lanes wait on it through
    /// [`Plugin::call_on_lane`].
    pub fn tickets(&self) -> &crate::Tickets {
        &self.tickets
    }

    /// Answers a host call the app answered `Later`; the plugin waiting on `ticket` goes on with `reply`.
    pub fn answer(&self, ticket: crate::Ticket, reply: Result<Value, String>) {
        self.tickets.answer(ticket, reply);
    }

    pub fn app(&self) -> &A {
        &self.app
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    pub fn suite(&self) -> Option<PathBuf> {
        self.lock().suite.clone()
    }

    pub fn store_root(&self) -> PathBuf {
        let state = self.lock();
        state.suite.clone().unwrap_or_else(|| state.registry.root().to_path_buf())
    }

    pub fn poll(&self) -> Changed {
        let mut state = self.lock();
        state.poll_store(&self.app, &self.app.app());
        state.take_changed()
    }

    pub fn reload(&self) -> Changed {
        let mut state = self.lock();
        state.reload(&self.app, &self.app.app());
        state.take_changed()
    }

    pub fn end_run(&self) {
        if let Err(error) = self.lock().run_registry.end_run() {
            log::warn!("the plug-in run marker was not removed: {error}");
        }
    }

    pub fn list(&self) -> Result<Vec<PluginInfo>, String> {
        let state = self.lock();
        let name = self.app.app();
        let installed = state.installed().map_err(|error| error.to_string())?;
        let installed = installed.into_iter().filter(|bundle| !state.is_session_only(&bundle.manifest.id));
        let installed = installed.map(|bundle| state.info(&name, &bundle, false));
        let session_only = state.session_only.iter().map(|bundle| state.info(&name, bundle, true));
        Ok(installed.chain(session_only).collect())
    }

    pub fn get(&self, id: &str) -> Option<Arc<Loaded>> {
        self.lock().running(id).cloned()
    }

    pub fn running(&self) -> Vec<Arc<Loaded>> {
        self.lock().running_plugins().cloned().collect()
    }

    pub fn effect_owner(&self, effect_id: &str) -> Result<(Arc<Loaded>, String), String> {
        let state = self.lock();
        state
            .running_plugins()
            .find_map(|loaded| Some((loaded.clone(), loaded.local_effect(effect_id)?.to_string())))
            .ok_or_else(|| format!("the plug-in that provides `{effect_id}` is not running"))
    }

    pub fn install(&self, source: &Path) -> Result<(PluginInfo, Changed), String> {
        let name = self.app.app();
        let mut state = self.lock();
        state.sync_store_if_changed(&self.app, &name);
        let check = |bundle: &Bundle| {
            crate::validate(&bundle.manifest, &Default::default())?;
            if bundle.manifest.is_data_only() {
                self.app.check_data(bundle)?;
            }
            Ok(())
        };
        let bundle = state.registry.install_checked(source, check).map_err(|e| e.to_string())?;
        let id = &bundle.manifest.id;
        let had_session_copy = state.forget_session_copy(id);
        let result = if bundle.manifest.is_data_only() { state.registry.approve(&bundle) } else { Ok(()) };
        state.reconcile_store(&self.app, &name, had_session_copy.then_some(id));
        result.map_err(|error| error.to_string())?;
        let active = state.find(id)?;
        let info = if active.dir == bundle.dir {
            state.info(&name, &active, false)
        } else {
            let mut info = state.info(&name, &bundle, false);
            info.state = PluginState::NeedsApproval;
            info.error = None;
            info.effects.clear();
            info.panels.clear();
            info.commands.clear();
            info
        };
        Ok((info, state.take_changed()))
    }

    pub fn approve(&self, id: &str, digest: &str, installation: &str) -> Result<(PluginInfo, Changed), String> {
        let name = self.app.app();
        let mut state = self.lock();
        state.sync_store_if_changed(&self.app, &name);
        let bundle = state.registry.version(id, digest).map_err(|error| error.to_string())?.shown_in(installation);
        let result = state.registry.approve_digest(&bundle, digest);
        if result.is_ok() {
            state.forget_session_copy(id);
        }
        state.reconcile_store(&self.app, &name, result.is_ok().then_some(id));
        result.map_err(|e| e.to_string())?;
        Ok((state.info(&name, &bundle, false), state.take_changed()))
    }

    pub fn set_sandboxed(&self, id: &str, sandboxed: bool) -> Result<(PluginInfo, Changed), String> {
        let name = self.app.app();
        let mut state = self.lock();
        state.sync_store_if_changed(&self.app, &name);
        let installed = state.registry.bundle(id).map_err(|error| error.to_string())?;
        let bundle = installed.ok_or_else(|| format!("plugin `{id}` is not installed"))?;
        if !state.registry.consent(id).is_some_and(|consent| consent.enabled) {
            return Err(format!("allow plugin `{id}` before choosing how it runs"));
        }
        let result = state.registry.set_unsandboxed(&bundle.manifest, !sandboxed);
        state.reconcile_store(&self.app, &name, result.is_ok().then_some(id));
        result.map_err(|e| e.to_string())?;
        Ok((state.info(&name, &bundle, false), state.take_changed()))
    }

    pub fn disable(&self, id: &str) -> Result<Changed, String> {
        self.remove(id, Registry::disable)
    }

    pub fn uninstall(&self, id: &str) -> Result<Changed, String> {
        self.remove(id, Registry::uninstall)
    }

    fn remove(&self, id: &str, change: impl FnOnce(&mut Registry, &str) -> Result<(), BundleError>) -> Result<Changed, String> {
        let name = self.app.app();
        let mut state = self.lock();
        let had_session_copy = state.forget_session_copy(id);
        let result = change(&mut state.registry, id);
        state.reconcile_store(&self.app, &name, had_session_copy.then_some(id));
        match result {
            Err(BundleError::NotInstalled(_)) if had_session_copy => Ok(state.take_changed()),
            other => other.map(|()| state.take_changed()).map_err(|e| e.to_string()),
        }
    }

    pub fn load_for_session(&self, dir: &Path) -> Result<(PluginInfo, Changed), String> {
        let name = self.app.app();
        let bundle = Bundle::open(dir).map_err(|e| e.to_string())?;
        crate::validate(&bundle.manifest, &Default::default())?;
        if !bundle.manifest.has_wasm() && !bundle.manifest.is_data_only() {
            return Err("a native plugin runs only after it is installed and approved".into());
        }
        let mut state = self.lock();
        state.sync_store_if_changed(&self.app, &name);
        state.session_only.retain(|b| b.manifest.id != bundle.manifest.id);
        state.session_only.push(bundle.clone());
        state.start(&self.app, StartSource::Development(&bundle));
        state.record_running();
        let info = state.info(&name, &bundle, true);
        match &info.error {
            Some(error) => Err(error.clone()),
            None => Ok((info, state.take_changed())),
        }
    }

    pub fn restart(&self, id: &str) -> Result<Changed, String> {
        let name = self.app.app();
        let mut state = self.lock();
        state.sync_store_if_changed(&self.app, &name);
        let bundle = state.find(id)?;
        let session_only = state.is_session_only(id);
        let source = if session_only { StartSource::Development(&bundle) } else { StartSource::Store(&bundle) };
        state.start(&self.app, source);
        state.record_running();
        let info = state.info(&name, &bundle, session_only);
        if info.state == PluginState::Running {
            return Ok(state.take_changed());
        }
        Err(info.error.unwrap_or_else(|| format!("plugin `{id}` is not enabled")))
    }

    pub fn report_url(&self, id: Option<&str>) -> String {
        let state = self.lock();
        let Some(id) = id else { return DEFAULT_ISSUES.into() };
        let installed = state.find(id).ok().and_then(|bundle| issues_url(&bundle.manifest.source));
        installed
            .or_else(|| {
                let suite = state.suite.as_ref()?;
                let id = craft_ext_core::id::ExtensionId::new(id).ok()?;
                let index = craft_ext_market::suite_catalogue(suite).cached().ok()?;
                issues_url(&index.package(&id)?.repo)
            })
            .unwrap_or_else(|| DEFAULT_ISSUES.into())
    }

    pub fn store_command(&self, id: &str, params: &Value) -> Option<Result<(Value, Changed), String>> {
        let text = |key: &str| params.get(key).and_then(Value::as_str).ok_or_else(|| format!("`{id}` needs a `{key}` string"));
        let info = |(info, changed): (PluginInfo, Changed)| serde_json::to_value(info).map(|value| (value, changed)).map_err(|e| e.to_string());
        let null = |changed: Changed| (Value::Null, changed);
        let result = match id {
            "plugin.list" => self.list().map(|plugins| (json!(plugins), Changed::default())),
            "plugin.install" => text("path").and_then(|path| self.install(Path::new(path))).and_then(info),
            "plugin.load" => text("path").and_then(|path| self.load_for_session(Path::new(path))).and_then(info),
            "plugin.approve" => (|| self.approve(text("id")?, text("digest")?, text("installation")?))().and_then(info),
            "plugin.setSandbox" => {
                let sandboxed = params.get("sandboxed").and_then(Value::as_bool).ok_or("`plugin.setSandbox` needs a `sandboxed` boolean".to_string());
                sandboxed.and_then(|sandboxed| self.set_sandboxed(text("id")?, sandboxed)).and_then(info)
            }
            "plugin.disable" => text("id").and_then(|id| self.disable(id)).map(null),
            "plugin.uninstall" => text("id").and_then(|id| self.uninstall(id)).map(null),
            "plugin.restart" => text("id").and_then(|id| self.restart(id)).map(null),
            "plugin.report" => Ok((json!({"url": self.report_url(params.get("id").and_then(Value::as_str))}), Changed::default())),
            "plugin.reload" => Ok(null(self.reload())),
            "plugin.log" => {
                let after = params.get("after").and_then(Value::as_u64).unwrap_or(0);
                let load = params.get("load").and_then(Value::as_u64);
                text("id").and_then(|plugin| {
                    let loaded = self.get(plugin).ok_or_else(|| format!("plugin `{plugin}` is not running"))?;
                    Ok((json!(loaded.plugin.log_page(after, load)), Changed::default()))
                })
            }
            _ => return None,
        };
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::issues_url;

    #[test]
    fn a_problem_report_goes_to_the_issues_of_the_plugins_source_repository() {
        assert_eq!(issues_url("https://github.com/acme/glow.git").as_deref(), Some("https://github.com/acme/glow/issues"));
        assert_eq!(issues_url("https://github.com/acme/glow/issues/").as_deref(), Some("https://github.com/acme/glow/issues"));
        assert_eq!(issues_url("https://gitlab.com/acme/glow").as_deref(), Some("https://gitlab.com/acme/glow/-/issues"));
        assert_eq!(issues_url("https://user:token@github.com/acme/glow"), None);
        assert_eq!(issues_url("file:///home/acme/glow"), None);
        assert_eq!(issues_url("https://github.com/acme"), None);
    }
}
