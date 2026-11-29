use super::*;
use craft_ext_core::version::VersionReq;
use std::path::Path;
use tempfile::TempDir;

const GLOW: &str = "io.github.alice.glow";

fn bundle(version: &str, permissions: &[&str]) -> TempDir {
    let dir = TempDir::new().unwrap();
    let manifest = serde_json::json!({
        "id": GLOW, "name": "Glow", "version": version, "api": 3, "entry": {"wasm": "glow.wasm"}, "permissions": permissions
    });
    std::fs::write(dir.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
    std::fs::write(dir.path().join("glow.wasm"), b"\0asm\x01\0\0\0").unwrap();
    dir
}

fn known(id: &str) -> App {
    App::new(id, id, "1.0.0")
}

fn revocation(severity: Severity) -> Revocation {
    Revocation {
        id: Some(ExtensionId::new(GLOW).unwrap()),
        versions: Some(VersionReq::parse("^1").unwrap()),
        sha256: None,
        vendor: None,
        severity,
        reason: "Uploads documents".into(),
        date: "2026-11-27".into(),
    }
}

fn apps(suite: &Path) -> (Registry, Registry) {
    (Registry::for_app(suite, &known("effectcraft")), Registry::for_app(suite, &known("photocraft")))
}

#[test]
fn a_plugin_installs_once_and_each_app_enables_it_on_its_own() {
    let suite = TempDir::new().unwrap();
    let source = bundle("1.0.0", &["clipboard"]);
    let (mut ec, mut pc) = apps(suite.path());
    let before = ec.generation().unwrap();
    let installed = ec.install(source.path()).unwrap();
    assert_eq!(installed.dir, suite.path().join("plugins").join(GLOW).join(installed.digest().unwrap()));
    assert!(ec.generation().unwrap() > before);

    let seen: Vec<_> = pc.bundles().unwrap().into_iter().flatten().map(|b| b.dir).collect();
    assert_eq!(seen, std::slice::from_ref(&installed.dir), "the other app sees the same install");
    assert_eq!(ec.grants(&installed), Err(Refusal::NotApproved), "an install enables nothing");
    assert_eq!(pc.grants(&installed), Err(Refusal::NotApproved));

    ec.approve(&installed).unwrap();
    assert_eq!(Registry::for_app(suite.path(), &known("effectcraft")).grants(&installed), Ok(BTreeSet::from([Permission::Clipboard])));
    assert_eq!(Registry::for_app(suite.path(), &known("photocraft")).grants(&installed), Err(Refusal::NotApproved));
    assert!(suite.path().join(STORE_FILE).is_file());

    pc.approve(&installed).unwrap();
    assert_eq!(pc.app_ids().unwrap(), ["effectcraft", "photocraft"]);
    ec.disable(GLOW).unwrap();
    assert_eq!(Registry::for_app(suite.path(), &known("effectcraft")).grants(&installed), Err(Refusal::Disabled));
    assert_eq!(Registry::for_app(suite.path(), &known("photocraft")).grants(&installed), Ok(BTreeSet::from([Permission::Clipboard])));
}

#[test]
fn migration_only_imports_consent_when_the_current_store_has_no_choice() {
    let suite = TempDir::new().unwrap();
    let (mut installer, mut other_app) = apps(suite.path());
    let installed = installer.install(bundle("1.0.0", &["clipboard"]).path()).unwrap();
    let shown = installed.folder_digest().unwrap();
    let mut migration = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(migration.consent(GLOW).is_none());

    installer.disable(GLOW).unwrap();
    migration.import_consent_if_absent(&installed, &shown, Some(RunMode::Sandboxed)).unwrap();
    assert_eq!(migration.grants(&installed), Err(Refusal::Disabled));

    other_app.import_consent_if_absent(&installed, &shown, Some(RunMode::Sandboxed)).unwrap();
    assert_eq!(other_app.grants(&installed), Ok(BTreeSet::from([Permission::Clipboard])));
    other_app.import_consent_if_absent(&installed, &shown, None).unwrap();
    assert_eq!(other_app.grants(&installed), Ok(BTreeSet::from([Permission::Clipboard])));
}

#[test]
fn an_update_asking_for_more_waits_for_consent_in_every_app() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&installed).unwrap();
    pc.approve(&installed).unwrap();
    let wider = ec.install(bundle("1.1.0", &["files.read"]).path()).unwrap();
    assert!(matches!(ec.grants(&wider), Err(Refusal::Wider)));
    assert!(matches!(pc.grants(&wider), Err(Refusal::Wider)));
    ec.approve(&wider).unwrap();
    assert_eq!(ec.grants(&wider), Ok(BTreeSet::from([Permission::FilesRead])));
    assert!(matches!(pc.grants(&wider), Err(Refusal::Wider)));
}

#[test]
fn a_version_approved_in_another_app_cannot_be_reused_with_other_files() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&installed).unwrap();
    let other = bundle("1.0.0", &[]);
    std::fs::write(other.path().join("extra.txt"), b"more").unwrap();
    assert!(matches!(pc.install(other.path()), Err(BundleError::VersionReused(..))));
}

#[test]
fn revocations_refuse_install_enable_and_load_by_severity() {
    let suite = TempDir::new().unwrap();
    let (mut ec, _) = apps(suite.path());
    let source = bundle("1.0.0", &[]);

    ec.set_revocations(vec![revocation(Severity::BlockNew)]);
    assert!(matches!(ec.install(source.path()), Err(BundleError::Refused(_, Refusal::Revoked(Severity::BlockNew)))));

    ec.set_revocations(vec![revocation(Severity::Advisory)]);
    let installed = ec.install(source.path()).unwrap();
    assert_eq!(ec.revocation(&installed.manifest).unwrap().unwrap().severity, Severity::Advisory);

    ec.set_revocations(vec![revocation(Severity::BlockNew)]);
    assert!(matches!(ec.approve(&installed), Err(BundleError::Refused(_, Refusal::Revoked(Severity::BlockNew)))));
    ec.set_revocations(Vec::new());
    ec.approve(&installed).unwrap();
    ec.set_revocations(vec![revocation(Severity::BlockNew)]);
    assert_eq!(ec.grants(&installed), Ok(BTreeSet::new()), "a blocked plugin already enabled keeps running");

    ec.set_revocations(vec![revocation(Severity::Disable)]);
    assert_eq!(ec.grants(&installed), Err(Refusal::Revoked(Severity::Disable)));
    assert!(matches!(ec.approve(&installed), Err(BundleError::Refused(_, Refusal::Revoked(Severity::Disable)))));
    assert_eq!(Refusal::Revoked(Severity::Disable).to_string(), "the store withdrew it and turned it off everywhere");

    let mut later = revocation(Severity::Disable);
    later.versions = Some(VersionReq::parse("^2").unwrap());
    ec.set_revocations(vec![later]);
    assert_eq!(ec.grants(&installed), Ok(BTreeSet::new()), "other versions are not affected");
}

#[test]
fn a_store_install_records_its_archive_digest_and_cannot_be_replaced_by_a_file() {
    let suite = TempDir::new().unwrap();
    let (mut ec, _) = apps(suite.path());
    let sha = "ab".repeat(32);
    let installed = ec.install_from_store(bundle("1.0.0", &[]).path(), Origin::store(&sha, "alice")).unwrap();
    ec.approve(&installed).unwrap();
    assert_eq!(ec.origin(GLOW).unwrap(), Some(Origin::store(&sha, "alice")));
    assert!(matches!(ec.install(bundle("1.1.0", &[]).path()), Err(BundleError::WouldReplaceStorePackage(_))));
    let newer = ec.install_from_store(bundle("1.1.0", &[]).path(), Origin::store(&"cd".repeat(32), "alice")).unwrap();

    let by_digest = Revocation { id: None, versions: None, sha256: Some("cd".repeat(32)), ..revocation(Severity::Disable) };
    ec.set_revocations(vec![by_digest]);
    assert_eq!(ec.grants(&installed), Ok(BTreeSet::new()), "the origin is read from the folder of the bytes that run");
    assert!(matches!(ec.approve(&newer), Err(BundleError::Refused(_, Refusal::Revoked(Severity::Disable)))));
    let by_vendor = Revocation { id: None, versions: None, vendor: Some("alice".into()), ..revocation(Severity::Disable) };
    ec.set_revocations(vec![by_vendor]);
    assert_eq!(ec.revocation(&installed.manifest).unwrap().map(|r| r.severity), Some(Severity::Disable));
    assert_eq!(ec.grants(&installed), Err(Refusal::Revoked(Severity::Disable)));

    ec.set_revocations(Vec::new());
    ec.uninstall(GLOW).unwrap();
    assert_eq!(ec.origin(GLOW).unwrap(), None);
    assert!(ec.install(bundle("1.0.0", &[]).path()).is_ok(), "after removal a file may use the id");
}

#[test]
fn protected_paths_cover_consents_generation_and_every_bundle_including_later_ones() {
    let suite = TempDir::new().unwrap();
    let (mut ec, _) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&installed).unwrap();
    let protected = ec.protected_paths(GLOW);
    let later = ec.root().join(".installing-io.github.bob.other");
    let kept = suite.path().join("downloads").join(GLOW).join("0.9.0.craftplugin");
    let cache = suite.path().join("catalogue").join("index.signed");
    for must in [
        suite.path().join("apps"),
        suite.path().join(STORE_FILE),
        suite.path().join(STORE_LOCK),
        installed.dir.clone(),
        ec.data_dir("io.github.bob.other"),
        later,
        kept,
        cache,
    ] {
        assert!(protected.iter().any(|p| must.starts_with(p)), "{must:?} under {protected:?}");
    }

    let legacy = TempDir::new().unwrap();
    let single = Registry::open(legacy.path(), &known("effectcraft"));
    let protected = single.protected_paths(GLOW);
    assert!(protected.contains(&legacy.path().join(STORE_FILE)));
}

#[test]
fn revocations_fail_closed_when_the_id_or_version_cannot_be_read() {
    let suite = TempDir::new().unwrap();
    let (mut ec, _) = apps(suite.path());
    ec.set_revocations(vec![revocation(Severity::BlockNew)]);
    let loose = bundle("build-7", &[]);
    assert!(matches!(ec.install(loose.path()), Err(BundleError::Manifest(craft_plugin::ManifestError::Version(_)))));

    ec.set_revocations(Vec::new());
    let odd = bundle("1.0.0", &[]);
    let manifest = serde_json::json!({"id": "io.github.alice.glow-", "name": "Glow", "version": "1.0.0", "api": 3, "entry": {"wasm": "glow.wasm"}});
    std::fs::write(odd.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
    assert!(Manifest::parse(&manifest.to_string()).is_ok());
    assert!(matches!(ec.install(odd.path()), Err(BundleError::Refused(_, Refusal::Unchecked(_)))));
}

fn leftovers(registry: &Registry) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(registry.root())
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with('.') && ![".install.lock", ".data"].contains(&name.as_str()))
        .collect();
    found.extend(std::fs::read_dir(registry.root().join(".tmp")).into_iter().flatten().filter_map(|e| e.ok()?.file_name().into_string().ok()));
    found
}

fn digests(registry: &Registry) -> Vec<String> {
    registry.versions(GLOW).unwrap().iter().map(|b| b.folder_digest().unwrap()).collect()
}

fn loaded(suite: &Path, app: &str) -> (String, Result<BTreeSet<Permission>, Refusal>) {
    let registry = Registry::for_app(suite, &known(app));
    let bundle = registry.bundle(GLOW).unwrap().unwrap();
    let grants = registry.approved(&bundle).map(|approved| approved.grants);
    (bundle.manifest.version, grants)
}

#[test]
fn installs_from_two_apps_at_once_both_finish_and_leave_no_staging_behind() {
    let suite = TempDir::new().unwrap();
    let source = bundle("1.0.0", &[]);
    std::thread::scope(|scope| {
        let runs: Vec<_> = ["effectcraft", "photocraft"]
            .map(|app| {
                let (suite, source) = (suite.path(), source.path());
                scope.spawn(move || (0..8).map(|_| Registry::for_app(suite, &known(app)).install(source).map(|_| ())).collect::<Result<Vec<_>, _>>())
            })
            .into_iter()
            .collect();
        for run in runs {
            run.join().unwrap().unwrap();
        }
    });
    let registry = Registry::for_app(suite.path(), &known("effectcraft"));
    assert_eq!(registry.bundles().unwrap().len(), 1);
    assert_eq!(registry.versions(GLOW).unwrap().len(), 1, "the same bytes installed twice are one folder");
    assert_eq!(registry.origin(GLOW).unwrap(), Some(Origin::file()));
    assert_eq!(leftovers(&registry), Vec::<String>::new());
}

#[test]
fn a_wider_update_moves_only_the_app_that_consents_and_the_other_keeps_its_version() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&first).unwrap();
    pc.approve(&first).unwrap();
    let wider = ec.install(bundle("1.1.0", &["files.read"]).path()).unwrap();
    assert_eq!(ec.rebind(GLOW).unwrap(), Vec::<String>::new(), "nobody's consent covers a wider update");
    for app in ["effectcraft", "photocraft"] {
        assert_eq!(Registry::for_app(suite.path(), &known(app)).pending(GLOW).unwrap().map(|b| b.dir), Some(wider.dir.clone()), "{app}");
        assert_eq!(loaded(suite.path(), app), ("1.0.0".into(), Ok(BTreeSet::new())), "{app}");
    }

    Registry::for_app(suite.path(), &known("effectcraft")).approve(&wider).unwrap();
    assert_eq!(loaded(suite.path(), "effectcraft"), ("1.1.0".into(), Ok(BTreeSet::from([Permission::FilesRead]))));
    assert_eq!(loaded(suite.path(), "photocraft"), ("1.0.0".into(), Ok(BTreeSet::new())), "the app that did not consent stays");
    assert!(Registry::for_app(suite.path(), &known("effectcraft")).pending(GLOW).unwrap().is_none());
    assert!(Registry::for_app(suite.path(), &known("photocraft")).pending(GLOW).unwrap().is_some());

    let covered = ec.install(bundle("1.2.0", &["files.read"]).path()).unwrap();
    assert_eq!(ec.rebind(GLOW).unwrap(), ["effectcraft"]);
    assert_eq!(loaded(suite.path(), "effectcraft").0, "1.2.0");
    assert_eq!(Registry::for_app(suite.path(), &known("photocraft")).pending(GLOW).unwrap().map(|b| b.dir), Some(covered.dir.clone()));
    assert_eq!(loaded(suite.path(), "photocraft"), ("1.0.0".into(), Ok(BTreeSet::new())));
    assert!(!wider.dir.exists(), "a version no app names, leases or is offered is collected");
    assert_eq!(digests(&ec), [first.folder_digest().unwrap(), covered.folder_digest().unwrap()]);
}

#[test]
fn concurrent_approvals_and_installs_never_load_bytes_that_were_not_approved() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&first).unwrap();
    let sources = [bundle("2.0.0", &["files.read"]), bundle("3.0.0", &["clipboard"])];
    let shown = std::sync::Mutex::new(BTreeSet::from([first.folder_digest().unwrap()]));
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let installs = scope.spawn(|| {
            for round in 0..12 {
                Registry::for_app(suite.path(), &known("photocraft")).install(sources[round % 2].path()).unwrap();
            }
        });
        let approvals = scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let mut registry = Registry::for_app(suite.path(), &known("effectcraft"));
                let Some(current) = registry.current(GLOW).unwrap() else { continue };
                let digest = current.folder_digest().unwrap();
                shown.lock().unwrap().insert(digest.clone());
                let _ = registry.approve_digest(&current, &digest);
            }
        });
        let mut loads = 0;
        while !installs.is_finished() || loads == 0 {
            let registry = Registry::for_app(suite.path(), &known("effectcraft"));
            let Some(bundle) = registry.bundle(GLOW).unwrap() else { continue };
            if let Ok(approved) = registry.approved(&bundle) {
                assert!(shown.lock().unwrap().contains(&approved.digest), "loaded {:.12}, which was never approved", approved.digest);
                assert_eq!(approved.bundle.digest().unwrap(), approved.digest, "a leased folder keeps its bytes");
                assert_eq!(approved.grants, approved.bundle.manifest.permissions);
                loads += 1;
            }
        }
        done.store(true, Ordering::Relaxed);
        installs.join().unwrap();
        approvals.join().unwrap();
    });
    assert_eq!(leftovers(&Registry::for_app(suite.path(), &known("effectcraft"))), Vec::<String>::new());
}

#[test]
fn collection_keeps_every_leased_referenced_and_current_version() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&first).unwrap();
    let running = ec.approved(&first).unwrap().bundle;
    assert!(running.leased());
    let second = ec.install(bundle("2.0.0", &["clipboard"]).path()).unwrap();
    ec.approve(&second).unwrap();
    pc.approve(&second).unwrap();
    assert!(first.dir.is_dir(), "a running app's lease keeps the version it loaded");
    let third = ec.install(bundle("3.0.0", &["files.read"]).path()).unwrap();
    assert_eq!(digests(&ec), [&first, &second, &third].map(|b| b.folder_digest().unwrap()));

    let clone = running.clone();
    drop(running);
    ec.install(bundle("4.0.0", &["files.read"]).path()).unwrap();
    assert!(first.dir.is_dir(), "every clone of a leased bundle holds the lease");
    drop(clone);
    let stale = first.dir.join(".leases").join("1-1-1");
    std::fs::write(&stale, b"").unwrap();
    let fourth = ec.install(bundle("4.0.0", &["files.read"]).path()).unwrap();
    assert!(!first.dir.exists(), "a lease file nobody holds does not keep a folder");
    assert!(!third.dir.exists());
    assert_eq!(digests(&ec), [&second, &fourth].map(|b| b.folder_digest().unwrap()), "the approved and the current version stay");
}

#[test]
fn a_crash_before_the_publishing_rename_leaves_only_temporary_garbage() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&first).unwrap();
    let unpacked = ec.root().join(".tmp").join("99-0-0");
    copy_dir(bundle("2.0.0", &["clipboard"]).path(), &unpacked).unwrap();
    std::fs::write(unpacked.join(OLD_ORIGIN_FILE), b"{\"source\":\"file\"}").unwrap();
    let discarded = ec.root().join(".tmp").join("99-1-0");
    copy_dir(&first.dir, &discarded).unwrap();
    std::fs::remove_file(discarded.join(MANIFEST_FILE)).unwrap();

    let reopened = Registry::for_app(suite.path(), &known("photocraft"));
    assert_eq!(leftovers(&reopened), Vec::<String>::new(), "opening deletes what a crashed install left in .tmp");
    assert_eq!(digests(&reopened), [first.folder_digest().unwrap()]);
    assert_eq!(reopened.current(GLOW).unwrap().map(|b| b.dir), Some(first.dir.clone()));
    assert_eq!(loaded(suite.path(), "effectcraft"), ("1.0.0".into(), Ok(BTreeSet::new())));
}

#[test]
fn uninstall_clears_every_apps_consent_and_collects_once_the_last_lease_ends() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&installed).unwrap();
    pc.approve(&installed).unwrap();
    let running = Registry::for_app(suite.path(), &known("photocraft")).approved(&installed).unwrap().bundle;
    ec.uninstall(GLOW).unwrap();
    for app in ["effectcraft", "photocraft"] {
        let registry = Registry::for_app(suite.path(), &known(app));
        assert_eq!(registry.consent(GLOW), None, "{app}");
        assert!(registry.bundles().unwrap().is_empty(), "{app}");
        assert!(registry.bundle(GLOW).unwrap().is_none(), "{app}");
    }
    assert!(installed.dir.is_dir(), "the running app keeps its files");
    drop(running);
    let mut other = bundle("1.0.0", &[]);
    let manifest = serde_json::json!({"id": "io.github.bob.other", "name": "Other", "version": "1.0.0", "api": 3, "entry": {"wasm": "glow.wasm"}});
    std::fs::write(other.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
    pc.install(other.path()).unwrap();
    assert!(!suite.path().join("plugins").join(GLOW).exists(), "the next install collects the uninstalled folder");
    other = bundle("1.0.0", &[]);
    let fresh = pc.install(other.path()).unwrap();
    assert_eq!(Registry::for_app(suite.path(), &known("effectcraft")).grants(&fresh), Err(Refusal::NotApproved));
}

#[test]
fn approval_is_refused_when_plugin_json_changed_after_it_was_read() {
    let suite = TempDir::new().unwrap();
    let (mut ec, _) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    let manifest = installed.dir.join(MANIFEST_FILE);
    std::fs::write(&manifest, std::fs::read_to_string(&manifest).unwrap().replace("[]", "[\"clipboard\"]")).unwrap();
    assert!(matches!(ec.approve(&installed), Err(BundleError::Refused(_, Refusal::Changed(_)))));
    assert_eq!(ec.consent(GLOW), None);
}

#[test]
fn the_same_bytes_from_a_file_and_from_the_store_keep_both_origins_for_revocations() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let source = bundle("1.0.0", &[]);
    let installed = ec.install(source.path()).unwrap();
    ec.approve(&installed).unwrap();
    let sha = "ab".repeat(32);
    let again = ec.install_from_store(source.path(), Origin::store(&sha, "alice")).unwrap();
    assert_eq!(again.dir, installed.dir);
    assert_eq!(ec.origins(GLOW).unwrap(), [Origin::file(), Origin::store(&sha, "alice")]);
    assert_eq!(ec.origin(GLOW).unwrap(), Some(Origin::store(&sha, "alice")));
    assert_eq!(installed.digest().unwrap(), installed.folder_digest().unwrap(), "origins live outside the digest");

    let by_vendor = Revocation { id: None, versions: None, vendor: Some("alice".into()), ..revocation(Severity::Disable) };
    ec.set_revocations(vec![by_vendor]);
    assert_eq!(ec.grants(&installed), Err(Refusal::Revoked(Severity::Disable)), "a withdrawal by vendor reaches the file copy of the same bytes");
}

#[test]
fn a_stale_sheet_finds_nothing_to_approve_after_an_uninstall_and_no_consent_survives_a_reinstall() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &["clipboard"]).path()).unwrap();
    let shown = installed.folder_digest().unwrap();
    pc.approve(&installed).unwrap();
    let running = Registry::for_app(suite.path(), &known("photocraft")).approved(&installed).unwrap().bundle;
    pc.uninstall(GLOW).unwrap();
    assert!(installed.dir.is_dir(), "the running app keeps its files");
    let stale = Registry::for_app(suite.path(), &known("effectcraft")).approve_digest(&installed, &shown);
    assert!(matches!(stale, Err(BundleError::NotInstalled(_))), "{stale:?}");
    assert_eq!(Registry::for_app(suite.path(), &known("effectcraft")).consent(GLOW), None);

    let again = ec.install(bundle("1.0.0", &["clipboard"]).path()).unwrap();
    assert_eq!(again.dir, installed.dir, "the same bytes come back as the same folder");
    for app in ["effectcraft", "photocraft"] {
        let registry = Registry::for_app(suite.path(), &known(app));
        assert_eq!(registry.consent(GLOW), None, "{app}");
        assert_eq!(registry.grants(&again), Err(Refusal::NotApproved), "{app}");
    }
    drop(running);
}

#[test]
fn a_folder_published_before_a_crash_stopped_its_metadata_write_is_never_offered_and_is_collected() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&first).unwrap();
    let source = bundle("2.0.0", &["clipboard"]);
    let digest = Bundle::open(source.path()).unwrap().digest().unwrap();
    let orphan = ec.root().join(GLOW).join(&digest);
    copy_dir(source.path(), &orphan).unwrap();

    let reopened = Registry::for_app(suite.path(), &known("photocraft"));
    assert_eq!(reopened.current(GLOW).unwrap().map(|b| b.dir), Some(first.dir.clone()), "no metadata names the orphan");
    assert_eq!(digests(&reopened), [first.folder_digest().unwrap()]);
    assert!(matches!(reopened.version(GLOW, &digest), Err(BundleError::NotInstalled(_))));
    let mut later = Registry::for_app(suite.path(), &known("photocraft"));
    later.disable(GLOW).unwrap();
    assert!(!orphan.exists(), "the next change collects the orphan");
    assert_eq!(loaded(suite.path(), "effectcraft"), ("1.0.0".into(), Ok(BTreeSet::new())));
}

#[test]
fn collection_deletes_nothing_while_a_lease_or_the_store_cannot_be_read() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    let leases = first.dir.join(LEASES_DIR);
    std::fs::remove_dir_all(&leases).unwrap();
    std::fs::write(&leases, b"not a folder").unwrap();
    let second = ec.install(bundle("2.0.0", &[]).path()).unwrap();
    assert!(first.dir.is_dir(), "an unreadable lease stops collection");
    assert_eq!(digests(&ec), [first.folder_digest().unwrap(), second.folder_digest().unwrap()], "and keeps its record");

    std::fs::remove_file(&leases).unwrap();
    let store = suite.path().join(STORE_FILE);
    let good = std::fs::read(&store).unwrap();
    std::fs::write(&store, b"{").unwrap();
    assert!(matches!(ec.install(bundle("3.0.0", &[]).path()), Err(BundleError::Io(..))), "nothing is written over a damaged store");
    assert_eq!(std::fs::read(&store).unwrap(), b"{");
    assert!(first.dir.is_dir() && second.dir.is_dir());

    std::fs::write(&store, good).unwrap();
    ec.install(bundle("3.0.0", &[]).path()).unwrap();
    assert!(!first.dir.exists() && !second.dir.exists(), "once both are readable, unnamed folders are collected");
}

#[test]
fn a_load_reads_consent_fresh_from_the_store() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&installed).unwrap();
    let stale = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(stale.consent(GLOW).is_some());
    pc.uninstall(GLOW).unwrap();
    assert_eq!(stale.grants(&installed), Err(Refusal::NotApproved), "a consent another process cleared never loads");
    assert!(!installed.dir.exists());
}

fn old_consent(digest: &str, quarantined: Option<&str>) -> serde_json::Value {
    serde_json::json!({"enabled": true, "granted": ["clipboard"], "unsandboxed": null,
        "approved": {"version": "1.0.0", "digest": digest}, "quarantined": quarantined})
}

#[test]
fn the_mutable_one_folder_layout_converts_once_into_the_store() {
    let suite = TempDir::new().unwrap();
    let plugins = suite.path().join("plugins");
    let source = bundle("1.0.0", &["clipboard"]);
    let digest = Bundle::open(source.path()).unwrap().digest().unwrap();
    copy_dir(source.path(), &plugins.join(GLOW)).unwrap();
    let sha = "ab".repeat(32);
    std::fs::write(plugins.join(GLOW).join(OLD_ORIGIN_FILE), serde_json::to_vec(&Origin::store(&sha, "alice")).unwrap()).unwrap();
    let other = "io.github.bob.other";
    let crashed = plugins.join(format!("{OLD_CONVERTING_DIR}7-0-0"));
    copy_dir(bundle("2.0.0", &[]).path(), &crashed).unwrap();
    std::fs::write(crashed.join(MANIFEST_FILE), std::fs::read_to_string(crashed.join(MANIFEST_FILE)).unwrap().replace(GLOW, other)).unwrap();
    std::fs::create_dir_all(plugins.join(OLD_ORIGINS_DIR)).unwrap();
    std::fs::create_dir_all(plugins.join(format!("{OLD_INSTALLING_DIR}{GLOW}-1-0"))).unwrap();
    std::fs::write(plugins.join(OLD_INSTALL_LOCK), b"").unwrap();
    for (app, quarantined) in [("effectcraft", None), ("photocraft", Some("it crashed"))] {
        let dir = suite.path().join(APPS_DIR).join(app);
        std::fs::create_dir_all(dir.join(OLD_SNAPSHOTS_DIR)).unwrap();
        std::fs::write(dir.join(OLD_STATE_FILE), serde_json::json!({GLOW: old_consent(&digest, quarantined)}).to_string()).unwrap();
    }
    std::fs::write(suite.path().join(GENERATION_FILE), b"5").unwrap();

    let ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let converted = ec.bundle(GLOW).unwrap().unwrap();
    assert_eq!(converted.dir, plugins.join(GLOW).join(&digest));
    assert_eq!(ec.grants(&converted), Ok(BTreeSet::from([Permission::Clipboard])), "the consent still names the same bytes");
    assert_eq!(Registry::for_app(suite.path(), &known("photocraft")).grants(&converted), Err(Refusal::Quarantined("it crashed".into())));
    assert_eq!(ec.origins(GLOW).unwrap(), [Origin::store(&sha, "alice")]);
    assert_eq!(ec.current(other).unwrap().map(|b| b.manifest.version), Some("2.0.0".into()), "a conversion cut short finishes");
    assert!(ec.generation().unwrap() > 5);
    assert_eq!(leftovers(&ec), Vec::<String>::new());
    for app in ["effectcraft", "photocraft"] {
        assert!(!suite.path().join(APPS_DIR).join(app).join(OLD_STATE_FILE).exists(), "{app}");
        assert!(!suite.path().join(APPS_DIR).join(app).join(OLD_SNAPSHOTS_DIR).exists(), "{app}");
    }
    assert!(!suite.path().join(GENERATION_FILE).exists());
}

#[test]
fn the_per_app_state_and_marker_file_layout_converts_once_into_the_store() {
    let suite = TempDir::new().unwrap();
    let plugins = suite.path().join("plugins");
    let (older, newer) = (bundle("1.0.0", &["clipboard"]), bundle("2.0.0", &["clipboard"]));
    let digest = |dir: &TempDir| Bundle::open(dir.path()).unwrap().digest().unwrap();
    let (first, second) = (digest(&older), digest(&newer));
    copy_dir(older.path(), &plugins.join(GLOW).join(&first)).unwrap();
    copy_dir(newer.path(), &plugins.join(GLOW).join(&second)).unwrap();
    let sha = "cd".repeat(32);
    let origins = serde_json::to_vec(&[Origin::file(), Origin::store(&sha, "alice")]).unwrap();
    std::fs::write(plugins.join(GLOW).join(&first).join(OLD_ORIGIN_FILE), origins).unwrap();
    std::fs::write(plugins.join(GLOW).join(OLD_CURRENT_FILE), &first).unwrap();
    std::fs::write(plugins.join(GLOW).join(OLD_INTENT_FILE), br#"{"op":"uninstall"}"#).unwrap();
    let dir = suite.path().join(APPS_DIR).join("effectcraft");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(OLD_STATE_FILE), serde_json::json!({GLOW: old_consent(&second, None)}).to_string()).unwrap();

    let gone = "io.github.bob.gone";
    let leftover = bundle("1.0.0", &[]);
    copy_dir(leftover.path(), &plugins.join(gone).join(digest(&leftover))).unwrap();

    let ec = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(ec.current(gone).unwrap().is_none(), "an uninstalled folder without .current is not brought back");
    assert_eq!(ec.current(GLOW).unwrap().and_then(|b| b.folder_digest()), Some(first.clone()), "the old .current is kept");
    assert_eq!(digests(&ec), [first, second.clone()]);
    assert_eq!(ec.bundle(GLOW).unwrap().and_then(|b| b.folder_digest()), Some(second), "the app keeps the version it approved");
    assert_eq!(ec.origins(GLOW).unwrap(), [Origin::file(), Origin::store(&sha, "alice")]);
    assert!(!plugins.join(GLOW).join(OLD_CURRENT_FILE).exists());
    assert!(!plugins.join(GLOW).join(OLD_INTENT_FILE).exists(), "an old intent is dropped, not replayed");
    assert!(!dir.join(OLD_STATE_FILE).exists());
    assert_eq!(Registry::for_app(suite.path(), &known("photocraft")).bundles().unwrap().len(), 1);
}

#[test]
fn a_first_install_that_stopped_after_publishing_leaves_an_orphan_and_never_triggers_a_conversion() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(matches!(ec.disable(GLOW), Err(BundleError::NotInstalled(_))));
    assert!(suite.path().join(STORE_FILE).is_file(), "the first change writes the store before anything is published");
    let source = bundle("1.0.0", &[]);
    let orphan = ec.root().join(GLOW).join(Bundle::open(source.path()).unwrap().digest().unwrap());
    copy_dir(source.path(), &orphan).unwrap();

    let reopened = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(reopened.bundles().unwrap().is_empty(), "a published folder the store never recorded is not adopted");
    let fresh = TempDir::new().unwrap();
    copy_dir(source.path(), &fresh.path().join("plugins").join(GLOW).join(orphan.file_name().unwrap())).unwrap();
    assert!(
        Registry::for_app(fresh.path(), &known("effectcraft")).bundles().unwrap().is_empty(),
        "bare digest folders are no evidence of an old layout"
    );
    assert!(!fresh.path().join(STORE_FILE).exists());

    let mut other = bundle("1.0.0", &[]);
    let manifest = serde_json::json!({"id": "io.github.bob.other", "name": "Other", "version": "1.0.0", "api": 3, "entry": {"wasm": "glow.wasm"}});
    std::fs::write(other.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
    ec.install(other.path()).unwrap();
    assert!(!orphan.exists(), "the next change collects it");
    other = bundle("1.0.0", &[]);
    let installed = ec.install(other.path()).unwrap();
    assert_eq!(ec.origins(GLOW).unwrap(), [Origin::file()]);
    assert!(installed.installation().is_some());
}

#[test]
fn a_conversion_that_fails_writes_no_store_and_keeps_the_old_files() {
    let suite = TempDir::new().unwrap();
    let plugins = suite.path().join("plugins");
    let source = bundle("1.0.0", &["clipboard"]);
    let digest = Bundle::open(source.path()).unwrap().digest().unwrap();
    copy_dir(source.path(), &plugins.join(GLOW)).unwrap();
    let state = suite.path().join(APPS_DIR).join("effectcraft").join(OLD_STATE_FILE);
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, b"{ damaged").unwrap();

    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(!suite.path().join(STORE_FILE).exists(), "a failed conversion commits nothing");
    assert!(state.is_file(), "and deletes no old file");
    assert!(plugins.join(GLOW).join(MANIFEST_FILE).is_file(), "the legacy bundle is copied, never moved");
    assert!(plugins.join(GLOW).join(&digest).join(MANIFEST_FILE).is_file(), "the copy stopped short of the commit");
    assert!(ec.install(bundle("2.0.0", &[]).path()).is_err(), "nothing is written until the conversion succeeds");
    assert!(!suite.path().join(STORE_FILE).exists());

    std::fs::write(&state, serde_json::json!({GLOW: old_consent(&digest, None)}).to_string()).unwrap();
    let ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let converted = ec.bundle(GLOW).unwrap().unwrap();
    assert_eq!(converted.dir, plugins.join(GLOW).join(&digest));
    assert_eq!(ec.grants(&converted), Ok(BTreeSet::from([Permission::Clipboard])), "the rerun reuses the copy");
    assert!(!state.exists());
    assert!(!plugins.join(GLOW).join(MANIFEST_FILE).exists(), "legacy files go once the store is written");
}

#[test]
fn a_sheet_from_before_an_uninstall_cannot_approve_the_same_bytes_installed_again() {
    let suite = TempDir::new().unwrap();
    let (mut ec, mut pc) = apps(suite.path());
    let shown = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    pc.uninstall(GLOW).unwrap();
    let again = pc.install(bundle("1.0.0", &[]).path()).unwrap();
    assert_eq!(again.dir, shown.dir);
    assert_ne!(again.installation(), shown.installation(), "every install after an uninstall is a new installation");
    let digest = shown.folder_digest().unwrap();
    let refused = ec.approve_digest(&shown, &digest);
    assert!(matches!(refused, Err(BundleError::Refused(_, Refusal::Changed(_)))), "{refused:?}");
    assert_eq!(Registry::for_app(suite.path(), &known("effectcraft")).consent(GLOW), None);
    ec.approve_digest(&again, &digest).unwrap();
    assert_eq!(ec.grants(&again), Ok(BTreeSet::new()));
}

#[test]
fn a_store_without_its_schema_or_missing_after_creation_blocks_every_write_and_collection() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let first = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&first).unwrap();
    let second = ec.install(bundle("2.0.0", &[]).path()).unwrap();
    let store = suite.path().join(STORE_FILE);
    let good = std::fs::read(&store).unwrap();

    std::fs::write(&store, b"{}").unwrap();
    assert!(matches!(ec.install(bundle("3.0.0", &[]).path()), Err(BundleError::Io(..))), "an empty object is not a store");
    assert_eq!(std::fs::read(&store).unwrap(), b"{}");
    std::fs::remove_file(&store).unwrap();
    assert!(matches!(ec.install(bundle("3.0.0", &[]).path()), Err(BundleError::Io(..))), "a store that existed is never recreated empty");
    assert!(!store.exists());
    assert!(first.dir.is_dir() && second.dir.is_dir());

    std::fs::write(&store, good).unwrap();
    let leases = first.dir.join(LEASES_DIR);
    std::fs::remove_dir_all(&leases).unwrap();
    std::fs::write(&leases, b"not a folder").unwrap();
    Registry::for_app(suite.path(), &known("effectcraft")).disable(GLOW).unwrap();
    ec.install(bundle("3.0.0", &[]).path()).unwrap();
    assert!(second.dir.is_dir(), "an unreadable lease on a named folder still stops all collection");
    std::fs::remove_file(&leases).unwrap();
    ec.install(bundle("3.0.0", &[]).path()).unwrap();
    assert!(!second.dir.exists());
    assert!(first.dir.is_dir(), "the approved folder stays");
}

#[cfg(unix)]
#[test]
fn a_folder_the_conversion_cannot_list_stops_it_before_anything_is_committed() {
    use std::os::unix::fs::PermissionsExt;
    let suite = TempDir::new().unwrap();
    let plugins = suite.path().join("plugins");
    let source = bundle("1.0.0", &["clipboard"]);
    let digest = Bundle::open(source.path()).unwrap().digest().unwrap();
    copy_dir(source.path(), &plugins.join(GLOW)).unwrap();
    let apps = suite.path().join(APPS_DIR);
    std::fs::create_dir_all(apps.join("effectcraft")).unwrap();
    std::fs::write(apps.join("effectcraft").join(OLD_STATE_FILE), serde_json::json!({GLOW: old_consent(&digest, None)}).to_string()).unwrap();
    std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o000)).unwrap();
    let blocked = Registry::for_app(suite.path(), &known("effectcraft")).install(bundle("2.0.0", &[]).path());
    std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(blocked.is_err(), "an unlistable apps folder stops the conversion");
    assert!(!suite.path().join(STORE_FILE).exists());
    assert!(plugins.join(GLOW).join(MANIFEST_FILE).is_file());

    let ec = Registry::for_app(suite.path(), &known("effectcraft"));
    assert_eq!(ec.grants(&ec.bundle(GLOW).unwrap().unwrap()), Ok(BTreeSet::from([Permission::Clipboard])), "the consent was not lost");
}

#[test]
fn two_recoveries_at_once_quarantine_a_crashed_run_once() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &known("effectcraft"));
    let installed = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    ec.approve(&installed).unwrap();
    let mut crashed = Registry::for_app(suite.path(), &known("effectcraft"));
    crashed.mark_running(&BTreeMap::from([(GLOW.to_string(), installed.folder_digest().unwrap())])).unwrap();
    drop(crashed);
    let found: Vec<String> = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..2).map(|_| scope.spawn(|| Registry::for_app(suite.path(), &known("effectcraft")).recover().unwrap())).collect();
        runs.into_iter().flat_map(|run| run.join().unwrap()).collect()
    });
    assert_eq!(found, [GLOW], "the marker is counted once");
    assert_eq!(Registry::for_app(suite.path(), &known("effectcraft")).read_store().unwrap().quarantined.len(), 1);

    let mut stopped = Registry::for_app(suite.path(), &known("effectcraft"));
    stopped.mark_running(&BTreeMap::from([(GLOW.to_string(), installed.folder_digest().unwrap())])).unwrap();
    let marker = stopped.run.as_ref().map(|(path, _)| path.clone()).unwrap();
    drop(stopped);
    let key = format!("effectcraft/{}", marker.file_name().unwrap().to_string_lossy());
    let mut store = ec.read_store().unwrap();
    store.consumed.insert(key);
    store.quarantined.clear();
    ec.write_store(&store).unwrap();
    assert_eq!(
        Registry::for_app(suite.path(), &known("effectcraft")).recover().unwrap(),
        Vec::<String>::new(),
        "a marker the store already consumed is not replayed"
    );
    assert!(!marker.exists());
}

fn made_for(version: &str, range: &str) -> TempDir {
    let dir = bundle(version, &[]);
    let manifest = serde_json::json!({
        "id": GLOW, "name": "Glow", "version": version, "api": 3, "entry": {"wasm": "glow.wasm"}, "apps": {"effectcraft": range}
    });
    std::fs::write(dir.path().join(MANIFEST_FILE), manifest.to_string()).unwrap();
    dir
}

fn effectcraft(version: &str) -> App {
    App::new("effectcraft", "EffectCraft", version)
}

#[test]
fn loading_refuses_an_approved_release_the_running_app_version_cannot_run() {
    let suite = TempDir::new().unwrap();
    let mut newer = Registry::for_app(suite.path(), &effectcraft("0.10.0"));
    let installed = newer.install(made_for("1.0.0", ">=0.10").path()).unwrap();
    newer.approve(&installed).unwrap();
    assert!(newer.approved(&installed).is_ok());

    let downgraded = Registry::for_app(suite.path(), &effectcraft("0.9.0"));
    let refused = downgraded.approved(&installed).map(|_| ()).unwrap_err();
    assert_eq!(refused, Refusal::Incompatible(Incompatible::Older { app: "EffectCraft".into(), needs: "0.10".into() }));
}

#[test]
fn a_caller_that_does_not_say_its_version_cannot_approve_a_release_made_for_app_versions() {
    let suite = TempDir::new().unwrap();
    let installed = Registry::for_app(suite.path(), &effectcraft("0.10.0")).install(made_for("1.0.0", ">=0.10").path()).unwrap();
    let mut unversioned = Registry::in_suite(suite.path(), App::unversioned("effectcraft"));
    let refused = unversioned.approve(&installed).unwrap_err();
    let why = Incompatible::Unversioned { app: "effectcraft".into() };
    assert!(matches!(&refused, BundleError::Refused(_, Refusal::Incompatible(found)) if *found == why), "{refused}");
    assert_eq!(unversioned.consent(GLOW), None);
    assert!(Registry::in_suite(suite.path(), App::unversioned("effectcraft")).install(made_for("1.0.1", ">=0.10").path()).is_err());
}

#[test]
fn rollback_never_makes_current_a_release_no_app_in_scope_runs() {
    let suite = TempDir::new().unwrap();
    let mut older = Registry::for_app(suite.path(), &effectcraft("0.9.0"));
    let old = older.install(made_for("1.0.0", "<0.10").path()).unwrap();
    older.approve(&old).unwrap();
    let mut newer = Registry::for_app(suite.path(), &effectcraft("0.10.0"));
    let current = newer.install(made_for("2.0.0", ">=0.10").path()).unwrap();
    let refused = newer.roll_back(GLOW, &old.digest().unwrap()).unwrap_err();
    assert!(matches!(&refused, BundleError::Refused(_, Refusal::Incompatible(_))), "{refused}");
    assert_eq!(newer.current(GLOW).unwrap().map(|b| b.dir), Some(current.dir));
}

#[test]
fn a_stale_update_neither_replaces_a_newer_install_nor_reinstalls_after_removal() {
    let suite = TempDir::new().unwrap();
    let mut ec = Registry::for_app(suite.path(), &effectcraft("0.10.0"));
    let shown = ec.install(bundle("1.0.0", &[]).path()).unwrap();
    let installation = shown.installation().unwrap().to_string();
    let newest = ec.install(bundle("3.0.0", &[]).path()).unwrap();
    let origin = Origin::store(&"a".repeat(64), "alice");

    let stale = ec.update_from_store(bundle("2.0.0", &[]).path(), origin.clone(), &installation).unwrap_err();
    assert!(matches!(&stale, BundleError::Refused(_, Refusal::Changed(_))), "{stale}");
    assert_eq!(ec.current(GLOW).unwrap().map(|b| b.dir), Some(newest.dir));
    assert!(ec.update_from_store(bundle("4.0.0", &[]).path(), origin.clone(), &installation).is_ok());

    ec.uninstall(GLOW).unwrap();
    let removed = ec.update_from_store(bundle("5.0.0", &[]).path(), origin, &installation).unwrap_err();
    assert!(matches!(&removed, BundleError::NotInstalled(_)), "{removed}");
    assert!(ec.current(GLOW).unwrap().is_none());
}

#[test]
fn try_bundles_fails_on_a_malformed_store() {
    let legacy = TempDir::new().unwrap();
    let mut single = Registry::open(legacy.path(), &known("effectcraft"));
    single.install(bundle("1.0.0", &[]).path()).unwrap();
    assert_eq!(single.bundles().unwrap().len(), 1);

    std::fs::write(legacy.path().join(STORE_FILE), b"{ not json").unwrap();
    assert!(Registry::open(legacy.path(), &known("effectcraft")).bundles().is_err());
    std::fs::remove_file(legacy.path().join(STORE_FILE)).unwrap();
    assert!(Registry::open(legacy.path(), &known("effectcraft")).bundles().is_err(), "a store that existed and is gone is not empty");
}

#[test]
fn import_keeps_archive_digest_so_a_digest_revocation_applies() {
    let legacy = TempDir::new().unwrap();
    let suite = TempDir::new().unwrap();
    let sha = "ab".repeat(32);
    let mut old = Registry::open(legacy.path(), &known("effectcraft"));
    let installed = old.install_from_store(bundle("1.0.0", &[]).path(), Origin::store(&sha, "alice")).unwrap();
    old.approve(&installed).unwrap();
    let (mut ec, _) = apps(suite.path());

    let imported = ec.import_release(&old, GLOW).unwrap();
    assert_eq!(imported.folder_digest(), installed.folder_digest());
    ec.approve(&imported).unwrap();
    assert_eq!(ec.grants(&imported), Ok(BTreeSet::new()));
    let by_digest = Revocation { id: None, versions: None, sha256: Some(sha.clone()), ..revocation(Severity::Disable) };
    ec.set_revocations(vec![by_digest.clone()]);
    assert_eq!(ec.grants(&imported), Err(Refusal::Revoked(Severity::Disable)));

    let elsewhere = TempDir::new().unwrap();
    let mut blocked = Registry::for_app(elsewhere.path(), &known("effectcraft"));
    blocked.set_revocations(vec![Revocation { severity: Severity::BlockNew, ..by_digest }]);
    assert!(matches!(blocked.import_release(&old, GLOW), Err(BundleError::Refused(_, Refusal::Revoked(Severity::BlockNew)))));
}

#[test]
fn import_keeps_catalogue_origin_for_updates() {
    let legacy = TempDir::new().unwrap();
    let suite = TempDir::new().unwrap();
    let sha = "ab".repeat(32);
    let mut old = Registry::open(legacy.path(), &known("effectcraft"));
    old.install_from_store(bundle("1.0.0", &[]).path(), Origin::store(&sha, "alice")).unwrap();
    let (mut ec, _) = apps(suite.path());

    ec.import_release(&old, GLOW).unwrap();
    assert_eq!(ec.origin(GLOW).unwrap(), Some(Origin::store(&sha, "alice")));
    assert!(matches!(ec.install(bundle("1.1.0", &[]).path()), Err(BundleError::WouldReplaceStorePackage(_))));
    ec.import_release(&old, GLOW).unwrap();
    assert_eq!(ec.origins(GLOW).unwrap(), [Origin::store(&sha, "alice")], "importing again adds nothing");

    let other = TempDir::new().unwrap();
    let mut changed = Registry::for_app(other.path(), &known("effectcraft"));
    changed.install(bundle("2.0.0", &[]).path()).unwrap();
    assert!(matches!(changed.import_release(&old, GLOW), Err(BundleError::Rejected(_))));
}

#[test]
fn a_corrupt_store_file_is_an_error_not_an_empty_store() {
    let suite = TempDir::new().unwrap();
    let source = bundle("1.0.0", &[]);
    let (mut ec, _) = apps(suite.path());
    let installed = ec.install(source.path()).unwrap();
    ec.approve(&installed).unwrap();
    let store = suite.path().join(STORE_FILE);
    std::fs::write(&store, "{").unwrap();

    let mut reopened = Registry::for_app(suite.path(), &known("effectcraft"));
    assert!(reopened.bundles().is_err() && reopened.app_ids().is_err() && reopened.generation().is_err());
    assert!(reopened.current(GLOW).is_err() && reopened.bundle(GLOW).is_err() && reopened.pending(GLOW).is_err());
    assert!(reopened.versions(GLOW).is_err() && reopened.origins(GLOW).is_err() && reopened.revocation_of(&installed).is_err());
    assert!(reopened.install(source.path()).is_err() && reopened.uninstall(GLOW).is_err());
    assert_eq!(std::fs::read_to_string(&store).unwrap(), "{", "nothing rewrites it");
    assert!(installed.dir.is_dir(), "nothing is retired");
}
