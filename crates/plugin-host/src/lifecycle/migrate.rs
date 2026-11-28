use std::error::Error;
use std::fs::{self, File};
use std::path::Path;

use craft_ext_core::catalogue::Revocation;
use craft_ext_store::APPS_DIR;

use super::AppId;
use crate::{Bundle, BundleError, Refusal, Registry};

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn copy_data(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    match fs::symlink_metadata(from) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(Error::new(ErrorKind::NotADirectory, from.display().to_string())),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    match fs::symlink_metadata(to) {
        Ok(metadata) if metadata.is_dir() => return Ok(()),
        Ok(_) => return Err(Error::new(ErrorKind::NotADirectory, to.display().to_string())),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let name = to.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let staging = to.with_file_name(format!(".{name}.migrating"));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    copy_tree(from, &staging)?;
    fs::rename(&staging, to)
}

fn migrate_bundle(source: &Registry, target: &mut Registry, existing: &Registry, bundle: &Bundle) -> Result<(), BundleError> {
    let id = &bundle.manifest.id;
    let digest = bundle.folder_digest().ok_or_else(|| BundleError::NotInstalled(id.clone()))?;
    let migrated = match existing.current(id) {
        Some(current) => current,
        None => match target.install_checked(&bundle.dir, |staged| {
            if existing.current(id).is_some() {
                return Err(format!("the shared store already has a plug-in `{id}`"));
            }
            if staged.digest().map_err(|error| error.to_string())? != digest {
                return Err(format!("the old plug-in `{id}` changed during migration"));
            }
            Ok(())
        }) {
            Ok(installed) => installed,
            Err(BundleError::Rejected(_)) if existing.current(id).is_some() => return Ok(()),
            Err(BundleError::Refused(_, Refusal::Revoked(_)) | BundleError::WouldReplaceStorePackage(_)) => return Ok(()),
            Err(error) => return Err(error),
        },
    };
    if migrated.folder_digest().as_deref() != Some(&digest) {
        log::warn!("the shared store already has a different plug-in `{id}`");
        return Ok(());
    }

    let data = target.data_dir(id);
    copy_data(&source.data_dir(id), &data).map_err(|error| BundleError::Io(data, error))?;
    let Some(consent) = source.consent(id) else { return Ok(()) };
    if !consent.enabled || consent.quarantined.is_some() {
        return target.import_consent_if_absent(&migrated, &digest, None);
    }
    if let Ok(approved) = source.approved(bundle) {
        target.import_consent_if_absent(&migrated, &approved.digest, Some(approved.bundle.mode))?;
    }
    Ok(())
}

pub(super) fn recover(registry: &mut Registry, app: &AppId) -> Result<(), BundleError> {
    for id in registry.recover()? {
        log::warn!("plug-in `{id}` was turned off: {} closed unexpectedly while it ran", app.name);
    }
    Ok(())
}

pub(super) fn migrate(app: &AppId, legacy: &Path, suite: &Path, revocations: fn(&Path) -> Vec<Revocation>) -> Result<(), Box<dyn Error>> {
    let backup = legacy.with_extension("migrated");
    if !legacy.is_dir() || backup.exists() {
        return Ok(());
    }
    let state_dir = suite.join(APPS_DIR).join(app.id);
    fs::create_dir_all(&state_dir)?;
    let migration_lock = File::options().read(true).write(true).create(true).truncate(false).open(state_dir.join("migration.lock"))?;
    migration_lock.lock()?;
    if !legacy.is_dir() || backup.exists() {
        return Ok(());
    }

    let mut target = Registry::for_app(suite, app.id);
    if target.root().canonicalize().ok().as_deref() == Some(&legacy.canonicalize()?) {
        return Err("the old plug-in folder is also the shared bundle folder".into());
    }
    target.set_revocations(revocations(suite));
    recover(&mut target, app)?;
    let mut source = Registry::open(legacy);
    recover(&mut source, app)?;
    let existing = Registry::for_app(suite, app.id);
    let mut retry = false;
    for bundle in source.bundles() {
        let result = bundle.and_then(|bundle| migrate_bundle(&source, &mut target, &existing, &bundle));
        if let Err(error) = result {
            retry = true;
            log::warn!("a plug-in in the old store was not moved into the shared store: {error}");
        }
    }
    if !legacy.join(craft_ext_store::STORE_FILE).is_file()
        && fs::read_dir(legacy)?.filter_map(Result::ok).any(|entry| entry.path().join("plugin.json").is_file())
    {
        return Err("the registry could not convert the old plug-in folder".into());
    }
    if !retry {
        fs::rename(legacy, backup)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const APP: &str = "testapp";

    fn data_bundle(dir: &Path, id: &str) -> PathBuf {
        let bundle = dir.join(id);
        fs::create_dir_all(&bundle).unwrap();
        let manifest = format!(r#"{{"id": "{id}", "name": "Looks", "version": "1.0.0", "contributes": {{"luts": ["a.cube"]}}}}"#);
        fs::write(bundle.join("plugin.json"), manifest).unwrap();
        fs::write(bundle.join("a.cube"), "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n").unwrap();
        bundle
    }

    #[test]
    fn migration_cannot_replace_a_shared_consent_committed_after_opening_the_registry() {
        let root = tempfile::tempdir().unwrap();
        let suite = root.path().join("suite");
        let id = "test.migration-keeps-choice";
        let mut source = Registry::open(&root.path().join("Plugins"));
        let mut launcher = Registry::for_app(&suite, APP);
        let installed = source.install(&data_bundle(root.path(), id)).unwrap();
        source.approve(&installed).unwrap();
        launcher.install(&installed.dir).unwrap();
        let mut target = Registry::for_app(&suite, APP);
        assert!(target.consent(id).is_none());
        launcher.disable(id).unwrap();

        migrate_bundle(&source, &mut target, &launcher, &installed).unwrap();

        let current = launcher.current(id).unwrap();
        assert_eq!(launcher.grants(&current), Err(Refusal::Disabled));
    }

    #[test]
    fn migration_does_not_transfer_consent_to_a_changed_shared_bundle() {
        let root = tempfile::tempdir().unwrap();
        let mut source = Registry::open(&root.path().join("Plugins"));
        let mut target = Registry::for_app(&root.path().join("suite"), APP);
        let bundle = source.install(&data_bundle(root.path(), "test.changed-migration")).unwrap();
        source.approve(&bundle).unwrap();
        let existing = Registry::for_app(&root.path().join("suite"), APP);
        let installed = target.install(&bundle.dir).unwrap();
        fs::write(installed.dir.join("a.cube"), "LUT_1D_SIZE 2\n1 1 1\n0 0 0\n").unwrap();

        let error = migrate_bundle(&source, &mut target, &existing, &bundle).unwrap_err();
        assert!(matches!(error, BundleError::Refused(_, Refusal::Changed(_))), "{error}");
        assert!(target.consent("test.changed-migration").is_none());
    }
}
