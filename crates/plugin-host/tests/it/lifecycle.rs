use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_ext_core::catalogue::{Revocation, Severity};
use craft_ext_core::version::{Version, VersionReq};
use craft_ext_market::SNAPSHOT;
use craft_plugin::Read;
use craft_plugin_host::lifecycle::{AppAdapter, AppId, Changed, Lifecycle, Loaded, Options, PluginInfo, PluginState, StoreAt};
use craft_plugin_host::{Bundle, BundleError, Offer, RasterRegistry, Refusal, Registry, TaskStatus};
use serde_json::{Value, json};

use super::{Kind, Recorder};

const APP: &str = "testapp";

#[derive(Default)]
struct App {
    no_native: bool,
    no_scene: bool,
    events: Mutex<Vec<String>>,
}

impl App {
    fn note(&self, event: String) {
        self.events.lock().unwrap().push(event);
    }

    fn count(&self, event: &str) -> usize {
        self.events.lock().unwrap().iter().filter(|seen| *seen == event).count()
    }
}

impl Offer for App {
    fn offers(&self, _read: &Read) -> bool {
        true
    }
}

impl RasterRegistry for App {
    fn supports(&self, _kind: &craft_plugin::ParamKind) -> bool {
        true
    }

    fn register(&self, loaded: &Arc<Loaded>) {
        self.note(format!("register {}", loaded.bundle.manifest.id));
    }

    fn unregister(&self, plugin: &str) {
        self.note(format!("unregister {plugin}"));
    }
}

impl AppAdapter for App {
    fn app(&self) -> AppId {
        AppId { id: APP, name: "Test App", version: Version::new(1, 0, 0) }
    }

    fn raster(&self) -> Option<&dyn RasterRegistry> {
        Some(self)
    }

    fn time_reads(&self) -> Option<&dyn Offer> {
        Some(self)
    }

    fn scene(&self) -> Option<&dyn Offer> {
        (!self.no_scene).then_some(self as &dyn Offer)
    }

    fn doc(&self) -> Option<&dyn Offer> {
        Some(self)
    }

    fn runs_native(&self) -> bool {
        !self.no_native
    }

    fn check_data(&self, _bundle: &Bundle) -> Result<(), String> {
        Ok(())
    }

    fn register_data(&self, bundle: &Bundle) -> Result<(), String> {
        self.note(format!("data {}", bundle.manifest.id));
        Ok(())
    }

    fn unregister_data(&self, plugin: &str) {
        self.note(format!("undata {plugin}"));
    }
}

fn store_app() -> craft_plugin_host::App {
    craft_plugin_host::App::new(APP, "Test App", "1.0.0")
}

fn no_revocations(_: &Path) -> Vec<Revocation> {
    Vec::new()
}

fn options(store: StoreAt, revocations: fn(&Path) -> Vec<Revocation>) -> Options {
    Options { store, safe_mode: false, revocations, poll_interval: Duration::ZERO }
}

fn suite_at(suite: &Path, revocations: fn(&Path) -> Vec<Revocation>) -> Lifecycle<App> {
    Lifecycle::open(App::default(), options(StoreAt::Suite { root: suite.to_path_buf(), legacy: None }, revocations))
}

fn migrate(legacy: &Path, suite: &Path) -> Lifecycle<App> {
    Lifecycle::open(App::default(), options(StoreAt::Suite { root: suite.to_path_buf(), legacy: Some(legacy.to_path_buf()) }, no_revocations))
}

fn data_bundle(dir: &Path, id: &str) -> PathBuf {
    let bundle = dir.join(id);
    fs::create_dir_all(&bundle).unwrap();
    let manifest = format!(r#"{{"id": "{id}", "name": "Looks", "version": "1.0.0", "api": 3, "contributes": {{"luts": ["a.cube"]}}}}"#);
    fs::write(bundle.join("plugin.json"), manifest).unwrap();
    fs::write(bundle.join("a.cube"), "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n").unwrap();
    bundle
}

fn probe_bundle(dir: &Path, id: &str, version: &str, entry: Value) -> PathBuf {
    let (_built, probe) = super::bundle(Kind::Wasm, &[]);
    let bundle = dir.join(id);
    fs::create_dir_all(&bundle).unwrap();
    fs::copy(probe.dir.join("probe.wasm"), bundle.join("probe.wasm")).unwrap();
    let manifest = json!({"id": id, "name": "Probe", "version": version, "api": 3, "entry": entry});
    fs::write(bundle.join("plugin.json"), manifest.to_string()).unwrap();
    bundle
}

fn revocation(id: &str, severity: Severity) -> Revocation {
    Revocation {
        id: craft_ext_core::id::ExtensionId::new(id).ok(),
        versions: None,
        sha256: None,
        vendor: None,
        severity,
        reason: "stolen keys".into(),
        date: "2026-11-27".into(),
    }
}

fn disable_revocation(id: &str) -> Revocation {
    revocation(id, Severity::Disable)
}

fn touch_catalogue(suite: &Path) {
    let catalogue = suite.join(craft_ext_store::CATALOGUE_DIR);
    fs::create_dir_all(&catalogue).unwrap();
    fs::write(catalogue.join(SNAPSHOT), "").unwrap();
}

fn listed(plugins: &Lifecycle<App>, id: &str) -> PluginInfo {
    plugins.list().unwrap().into_iter().find(|info| info.id == id).unwrap()
}

fn revoked(plugins: &Lifecycle<App>, id: &str) -> bool {
    let info = listed(plugins, id);
    info.state == PluginState::NeedsApproval && info.error == Some(Refusal::Revoked(Severity::Disable).to_string())
}

fn running_tasks(loaded: &Loaded) -> Vec<(u64, TaskStatus)> {
    loaded.plugin.tasks().iter().map(|state| (state.id, state.status)).collect()
}

#[test]
fn approval_refuses_a_bundle_replaced_after_it_was_classified() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("pack");
    fs::create_dir_all(&dir).unwrap();
    let manifest = r#"{"id": "test.swapped", "name": "Swapped", "version": "1.0.0", "api": 3, "contributes": {"luts": ["a.cube"]}}"#;
    fs::write(dir.join("plugin.json"), manifest).unwrap();
    fs::write(dir.join("a.cube"), "").unwrap();
    let mut registry = Registry::open(&root.path().join("registry"), &store_app());
    let installed = registry.install(&dir).unwrap();
    let shown = installed.folder_digest().unwrap();
    fs::write(installed.dir.join("plugin.wasm"), b"\0asm").unwrap();
    let error = registry.approve_digest(&installed, &shown).unwrap_err();
    assert!(matches!(error, BundleError::Refused(_, Refusal::Changed(_))), "{error}");
    assert!(registry.consent("test.swapped").is_none_or(|consent| !consent.enabled));
}

#[test]
fn the_old_plugin_folder_moves_into_the_suite_once_with_its_consent_and_data() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let mut old = Registry::open(&legacy, &store_app());
    let installed = old.install(&data_bundle(root.path(), "test.moved")).unwrap();
    old.approve(&installed).unwrap();
    fs::create_dir_all(old.data_dir("test.moved")).unwrap();
    fs::write(old.data_dir("test.moved").join("prefs.json"), "{}").unwrap();

    let plugins = migrate(&legacy, &suite);

    let moved = Registry::for_app(&suite, &store_app());
    assert!(moved.consent("test.moved").is_some_and(|consent| consent.enabled));
    assert_eq!(fs::read_to_string(moved.data_dir("test.moved").join("prefs.json")).unwrap(), "{}");
    assert!(!legacy.exists() && legacy.with_extension("migrated").is_dir());
    assert_eq!(listed(&plugins, "test.moved").state, PluginState::Running);

    fs::create_dir_all(&legacy).unwrap();
    migrate(&legacy, &suite);
    assert!(legacy.is_dir());
}

#[test]
fn a_malformed_old_store_is_kept_and_retried() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let mut old = Registry::open(&legacy, &store_app());
    let installed = old.install(&data_bundle(root.path(), "test.kept-old")).unwrap();
    old.approve(&installed).unwrap();
    drop(old);
    let store = legacy.join(craft_ext_store::STORE_FILE);
    let good = fs::read(&store).unwrap();
    fs::write(&store, b"{ not json").unwrap();

    migrate(&legacy, &suite);

    assert!(legacy.is_dir() && !legacy.with_extension("migrated").exists());
    assert!(Registry::for_app(&suite, &store_app()).current("test.kept-old").unwrap().is_none());

    fs::write(&store, good).unwrap();
    let plugins = migrate(&legacy, &suite);

    assert!(!legacy.exists() && legacy.with_extension("migrated").is_dir());
    assert_eq!(listed(&plugins, "test.kept-old").state, PluginState::Running);
}

fn migrated_from_the_catalogue(root: &Path, id: &str) -> (PathBuf, PathBuf) {
    let (legacy, suite) = (root.join("Plugins"), root.join("suite"));
    let mut old = Registry::open(&legacy, &store_app());
    let installed = old.install_from_store(&data_bundle(root, id), craft_ext_store::Origin::store("aa", "vendor")).unwrap();
    old.approve(&installed).unwrap();
    drop(old);
    assert_eq!(listed(&migrate(&legacy, &suite), id).state, PluginState::Running);
    assert!(!legacy.exists());
    (legacy, suite)
}

#[test]
fn a_migrated_catalogue_release_keeps_its_digest_revocation() {
    let root = tempfile::tempdir().unwrap();
    let id = "test.migrated-revoked";
    let (_, suite) = migrated_from_the_catalogue(root.path(), id);

    touch_catalogue(&suite);
    let plugins = suite_at(&suite, revoke_archive_aa);

    assert!(revoked(&plugins, id));
    assert_eq!(plugins.app().count(&format!("data {id}")), 0);
}

#[test]
fn a_migrated_catalogue_release_is_still_offered_its_update() {
    let root = tempfile::tempdir().unwrap();
    let id = "test.migrated-update";
    let (_, suite) = migrated_from_the_catalogue(root.path(), id);

    let mut registry = Registry::for_app(&suite, &store_app());
    assert_eq!(registry.origin(id).unwrap(), Some(craft_ext_store::Origin::store("aa", "vendor")));
    let newer = data_bundle(&root.path().join("newer"), id);
    let manifest = newer.join("plugin.json");
    fs::write(&manifest, fs::read_to_string(&manifest).unwrap().replace("1.0.0", "1.1.0")).unwrap();
    let installation = registry.current(id).unwrap().unwrap().installation().unwrap().to_string();
    let (updated, moved) = registry.update_from_store(&newer, craft_ext_store::Origin::store("bb", "vendor"), &installation).unwrap();
    assert_eq!((updated.manifest.version.as_str(), moved), ("1.1.0", vec![APP.to_string()]));
}

#[test]
fn one_unreadable_old_plugin_does_not_stop_the_others_from_moving() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let mut old = Registry::open(&legacy, &store_app());
    let installed = old.install(&data_bundle(root.path(), "test.good")).unwrap();
    old.approve(&installed).unwrap();
    fs::create_dir_all(old.data_dir("test.good")).unwrap();
    fs::write(old.data_dir("test.good").join("prefs.json"), "{}").unwrap();
    let broken = legacy.join("test.broken");
    fs::create_dir_all(&broken).unwrap();
    fs::write(broken.join("plugin.json"), "not json").unwrap();
    let interrupted = Registry::for_app(&suite, &store_app()).data_dir("test.good").with_file_name(".test.good.migrating");
    fs::create_dir_all(&interrupted).unwrap();
    fs::write(interrupted.join("half.json"), "{").unwrap();

    migrate(&legacy, &suite);

    let moved = Registry::for_app(&suite, &store_app());
    assert!(moved.consent("test.good").is_some_and(|consent| consent.enabled));
    assert!(moved.data_dir("test.good").join("prefs.json").is_file());
    assert!(!moved.data_dir("test.good").join("half.json").exists());
    assert!(!interrupted.exists());
    assert!(!legacy.exists() && legacy.with_extension("migrated").join("test.broken").is_dir());
}

#[test]
fn failed_data_copy_stays_disabled_and_retries_without_undoing_other_migrations() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let mut source = Registry::open(&legacy, &store_app());
    let target = Registry::for_app(&suite, &store_app());
    for id in ["test.copy-good", "test.copy-failed"] {
        let bundle = source.install(&data_bundle(root.path(), id)).unwrap();
        source.approve(&bundle).unwrap();
        fs::create_dir_all(source.data_dir(id)).unwrap();
        fs::write(source.data_dir(id).join("settings.json"), id).unwrap();
    }
    let blocked = target.data_dir("test.copy-failed");
    fs::create_dir_all(blocked.parent().unwrap()).unwrap();
    fs::write(&blocked, "obstruction").unwrap();

    migrate(&legacy, &suite);

    let mut target = Registry::for_app(&suite, &store_app());
    assert!(target.consent("test.copy-good").unwrap().enabled);
    assert_eq!(fs::read_to_string(target.data_dir("test.copy-good").join("settings.json")).unwrap(), "test.copy-good");
    assert!(target.consent("test.copy-failed").is_none());
    assert!(source.data_dir("test.copy-failed").join("settings.json").is_file());
    assert!(!legacy.with_extension("migrated").exists());

    target.disable("test.copy-good").unwrap();
    fs::remove_file(blocked).unwrap();
    migrate(&legacy, &suite);

    let target = Registry::for_app(&suite, &store_app());
    assert!(!target.consent("test.copy-good").unwrap().enabled);
    assert!(target.consent("test.copy-failed").unwrap().enabled);
    assert_eq!(fs::read_to_string(target.data_dir("test.copy-failed").join("settings.json")).unwrap(), "test.copy-failed");
    assert!(!legacy.exists() && legacy.with_extension("migrated").is_dir());
}

#[test]
fn migration_recovers_the_legacy_run_before_importing_consent() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let id = "test.migration-crash";
    let mut source = Registry::open(&legacy, &store_app());
    let installed = source.install(&data_bundle(root.path(), id)).unwrap();
    source.approve(&installed).unwrap();
    source.mark_running(&BTreeMap::from([(id.to_string(), installed.folder_digest().unwrap())])).unwrap();
    drop(source);

    migrate(&legacy, &suite);

    let target = Registry::for_app(&suite, &store_app());
    assert_eq!(target.grants(&target.current(id).unwrap().unwrap()), Err(Refusal::Disabled));
}

const KEEPS_CHOICE: &str = "test.migration-keeps-choice";

fn disable_while_migrating(suite: &Path) -> Vec<Revocation> {
    Registry::for_app(suite, &store_app()).disable(KEEPS_CHOICE).unwrap();
    Vec::new()
}

#[test]
fn migration_cannot_replace_a_shared_consent_committed_after_opening_the_registry() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let mut source = Registry::open(&legacy, &store_app());
    let installed = source.install(&data_bundle(root.path(), KEEPS_CHOICE)).unwrap();
    source.approve(&installed).unwrap();
    drop(source);
    let launcher = Registry::for_app(&suite, &store_app()).install(&installed.dir).unwrap();
    assert!(Registry::for_app(&suite, &store_app()).consent(KEEPS_CHOICE).is_none());

    let plugins =
        Lifecycle::open(App::default(), options(StoreAt::Suite { root: suite.clone(), legacy: Some(legacy.clone()) }, disable_while_migrating));

    assert_eq!(Registry::for_app(&suite, &store_app()).grants(&launcher), Err(Refusal::Disabled));
    assert_eq!(plugins.app().count(&format!("data {KEEPS_CHOICE}")), 0);
    assert!(!legacy.exists() && legacy.with_extension("migrated").is_dir());
}

#[test]
fn migration_does_not_transfer_consent_to_a_changed_shared_bundle() {
    let root = tempfile::tempdir().unwrap();
    let (legacy, suite) = (root.path().join("Plugins"), root.path().join("suite"));
    let id = "test.changed-migration";
    let mut source = Registry::open(&legacy, &store_app());
    let bundle = source.install(&data_bundle(root.path(), id)).unwrap();
    source.approve(&bundle).unwrap();
    drop(source);
    let installed = Registry::for_app(&suite, &store_app()).install(&bundle.dir).unwrap();
    fs::write(installed.dir.join("a.cube"), "LUT_1D_SIZE 2\n1 1 1\n0 0 0\n").unwrap();

    let plugins = migrate(&legacy, &suite);

    assert!(Registry::for_app(&suite, &store_app()).consent(id).is_none());
    assert_eq!(plugins.app().count(&format!("data {id}")), 0);
    assert!(legacy.is_dir() && !legacy.with_extension("migrated").exists());
}

#[test]
fn a_problem_report_goes_to_the_issues_of_the_plugins_source_repository() {
    let root = tempfile::tempdir().unwrap();
    let plugins = Lifecycle::open(App::default(), options(StoreAt::Private(root.path().join("registry")), no_revocations));
    let report = |id: &str, source: &str| {
        let dir = data_bundle(root.path(), id);
        let manifest = json!({"id": id, "name": "Looks", "version": "1.0.0", "api": 3, "source": source, "contributes": {"luts": ["a.cube"]}});
        fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
        plugins.install(&dir).unwrap();
        plugins.report_url(Some(id))
    };
    let fallback = plugins.report_url(None);

    assert_eq!(report("test.report-git", "https://github.com/acme/glow.git"), "https://github.com/acme/glow/issues");
    assert_eq!(report("test.report-issues", "https://github.com/acme/glow/issues/"), "https://github.com/acme/glow/issues");
    assert_eq!(report("test.report-gitlab", "https://gitlab.com/acme/glow"), "https://gitlab.com/acme/glow/-/issues");
    assert_eq!(report("test.report-token", "https://user:token@github.com/acme/glow"), fallback);
    assert_eq!(report("test.report-file", "file:///home/acme/glow"), fallback);
    assert_eq!(report("test.report-owner", "https://github.com/acme"), fallback);
    assert_eq!(plugins.report_url(Some("test.report-absent")), fallback);
}

#[test]
fn a_store_change_restarts_only_the_plugins_it_touched() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    for id in ["test.kept", "test.turned"] {
        let installed = registry.install(&data_bundle(root.path(), id)).unwrap();
        registry.approve(&installed).unwrap();
    }
    drop(registry);
    let plugins = suite_at(&suite, no_revocations);

    plugins.disable("test.kept").unwrap();
    let shown = listed(&plugins, "test.kept");
    plugins.approve(&shown.id, shown.digest.as_deref().unwrap(), shown.installation.as_deref().unwrap()).unwrap();
    assert_eq!(plugins.poll(), Changed::default());
    let kept_starts = plugins.app().count("data test.kept");

    Registry::for_app(&suite, &store_app()).disable("test.turned").unwrap();
    assert!(plugins.poll().items);
    assert_eq!(plugins.app().count("data test.kept"), kept_starts);
    assert_eq!(listed(&plugins, "test.kept").state, PluginState::Running);
    assert_eq!(plugins.app().count("undata test.turned"), 1);
    assert_eq!(listed(&plugins, "test.turned").state, PluginState::Disabled);
}

#[test]
fn a_local_approval_also_applies_a_launcher_disable() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let running = registry.install(&data_bundle(root.path(), "test.launcher-disabled")).unwrap();
    registry.approve(&running).unwrap();
    registry.install(&data_bundle(root.path(), "test.locally-approved")).unwrap();
    drop(registry);
    let plugins = suite_at(&suite, no_revocations);
    assert_eq!(listed(&plugins, "test.launcher-disabled").state, PluginState::Running);

    Registry::for_app(&suite, &store_app()).disable("test.launcher-disabled").unwrap();
    let shown = listed(&plugins, "test.locally-approved");
    let (approved, _) = plugins.approve(&shown.id, shown.digest.as_deref().unwrap(), shown.installation.as_deref().unwrap()).unwrap();
    assert_eq!(approved.state, PluginState::Running);

    assert_eq!(plugins.app().count("undata test.launcher-disabled"), 1);
    assert_eq!(listed(&plugins, "test.launcher-disabled").state, PluginState::Disabled);
}

fn revoke_test_revoked(_: &Path) -> Vec<Revocation> {
    vec![disable_revocation("test.revoked")]
}

#[test]
fn a_plugin_the_catalogue_disables_is_refused_at_load_without_a_network() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let installed = registry.install(&data_bundle(root.path(), "test.revoked")).unwrap();
    registry.approve(&installed).unwrap();
    drop(registry);
    assert_eq!(listed(&suite_at(&suite, revoke_test_revoked), "test.revoked").state, PluginState::Running);

    touch_catalogue(&suite);
    let plugins = suite_at(&suite, revoke_test_revoked);
    assert!(revoked(&plugins, "test.revoked"));
    assert_eq!(plugins.app().count("data test.revoked"), 0);
}

fn revoke_one_of_two(_: &Path) -> Vec<Revocation> {
    vec![revocation("test.revocation-kept", Severity::Advisory), disable_revocation("test.revocation-disabled")]
}

#[test]
fn a_catalogue_revocation_stops_the_plugin_it_disables_and_leaves_the_others_running_with_their_tasks() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    for id in ["test.revocation-kept", "test.revocation-disabled"] {
        let installed = registry.install(&probe_bundle(root.path(), id, "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
        registry.approve(&installed).unwrap();
    }
    drop(registry);
    let plugins = suite_at(&suite, revoke_one_of_two);
    let kept = plugins.get("test.revocation-kept").expect("the plugin the revocation does not touch runs");
    let disabled = plugins.get("test.revocation-disabled").expect("the plugin the revocation disables runs before it");
    let task = kept.plugin.start("forever", Value::Null, &Recorder::default()).unwrap();
    assert_eq!(running_tasks(&kept), vec![(task, TaskStatus::Running)]);

    touch_catalogue(&suite);
    assert!(plugins.poll().effects);

    assert!(plugins.get("test.revocation-disabled").is_none());
    assert!(disabled.stopped());
    assert!(revoked(&plugins, "test.revocation-disabled"));
    assert!(Arc::ptr_eq(&kept, &plugins.get("test.revocation-kept").expect("the other plugin still runs")));
    assert!(!kept.stopped());
    assert_eq!(running_tasks(&kept), vec![(task, TaskStatus::Running)]);
    kept.plugin.cancel_all();
}

#[test]
fn shared_startup_recovers_before_loading_the_approved_release() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let id = "test.shared-crash";
    let mut registry = Registry::for_app(&suite, &store_app());
    let installed = registry.install(&probe_bundle(root.path(), id, "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
    registry.approve(&installed).unwrap();
    registry.mark_running(&BTreeMap::from([(id.to_owned(), installed.folder_digest().unwrap())])).unwrap();
    drop(registry);

    let plugins = suite_at(&suite, no_revocations);
    assert!(plugins.get(id).is_none());
    assert_eq!(listed(&plugins, id).state, PluginState::Quarantined);
}

#[test]
fn an_unreadable_store_lists_an_error_and_leaves_the_running_plugins() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let id = "test.unreadable-store";
    let mut registry = Registry::for_app(&suite, &store_app());
    let installed = registry.install(&probe_bundle(root.path(), id, "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
    registry.approve(&installed).unwrap();
    let plugins = suite_at(&suite, no_revocations);
    assert!(plugins.get(id).is_some());

    fs::write(suite.join(craft_ext_store::STORE_FILE), "{").unwrap();
    touch_catalogue(&suite);
    plugins.poll();
    plugins.reload();

    assert!(plugins.get(id).is_some_and(|loaded| !loaded.stopped()));
    assert!(plugins.list().is_err());
}

#[test]
fn restarting_a_development_override_never_loads_the_unapproved_installed_bundle() {
    let root = tempfile::tempdir().unwrap();
    let id = "test.shadowed-restart";
    let store = root.path().join("store");
    let plugins = Lifecycle::open(App::default(), options(StoreAt::Private(store.clone()), no_revocations));
    let installed = probe_bundle(&root.path().join("install"), id, "1.0.0", json!({"wasm": "probe.wasm"}));
    let development = probe_bundle(&root.path().join("dev"), id, "2.0.0", json!({"wasm": "probe.wasm"}));
    assert_eq!(plugins.install(&installed).unwrap().0.state, PluginState::NeedsApproval);
    plugins.load_for_session(&development).unwrap();

    plugins.restart(id).unwrap();
    let running = plugins.get(id).unwrap();
    assert_eq!(running.bundle.manifest.version, "2.0.0");
    assert_eq!(running.bundle.dir, development);
    assert!(Registry::open(&store, &store_app()).consent(id).is_none());
}

fn revoke_first_release(_: &Path) -> Vec<Revocation> {
    vec![Revocation { versions: VersionReq::parse("=1.0.0").ok(), ..disable_revocation("test.shadowed") }]
}

#[test]
fn a_revocation_of_an_installed_release_a_session_copy_shadows_leaves_the_session_copy_running() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let id = "test.shadowed";
    let installed = registry.install(&probe_bundle(&root.path().join("installed"), id, "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
    registry.approve(&installed).unwrap();
    drop(registry);
    let plugins = suite_at(&suite, revoke_first_release);
    plugins.load_for_session(&probe_bundle(&root.path().join("session"), id, "2.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
    let session_copy = plugins.get(id).expect("the session copy runs");
    assert_eq!(session_copy.bundle.manifest.version, "2.0.0");
    let task = session_copy.plugin.start("forever", Value::Null, &Recorder::default()).unwrap();

    touch_catalogue(&suite);
    assert_eq!(plugins.poll(), Changed::default());

    assert!(Arc::ptr_eq(&session_copy, &plugins.get(id).expect("the session copy still runs")));
    assert_eq!(running_tasks(&session_copy), vec![(task, TaskStatus::Running)]);
    session_copy.plugin.cancel_all();
}

fn revoke_archive_aa(_: &Path) -> Vec<Revocation> {
    vec![Revocation { id: None, sha256: Some("aa".into()), ..disable_revocation("test.repacked") }]
}

#[test]
fn a_plugin_refused_by_archive_digest_loads_again_when_an_update_has_a_different_archive_digest() {
    use std::io::Write;

    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let id = "test.repacked";
    let archive = root.path().join("looks.craftplugin");
    let pack = |version: &str| {
        let dir = data_bundle(root.path(), id);
        let manifest = dir.join("plugin.json");
        let mut contents: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        contents["version"] = json!(version);
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        zip.start_file("plugin.json", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(contents.to_string().as_bytes()).unwrap();
        zip.start_file("a.cube", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&fs::read(dir.join("a.cube")).unwrap()).unwrap();
        zip.finish().unwrap();
    };

    pack("1.0.0");
    let installed = registry.install_from_store(&archive, craft_ext_store::Origin::store("aa", "vendor")).unwrap();
    registry.approve(&installed).unwrap();
    drop(registry);
    let plugins = suite_at(&suite, revoke_archive_aa);
    assert_eq!(listed(&plugins, id).state, PluginState::Running);

    touch_catalogue(&suite);
    assert!(plugins.poll().items);
    assert!(revoked(&plugins, id));

    pack("1.1.0");
    Registry::for_app(&suite, &store_app()).install_and_rebind(&archive, craft_ext_store::Origin::store("bb", "vendor")).unwrap();
    assert!(plugins.poll().items);
    let updated = listed(&plugins, id);
    assert_eq!((updated.version.as_str(), updated.state, updated.error), ("1.1.0", PluginState::Running, None));
}

#[test]
fn a_native_plugin_is_unavailable_where_native_plugins_cannot_run_and_a_sandboxed_one_still_starts() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let native_entry = json!({"wasm": "probe.wasm", "native": {format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH): "probe.wasm"}});
    for (id, entry, native) in [("test.unavailable-native", native_entry, true), ("test.unavailable-sandboxed", json!({"wasm": "probe.wasm"}), false)]
    {
        let installed = registry.install(&probe_bundle(root.path(), id, "1.0.0", entry)).unwrap();
        registry.approve_choosing(&installed, &installed.folder_digest().unwrap(), native).unwrap();
    }
    drop(registry);
    let app = App { no_native: true, ..App::default() };
    let plugins = Lifecycle::open(app, options(StoreAt::Suite { root: suite, legacy: None }, no_revocations));

    let native = listed(&plugins, "test.unavailable-native");
    assert_eq!(native.state, PluginState::Unavailable);
    assert!(native.error.is_some());
    assert_eq!(listed(&plugins, "test.unavailable-sandboxed").state, PluginState::Running);
}

#[test]
fn a_plugin_needing_a_missing_profile_is_refused_at_install() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let installed = registry.install(&probe_bundle(root.path(), "test.needs-scene", "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
    registry.approve(&installed).unwrap();
    drop(registry);
    let open = |no_scene: bool| {
        Lifecycle::open(App { no_scene, ..App::default() }, options(StoreAt::Suite { root: suite.clone(), legacy: None }, no_revocations))
    };
    let without = open(true);
    let refused = listed(&without, "test.needs-scene");
    assert_ne!(refused.state, PluginState::Running);
    assert_eq!(refused.error.as_deref(), Some("plugin needs the scene, which Test App does not offer; it cannot be installed here"));
    assert!(!without.app().events.lock().unwrap().iter().any(|event| event == "register test.needs-scene"));
    drop(without);
    assert_eq!(listed(&open(false), "test.needs-scene").state, PluginState::Running);
    let caps = craft_plugin_host::lifecycle::caps(&App { no_scene: true, ..App::default() });
    assert!(!caps.contains(&craft_plugin::AppCap::Scene) && caps.contains(&craft_plugin::AppCap::MaskDetail));
}

fn revoke_poll_revoked(_: &Path) -> Vec<Revocation> {
    vec![disable_revocation("test.poll-revoked")]
}

#[test]
fn a_store_poll_applies_revocation_and_consent_changes_together() {
    let root = tempfile::tempdir().unwrap();
    let suite = root.path().join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    for id in ["test.poll-revoked", "test.poll-disabled"] {
        let installed = registry.install(&data_bundle(root.path(), id)).unwrap();
        registry.approve(&installed).unwrap();
    }
    drop(registry);
    let plugins = suite_at(&suite, revoke_poll_revoked);
    assert_eq!(listed(&plugins, "test.poll-revoked").state, PluginState::Running);
    assert_eq!(listed(&plugins, "test.poll-disabled").state, PluginState::Running);

    Registry::for_app(&suite, &store_app()).disable("test.poll-disabled").unwrap();
    touch_catalogue(&suite);
    assert!(plugins.poll().items);

    assert_eq!(plugins.app().count("undata test.poll-revoked"), 1);
    assert_eq!(plugins.app().count("undata test.poll-disabled"), 1);
    assert!(revoked(&plugins, "test.poll-revoked"));
    assert_eq!(listed(&plugins, "test.poll-disabled").state, PluginState::Disabled);
}

#[test]
fn a_second_lifecycle_in_one_process_is_independent() {
    let root = tempfile::tempdir().unwrap();
    let id = "test.twice";
    let open = |name: &str| {
        let plugins = Lifecycle::open(App::default(), options(StoreAt::Private(root.path().join(name)), no_revocations));
        let (shown, _) =
            plugins.install(&probe_bundle(&root.path().join(format!("{name}-source")), id, "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
        plugins.approve(id, shown.digest.as_deref().unwrap(), shown.installation.as_deref().unwrap()).unwrap();
        plugins
    };
    let (first, second) = (open("first"), open("second"));
    let kept = second.get(id).expect("the second app runs its own copy");
    assert!(first.get(id).is_some());

    first.uninstall(id).unwrap();

    assert!(first.get(id).is_none());
    assert!(Arc::ptr_eq(&kept, &second.get(id).expect("the second app still runs it")));
    assert!(!kept.stopped());
    assert_eq!(second.app().count(&format!("unregister {id}")), 0);
}

struct AsksLater {
    tickets: craft_plugin_host::Tickets,
    issued: std::sync::mpsc::Sender<craft_plugin_host::Ticket>,
}

impl craft_plugin_host::CoreHost for AsksLater {
    fn revision(&self) -> u64 {
        0
    }

    fn access(&self, command: &str, params: &Value) -> craft_plugin_host::Access {
        craft_plugin_host::Headless.access(command, params)
    }

    fn command(&mut self, id: &str, params: Value) -> craft_plugin_host::Answer<Value> {
        craft_plugin_host::Headless.command(id, params)
    }

    fn notify(&mut self, _message: &str) {}

    fn pick_file(&mut self, request: &craft_plugin::PickFile) -> craft_plugin_host::Answer<Option<PathBuf>> {
        craft_plugin_host::Headless.pick_file(request)
    }

    fn form(&mut self, _form: &craft_plugin::Form) -> craft_plugin_host::Answer<Option<BTreeMap<String, craft_plugin::Value>>> {
        let ticket = self.tickets.issue();
        let _ = self.issued.send(ticket);
        craft_plugin_host::Answer::Later(ticket)
    }

    fn command_state(&mut self, command: &str, enabled: bool, checked: Option<bool>) -> Result<(), String> {
        craft_plugin_host::Headless.command_state(command, enabled, checked)
    }

    fn panel(&mut self, panel: &str, instance: Option<&str>, open: bool) -> Result<(), String> {
        craft_plugin_host::Headless.panel(panel, instance, open)
    }

    fn project_closed(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn clipboard(&mut self) -> Result<String, String> {
        craft_plugin_host::Headless.clipboard()
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        craft_plugin_host::Headless.set_clipboard(text)
    }

    fn data(&mut self, plugin: &str, place: craft_plugin::Place, key: &str) -> Result<Option<Vec<u8>>, String> {
        craft_plugin_host::Headless.data(plugin, place, key)
    }

    fn set_data(&mut self, plugin: &str, place: craft_plugin::Place, key: &str, value: Option<Vec<u8>>) -> Result<(), String> {
        craft_plugin_host::Headless.set_data(plugin, place, key, value)
    }
}

impl craft_plugin_host::CoreCallHost for AsksLater {
    fn doc(&mut self) -> Option<&mut dyn craft_plugin_host::DocHost> {
        None
    }

    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        None
    }
}

fn running_probe(root: &Path, id: &str) -> Lifecycle<App> {
    let suite = root.join("suite");
    let mut registry = Registry::for_app(&suite, &store_app());
    let installed = registry.install(&probe_bundle(root, id, "1.0.0", json!({"wasm": "probe.wasm"}))).unwrap();
    registry.approve(&installed).unwrap();
    drop(registry);
    Lifecycle::open(App::default(), options(StoreAt::Suite { root: suite, legacy: None }, no_revocations))
}

/// Runs the probe's `ask` command on a lane whose form the app answers later, and hands `meanwhile` the waiting plugin and
/// the lifecycle, which must answer the ticket.
fn ask_later(
    id: &str,
    meanwhile: impl FnOnce(&Lifecycle<App>, &Loaded, craft_plugin_host::Ticket),
) -> (Result<(), craft_plugin_host::PluginError>, String) {
    let root = tempfile::tempdir().unwrap();
    let plugins = running_probe(root.path(), id);
    let loaded = plugins.get(id).unwrap();
    let (issued, ticket) = std::sync::mpsc::channel();
    let mut host = AsksLater { tickets: plugins.tickets().clone(), issued };
    let ask = craft_plugin::Call::Core(craft_plugin::CoreCall::Command { command: "ask".into(), invoke: Default::default() });
    let tickets = plugins.tickets().clone();
    let asked = std::thread::scope(|scope| {
        let lane = scope.spawn(|| loaded.plugin.call_on_lane::<()>(&ask, None, craft_plugin_host::CallHost::Core(&mut host), &tickets));
        meanwhile(&plugins, &loaded, ticket.recv().unwrap());
        lane.join().unwrap()
    });
    let answer = loaded.data_dir.join("form.json");
    let written = fs::read_to_string(&answer).unwrap_or_default();
    (asked, written)
}

#[test]
fn a_form_answered_on_a_later_frame_resumes_the_plugin() {
    let values = json!({"radius": 20.0, "soft": true, "mode": "best", "label": "later"});
    let answered = values.clone();
    let (asked, written) = ask_later("test.form-later", move |plugins, _, ticket| {
        for _ in 0..3 {
            plugins.poll();
        }
        plugins.answer(ticket, Ok(answered));
    });
    assert_eq!(asked, Ok(()));
    let written: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(written, values, "the command went on with the values the app gave later");
}

#[test]
fn a_save_while_a_command_waits_on_a_form_does_not_block() {
    let (asked, written) = ask_later("test.save-while-asking", |plugins, loaded, ticket| {
        let saved = loaded.plugin.hook(&mut craft_plugin_host::Headless, craft_plugin::HookKind::BeforeSave, "/p.ec");
        assert!(matches!(&saved, Ok(craft_plugin::HookReply::Veto { reason }) if reason.starts_with("BeforeSave /p.ec")), "{saved:?}");
        plugins.answer(ticket, Ok(Value::Null));
    });
    assert_eq!(asked, Ok(()));
    assert_eq!(written, "cancelled", "the form closed without values once the save had run");
}

#[test]
fn a_command_waiting_on_a_form_is_cancelled_when_the_plugin_stops_and_refused_off_a_lane() {
    let (asked, _) = ask_later("test.stop-while-asking", |_, loaded, _| loaded.plugin.cancel_all());
    assert!(asked.unwrap_err().to_string().contains("cancelled"));
    let root = tempfile::tempdir().unwrap();
    let plugins = running_probe(root.path(), "test.form-blocking");
    let loaded = plugins.get("test.form-blocking").unwrap();
    let (issued, _ticket) = std::sync::mpsc::channel();
    let mut host = AsksLater { tickets: plugins.tickets().clone(), issued };
    let ask = craft_plugin::Call::Core(craft_plugin::CoreCall::Command { command: "ask".into(), invoke: Default::default() });
    let refused = loaded.plugin.call::<()>(&ask, None, craft_plugin_host::CallHost::Core(&mut host)).unwrap_err();
    assert!(refused.to_string().contains("a form needs a window, and this run has none"), "{refused}");
}
