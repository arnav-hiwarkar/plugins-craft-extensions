use std::fs;
use std::path::Path;

use craft_plugin::{MANIFEST_FILE, Manifest, RunMode, native_target};
use craft_plugin_host::Bundle;
use craft_plugin_host::testing::TestPlugin;
use tempfile::TempDir;

use crate::build::{self, Target};
use crate::{Result, file_in, pack, read_manifest};

/// Copies the manifest, the files it names and the `assets` folder from `dir` into `staged`.
pub(crate) fn copy(dir: &Path, staged: &Path, manifest: &Manifest, text: &str) -> Result<()> {
    fs::write(staged.join(MANIFEST_FILE), text)?;
    for name in pack::referenced_files(manifest).into_iter().filter(|name| *name != MANIFEST_FILE) {
        place(&file_in(dir, name)?, staged, name)?;
    }
    let assets = dir.join("assets");
    if assets.symlink_metadata().is_ok_and(|found| found.is_dir()) {
        copy_folder(&assets, &staged.join("assets"))?;
    }
    Ok(())
}

fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (kind, target) = (entry.file_type()?, to.join(entry.file_name()));
        if kind.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(format!("{} is not a plain file or folder", entry.path().display()).into());
        }
    }
    Ok(())
}

fn place(source: &Path, staged: &Path, name: &str) -> Result<()> {
    let destination = staged.join(name);
    fs::create_dir_all(destination.parent().ok_or("invalid bundle path")?)?;
    fs::copy(source, destination)?;
    Ok(())
}

/// Writes `dir` into the empty folder `staged` as a loadable bundle. A Cargo crate is built first, with this
/// machine's native library too when `native` is set or it has no WASM entry; any other folder is copied as it is.
pub(crate) fn stage(dir: &Path, staged: &Path, native: bool) -> Result<Manifest> {
    let dir = dir.canonicalize().map_err(|error| format!("{}: {error}", dir.display()))?;
    let (manifest, text) = read_manifest(&dir)?;
    let has_code = manifest.has_wasm() || !manifest.entry.native.is_empty();
    if !has_code || !dir.join("Cargo.toml").is_file() {
        copy(&dir, staged, &manifest, &text)?;
        return Ok(manifest);
    }
    let mut built = manifest.clone();
    built.entry = Default::default();
    copy(&dir, staged, &built, &text)?;
    if let Some(name) = &manifest.entry.wasm {
        place(&build::artifact(&dir, Target::Wasm)?, staged, name)?;
        built.entry.wasm = Some(name.clone());
    }
    if native || manifest.entry.wasm.is_none() {
        let library = build::artifact(&dir, Target::Native)?;
        let name = library.file_name().and_then(|name| name.to_str()).ok_or("the native library has no file name")?;
        place(&library, staged, name)?;
        built.entry.native.insert(native_target(), name.into());
    }
    let mut json: serde_json::Value = serde_json::from_str(&text)?;
    json["entry"] = serde_json::to_value(&built.entry)?;
    fs::write(staged.join(MANIFEST_FILE), serde_json::to_vec_pretty(&json)?)?;
    Ok(built)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Builds {
    /// The sandboxed build, or the native one of a plugin that has nothing else.
    Preferred,
    Native,
    Every,
}

pub(crate) struct Loaded {
    _staged: TempDir,
    pub builds: Vec<(RunMode, TestPlugin)>,
}

pub(crate) fn load(dir: &Path, wanted: Builds) -> Result<Loaded> {
    let staged = tempfile::tempdir()?;
    let manifest = stage(dir, staged.path(), wanted != Builds::Preferred)?;
    let bundle = Bundle::open(staged.path())?;
    let sandboxed = manifest.has_wasm().then_some(RunMode::Sandboxed);
    let native = manifest.entry.native.contains_key(&native_target()).then_some(RunMode::Unsandboxed);
    let modes: Vec<RunMode> = match wanted {
        Builds::Preferred => sandboxed.or(native).into_iter().collect(),
        Builds::Native => native.into_iter().collect(),
        Builds::Every => sandboxed.into_iter().chain(native).collect(),
    };
    if modes.is_empty() {
        return Err(format!("{}: plugin.json has no entry that runs here ({})", dir.display(), native_target()).into());
    }
    let builds = modes.into_iter().map(|mode| Ok((mode, TestPlugin::load(&bundle.clone().with_mode(mode))?))).collect::<Result<_>>()?;
    Ok(Loaded { _staged: staged, builds })
}
