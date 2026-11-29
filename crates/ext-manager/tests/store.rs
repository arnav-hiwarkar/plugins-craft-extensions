use craft_ext_core::signature::SecretKey;
use craft_ext_manager::{Action, App, AppInfo, Backend, Fix, Held, Model, RevocationKind, Scope, Source, StoreBackend, Tab};
use craft_ext_market::sha256_hex;
use std::io::Write;
use std::path::Path;
use tempfile::TempDir;
use zip::write::SimpleFileOptions;

const ID: &str = "io.github.alice.glow";
const FAR: u64 = 4_000_000_000;

struct World {
    dist: TempDir,
    suite: TempDir,
    key: SecretKey,
}

fn archive(version: &str) -> Vec<u8> {
    archive_with(version, "")
}

fn with(extra: &str) -> String {
    if extra.is_empty() { String::new() } else { format!(",{extra}") }
}

fn archive_with(version: &str, extra: &str) -> Vec<u8> {
    let permissions = if version.starts_with("3.") { r#""document.read","clipboard""# } else { r#""document.read""# };
    let manifest = format!(
        r#"{{"id":"{ID}","name":"Glow","version":"{version}","api":3,"entry":{{"wasm":"p.wasm"}},"permissions":[{permissions}],"reasons":{{"document.read":"Reads the layer"}}{}}}"#,
        with(extra)
    );
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    writer.start_file("plugin.json", options).unwrap();
    writer.write_all(manifest.as_bytes()).unwrap();
    writer.start_file("p.wasm", options).unwrap();
    writer.write_all(version.as_bytes()).unwrap();
    writer.finish().unwrap().into_inner()
}

impl World {
    fn new() -> Self {
        Self { dist: TempDir::new().unwrap(), suite: TempDir::new().unwrap(), key: SecretKey::from_seed([7; 32]) }
    }

    fn publish(&self, serial: u64, versions: &[&str], revocations: &str) {
        self.publish_until(serial, versions, revocations, FAR);
    }

    fn publish_until(&self, serial: u64, versions: &[&str], revocations: &str, expires: u64) {
        let plain: Vec<(&str, &str)> = versions.iter().map(|v| (*v, "")).collect();
        self.publish_releases_until(serial, &plain, revocations, expires);
    }

    /// Publishes releases whose manifest and catalogue entry both carry the extra JSON fields given with each.
    fn publish_releases(&self, serial: u64, releases: &[(&str, &str)]) {
        self.publish_releases_until(serial, releases, "", FAR);
    }

    fn publish_releases_until(&self, serial: u64, releases: &[(&str, &str)], revocations: &str, expires: u64) {
        let dist = self.dist.path();
        std::fs::create_dir_all(dist.join("packages")).unwrap();
        std::fs::create_dir_all(dist.join("assets")).unwrap();
        let versions: Vec<&str> = releases.iter().map(|(v, _)| *v).collect();
        let releases: Vec<String> = releases
            .iter()
            .map(|(v, extra)| {
                let bytes = archive_with(v, extra);
                std::fs::write(dist.join(format!("assets/glow-{v}.craftplugin")), &bytes).unwrap();
                format!(
                    r#"{{"version":"{v}","tag":"v{v}","commit":"0","published":"2026-11-20","assets":[{{"platform":null,"url":"assets/glow-{v}.craftplugin","sha256":"{}","size":{}}}]{}}}"#,
                    sha256_hex(&bytes),
                    bytes.len(),
                    with(extra)
                )
            })
            .collect();
        let package = format!(r#"{{"schema":1,"id":"{ID}","vendor":"alice","releases":[{}]}}"#, releases.join(",")).into_bytes();
        std::fs::write(dist.join(format!("packages/{ID}.json")), &package).unwrap();
        let latest = versions.last().unwrap();
        let index = format!(
            r#"{{"schema":1,"serial":{serial},"issued":1,"expires":{expires},
"vendors":[{{"login":"alice","github_id":42,"name":"Alice","tier":"community"}}],
"packages":[{{"id":"{ID}","name":"Glow","summary":"Soft glow","vendor":"alice","repo":"https://github.com/alice/glow",
 "kinds":["effect"],"apps":["effectcraft","photocraft"],"native":false,"license":"MIT","latest":"{latest}","updated":"2026-11-20",
 "file_sha256":"{}","file_size":{}}}],
"revocations":[{revocations}]}}"#,
            sha256_hex(&package),
            package.len()
        )
        .into_bytes();
        std::fs::write(dist.join("index.json"), &index).unwrap();
        std::fs::write(dist.join("index.json.sig"), self.key.sign(&index)).unwrap();
    }

    fn open(&self) -> StoreBackend {
        self.open_as(vec![ec("1.0.0"), pc("1.0.0")])
    }

    fn open_as(&self, apps: Vec<App>) -> StoreBackend {
        let url = format!("file://{}/index.json", self.dist.path().display());
        StoreBackend::open_with(self.suite.path().to_path_buf(), apps, &url, vec![self.key.public()]).unwrap()
    }
}

fn ec(version: &str) -> App {
    App::new("effectcraft", "EffectCraft", version)
}

fn pc(version: &str) -> App {
    App::new("photocraft", "PhotoCraft", version)
}

fn enabled_apps(store: &mut StoreBackend) -> Vec<String> {
    store.installed().unwrap()[0].enabled.iter().map(|e| e.app.clone()).collect()
}

fn assert_send<T: Send>() {}

#[test]
fn install_from_the_catalogue_then_enable_for_one_app_only() {
    assert_send::<StoreBackend>();
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    assert_eq!(store.catalogue().unwrap().cards[0].id, ID);
    let before = store.generation();
    assert_eq!(store.install(Source::Catalogue(ID.to_string())).unwrap(), ID);
    assert!(store.generation() > before);
    assert_eq!(enabled_apps(&mut store), Vec::<String>::new());
    store.enable(ID, "photocraft", &["document.read".to_string()], false).unwrap();
    assert_eq!(enabled_apps(&mut store), vec!["photocraft"]);
    assert!(store.enable(ID, "effectcraft", &[], false).is_err());
    assert_eq!(store.installed().unwrap()[0].card.permissions[0].reason, "Reads the layer");
}

#[test]
fn a_revoked_plugin_cannot_be_enabled() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    world.publish(2, &["1.0.0"], &format!(r#"{{"id":"{ID}","severity":"block-new","reason":"withdrawn","date":"2026-11-27"}}"#));
    let mut later = world.open();
    let plugin = later.installed().unwrap().remove(0);
    assert_eq!(plugin.card.revocation.unwrap().kind, RevocationKind::Block);
    assert!(later.enable(ID, "effectcraft", &["document.read".to_string()], false).is_err());
    assert_eq!(enabled_apps(&mut later), Vec::<String>::new());
}

#[test]
fn update_then_rollback_returns_to_the_cached_version() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    assert_eq!(store.rollback(ID).unwrap_err(), "No earlier version downloaded");
    store.enable(ID, "effectcraft", &["document.read".to_string()], false).unwrap();
    world.publish(2, &["1.0.0", "2.0.0"], "");
    let mut later = world.open();
    assert_eq!(later.installed().unwrap()[0].update.as_deref(), Some("2.0.0"));
    later.update(ID).unwrap();
    let updated = later.installed().unwrap().remove(0);
    assert_eq!(updated.card.version, "2.0.0");
    assert_eq!(updated.previous_version.as_deref(), Some("1.0.0"));
    assert_eq!(updated.enabled[0].version, "2.0.0");
    assert!(Path::new(world.suite.path()).join("downloads").join(ID).join("1.0.0.craftplugin").is_file());
    later.rollback(ID).unwrap();
    assert_eq!(later.installed().unwrap()[0].card.version, "1.0.0");
}

#[test]
fn a_kept_download_that_no_longer_matches_the_catalogue_is_deleted_not_rolled_back_to() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    world.publish(2, &["1.0.0", "2.0.0"], "");
    let mut later = world.open();
    later.update(ID).unwrap();
    let kept = world.suite.path().join("downloads").join(ID).join("1.0.0.craftplugin");
    let mut swapped = archive("1.0.0");
    swapped.extend_from_slice(b"tampered");
    std::fs::write(&kept, swapped).unwrap();
    assert!(later.rollback(ID).is_err());
    assert!(!kept.exists());
    assert_eq!(later.installed().unwrap()[0].card.version, "2.0.0");
}

#[test]
fn a_keep_never_writes_over_another_keeps_staging_file() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let downloads = world.suite.path().join("downloads").join(ID);
    std::fs::create_dir_all(&downloads).unwrap();
    let theirs = downloads.join("1.0.0.part");
    std::fs::write(&theirs, b"another keep, half written").unwrap();
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    assert_eq!(std::fs::read(&theirs).unwrap(), b"another keep, half written");
    let kept = downloads.join("1.0.0.craftplugin");
    assert_eq!(std::fs::read(&kept).unwrap(), archive("1.0.0"));
    store.uninstall(ID).unwrap();
    assert!(!kept.exists());
    assert_eq!(std::fs::read(&theirs).unwrap(), b"another keep, half written");
}

#[test]
fn a_package_that_fails_to_fetch_says_why_on_its_card() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let package = world.dist.path().join("packages").join(format!("{ID}.json"));
    let published = std::fs::read(&package).unwrap();
    std::fs::remove_file(&package).unwrap();
    let mut store = world.open();
    let why = store.catalogue().unwrap().cards[0].fetch_problem.clone().unwrap();
    assert!(why.starts_with(&format!("could not read the catalogue entry for {ID}: ")), "{why}");
    std::fs::write(&package, &published).unwrap();
    assert_eq!(store.catalogue().unwrap().cards[0].fetch_problem.as_ref(), Some(&why), "a failed fetch is not asked again");
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    assert_eq!(store.catalogue().unwrap().cards[0].fetch_problem, None, "an install the person asks for fetches it again");
    assert_eq!(store.installed().unwrap()[0].card.fetch_problem, None);
}

#[test]
fn a_new_file_sha_retries_the_fetch() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    world.open().catalogue().unwrap();
    std::fs::remove_file(world.dist.path().join("index.json")).unwrap();
    std::fs::remove_file(world.dist.path().join("packages").join(format!("{ID}.json"))).unwrap();
    let mut store = world.open();
    assert!(store.catalogue().unwrap().cards[0].fetch_problem.is_some());
    world.publish(2, &["1.0.0", "2.0.0"], "");
    let card = store.catalogue().unwrap().cards.remove(0);
    assert_eq!((card.fetch_problem, card.version.as_str()), (None, "2.0.0"));
}

#[test]
fn enabling_files_that_changed_after_the_sheet_was_shown_is_refused() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    let shown = store.installed().unwrap()[0].digest.clone().unwrap();
    std::fs::write(world.suite.path().join("plugins").join(ID).join(&shown).join("p.wasm"), b"swapped").unwrap();
    let grants = ["document.read".to_string()];
    assert!(store.enable_seen(ID, "effectcraft", &grants, false, Some(&shown)).is_err());
    let unbound = store.enable_seen(ID, "effectcraft", &grants, false, None).unwrap_err();
    assert_eq!(unbound, "the plugin's files could not be read, so it cannot be turned on; reinstall it");
    assert_eq!(enabled_apps(&mut store), Vec::<String>::new());
    assert_eq!(store.installed().unwrap()[0].digest, None, "a damaged folder offers no digest to approve");
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    assert_eq!(store.installed().unwrap()[0].digest.as_deref(), Some(shown.as_str()), "reinstalling replaces the damaged copy");
    store.enable_seen(ID, "effectcraft", &grants, false, Some(&shown)).unwrap();
    assert_eq!(enabled_apps(&mut store), vec!["effectcraft"]);
}

#[test]
fn an_expired_cached_catalogue_does_not_authorise_an_install() {
    let world = World::new();
    world.publish_until(1, &["1.0.0"], "", 1_000);
    let dist = world.dist.path();
    let mut cached = std::fs::read(dist.join("index.json.sig")).unwrap();
    cached.push(b'\n');
    cached.extend(std::fs::read(dist.join("index.json")).unwrap());
    std::fs::create_dir_all(world.suite.path().join("catalogue")).unwrap();
    std::fs::write(world.suite.path().join("catalogue").join("index.signed"), cached).unwrap();
    std::fs::remove_file(dist.join("index.json")).unwrap();
    let mut store = world.open();
    assert!(store.catalogue().is_ok(), "the expired copy still shows offline");
    let refused = store.install(Source::Catalogue(ID.to_string())).unwrap_err();
    assert!(refused.contains("out of date"), "{refused}");
    assert!(store.installed().unwrap().is_empty());
}

#[test]
fn every_change_rereads_the_cached_revocations_and_a_damaged_cache_refuses_it() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    world.publish(2, &["1.0.0"], &format!(r#"{{"id":"{ID}","severity":"block-new","reason":"withdrawn","date":"2026-11-27"}}"#));
    world.open().catalogue().unwrap();
    let grants = ["document.read".to_string()];
    assert!(store.enable(ID, "effectcraft", &grants, false).is_err(), "a withdrawal another app cached applies at once");
    let folders: Vec<_> = std::fs::read_dir(world.suite.path().join("catalogue")).unwrap().map(|e| e.unwrap().path()).collect();
    let [folder] = folders.as_slice() else { panic!("one catalogue cache folder, found {folders:?}") };
    let cache = folder.join(craft_ext_market::SNAPSHOT);
    std::fs::write(&cache, b"damaged").unwrap();
    let damaged = "the plugin catalogue cache is damaged; refresh it";
    assert_eq!(store.enable(ID, "effectcraft", &grants, false).unwrap_err(), damaged);
    assert_eq!(store.install(Source::File(world.dist.path().join("assets/glow-1.0.0.craftplugin"))).unwrap_err(), damaged);
    std::fs::remove_file(&cache).unwrap();
    assert_eq!(store.enable(ID, "effectcraft", &grants, false).unwrap_err(), damaged, "a deleted cache is not an empty one");
    world.publish(3, &["1.0.0"], "");
    world.open().catalogue().unwrap();
    store.enable(ID, "effectcraft", &grants, false).unwrap();
    assert_eq!(enabled_apps(&mut store), vec!["effectcraft"]);
}

fn running_version(world: &World, app: &App) -> Option<String> {
    let registry = craft_ext_store::Registry::for_app(world.suite.path(), app);
    let bundle = registry.bundle(ID).unwrap()?;
    registry.approved(&bundle).ok().map(|approved| approved.bundle.manifest.version)
}

#[test]
fn a_wider_update_waits_for_each_apps_approval_and_only_the_app_that_consents_moves() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    let read = ["document.read".to_string()];
    store.enable(ID, "effectcraft", &read, false).unwrap();
    store.enable(ID, "photocraft", &read, false).unwrap();
    world.publish(2, &["1.0.0", "3.0.0"], "");
    let mut later = world.open();
    later.update(ID).unwrap();
    let waiting = later.installed().unwrap().remove(0);
    assert_eq!(waiting.card.version, "3.0.0", "the manager shows the update waiting for approval");
    assert_eq!(waiting.enabled.iter().map(|e| e.version.as_str()).collect::<Vec<_>>(), ["1.0.0", "1.0.0"]);
    assert_eq!(running_version(&world, &ec("1.0.0")).as_deref(), Some("1.0.0"));
    assert_eq!(running_version(&world, &pc("1.0.0")).as_deref(), Some("1.0.0"));

    let app = |id: &str| AppInfo { id: id.to_string(), name: id.to_string(), version: "1.0.0".to_string() };
    let mut model = Model::new(Scope::Suite { apps: vec![app("effectcraft"), app("photocraft")] });
    model.apply_sync(&mut later, Action::Refresh);
    let waiting_in: Vec<_> = model.problems().into_iter().filter(|p| p.message == "Update waiting for your approval").filter_map(|p| p.app).collect();
    assert_eq!(waiting_in, ["effectcraft", "photocraft"]);
    model.apply_sync(&mut later, Action::Fix { plugin: ID.to_string(), app: Some("effectcraft".to_string()), fix: Fix::Review });
    assert_eq!(model.consent().and_then(|c| c.digest.clone()), waiting.digest, "the sheet is bound to the waiting version");
    model.apply_sync(&mut later, Action::Allow);
    assert_eq!(running_version(&world, &ec("1.0.0")).as_deref(), Some("3.0.0"));
    assert_eq!(running_version(&world, &pc("1.0.0")).as_deref(), Some("1.0.0"), "an app without consent stays on its version");
    let photocraft = craft_ext_store::Registry::for_app(world.suite.path(), &pc("1.0.0"));
    assert_eq!(photocraft.pending(ID).unwrap().and_then(|b| b.folder_digest()), waiting.digest);
    assert_eq!(photocraft.versions(ID).unwrap().iter().map(|b| b.manifest.version.as_str()).collect::<Vec<_>>(), ["1.0.0", "3.0.0"]);

    later.rollback(ID).unwrap();
    assert_eq!(later.installed().unwrap()[0].card.version, "1.0.0", "the version an app still runs is the rollback target");
    assert_eq!(running_version(&world, &ec("1.0.0")).as_deref(), Some("1.0.0"));
    assert_eq!(photocraft.versions(ID).unwrap().len(), 1, "the newer version nobody uses is collected");

    later.uninstall(ID).unwrap();
    assert!(later.installed().unwrap().is_empty());
    for app in [ec("1.0.0"), pc("1.0.0")] {
        assert_eq!(craft_ext_store::Registry::for_app(world.suite.path(), &app).consent(ID), None, "{}", app.id);
    }
}

const NEEDS_NEWER_EC: &str = "Needs EffectCraft 0.10 or later";

#[test]
fn compat_an_update_for_a_newer_app_keeps_the_installed_release_and_names_the_version_it_needs() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let mut store = world.open_as(vec![ec("0.9.0")]);
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    store.enable(ID, "effectcraft", &["document.read".to_string()], false).unwrap();
    world.publish_releases(2, &[("1.0.0", ""), ("2.0.0", r#""apps":{"effectcraft":">=0.10"}"#)]);
    let mut later = world.open_as(vec![ec("0.9.0")]);
    let plugin = later.installed().unwrap().remove(0);
    assert_eq!(plugin.update, None);
    assert_eq!(plugin.card.held, Some(Held { version: "2.0.0".to_string(), reason: NEEDS_NEWER_EC.to_string() }));
    assert_eq!(later.catalogue().unwrap().cards[0].version, "1.0.0", "Discover offers the newest release this app runs");
    let mut model = Model::new(Scope::App { id: "effectcraft".to_string(), version: "0.9.0".to_string() });
    model.apply_sync(&mut later, Action::Refresh);
    let updates = model.rows(Tab::Updates);
    assert_eq!((updates.len(), &updates[0].card.held), (1, &plugin.card.held), "Updates lists it with its reason");
    model.apply_sync(&mut later, Action::UpdateAll);
    assert_eq!(later.update(ID).unwrap_err(), format!("{ID} 2.0.0: {NEEDS_NEWER_EC}"));
    assert_eq!(running_version(&world, &ec("0.9.0")).as_deref(), Some("1.0.0"));
    assert_eq!(later.installed().unwrap()[0].card.version, "1.0.0");

    let file = world.dist.path().join("assets/glow-2.0.0.craftplugin");
    let refused = craft_ext_store::Registry::for_app(world.suite.path(), &ec("0.9.0")).install(&file).unwrap_err().to_string();
    assert!(refused.ends_with(NEEDS_NEWER_EC), "{refused}");

    world.open_as(vec![ec("0.10.0")]).update(ID).unwrap();
    assert_eq!(running_version(&world, &ec("0.10.0")).as_deref(), Some("2.0.0"), "the app that can run it moves");
}

#[test]
fn compat_in_the_launcher_an_update_moves_and_turns_on_only_the_apps_that_can_run_it() {
    let world = World::new();
    world.publish(1, &["1.0.0"], "");
    let apps = vec![
        AppInfo { id: "effectcraft".to_string(), name: "EffectCraft".to_string(), version: "0.9.0".to_string() },
        AppInfo { id: "photocraft".to_string(), name: "PhotoCraft".to_string(), version: "1.2.0".to_string() },
    ];
    let open = || world.open_as(apps.iter().map(App::from).collect());
    let mut store = open();
    store.install(Source::Catalogue(ID.to_string())).unwrap();
    let read = ["document.read".to_string()];
    store.enable(ID, "effectcraft", &read, false).unwrap();
    store.enable(ID, "photocraft", &read, false).unwrap();
    world.publish_releases(2, &[("1.0.0", ""), ("2.0.0", r#""apps":{"effectcraft":">=0.10","photocraft":">=1"}"#)]);
    let mut later = open();
    later.update(ID).unwrap();
    assert_eq!(running_version(&world, &pc("1.2.0")).as_deref(), Some("2.0.0"));
    assert_eq!(running_version(&world, &ec("0.9.0")).as_deref(), Some("1.0.0"), "an app that cannot run the update keeps its release");
    let effectcraft = craft_ext_store::Registry::for_app(world.suite.path(), &ec("0.9.0"));
    assert!(effectcraft.pending(ID).unwrap().is_none(), "it is not an update waiting for approval");

    later.disable(ID, "effectcraft").unwrap();
    let plugin = later.installed().unwrap().remove(0);
    assert_eq!(plugin.cannot_run.get("effectcraft").map(String::as_str), Some(NEEDS_NEWER_EC));
    assert!(!plugin.cannot_run.contains_key("photocraft"));
    let mut model = Model::new(Scope::Suite { apps });
    model.apply_sync(&mut later, Action::Refresh);
    model.apply_sync(&mut later, Action::Enable { plugin: ID.to_string(), app: Some("effectcraft".to_string()) });
    assert_eq!(model.notice(), Some(NEEDS_NEWER_EC));
    assert!(model.consent().is_none());
    let refused = later.enable(ID, "effectcraft", &read, false).unwrap_err();
    assert!(refused.ends_with(NEEDS_NEWER_EC), "{refused}");
    assert_eq!(enabled_apps(&mut later), ["photocraft"]);
}

#[test]
fn compat_a_release_for_a_newer_plugin_api_is_listed_with_its_reason_and_never_installed() {
    let world = World::new();
    let app = ec("0.9.0");
    world.publish_releases(1, &[("1.0.0", &format!(r#""api":{}"#, app.api + 1))]);
    let mut store = world.open_as(vec![app.clone()]);
    let reason = format!("Built for a newer plugin API ({}; this app has {})", app.api + 1, app.api);
    assert_eq!(store.catalogue().unwrap().cards[0].incompatible.as_deref(), Some(reason.as_str()));
    assert_eq!(store.install(Source::Catalogue(ID.to_string())).unwrap_err(), format!("{ID} 1.0.0: {reason}"));
    assert!(store.installed().unwrap().is_empty());
}
