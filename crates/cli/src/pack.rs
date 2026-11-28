use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use craft_plugin::{MANIFEST_FILE, Manifest};
use craft_plugin_host::{PACKAGE_EXTENSION, PACKAGE_MAX_BYTES, PACKAGE_MAX_ENTRIES};
use zip::write::SimpleFileOptions;

use crate::args::Flags;
use crate::{Result, bundle, file_in, read_manifest};

/// Every file a bundle of `dir` carries besides the manifest: those the manifest names and the `assets` folder.
pub(crate) fn bundled_files(dir: &Path, manifest: &Manifest) -> Result<BTreeSet<String>> {
    let named = manifest
        .entry
        .wasm
        .iter()
        .chain(manifest.entry.native.values())
        .chain(&manifest.contributes.luts)
        .chain(&manifest.help)
        .chain(&manifest.changes)
        .chain(manifest.strings.values())
        .cloned()
        .collect();
    let assets = dir.join("assets");
    match assets.symlink_metadata() {
        Ok(found) if found.is_dir() => add_folder(dir, "assets", named),
        Ok(_) => Err(format!("{} must be a plain folder", assets.display()).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(named),
        Err(error) => Err(format!("{}: {error}", assets.display()).into()),
    }
}

fn add_folder(dir: &Path, folder: &str, mut files: BTreeSet<String>) -> Result<BTreeSet<String>> {
    for entry in std::fs::read_dir(dir.join(folder))? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| format!("{}: the name is not UTF-8", entry.path().display()))?;
        let name = format!("{folder}/{name}");
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files = add_folder(dir, &name, files)?;
        } else if kind.is_file() {
            files.insert(name);
        } else {
            return Err(format!("{} is not a plain file or folder", entry.path().display()).into());
        }
    }
    Ok(files)
}

pub(crate) fn run(directory: &Path) -> Result<()> {
    let dir = directory.canonicalize()?;
    let (path, _) = pack_to(&dir, |manifest| dir.join(archive_name(manifest)))?;
    println!("Packed {}", path.display());
    Ok(())
}

/// `craft-ext pack`. `--native` builds the crate with this machine's native library and packs that bundle; `--out` writes
/// the package and the unpacked bundle folder into another directory.
pub(crate) fn command(args: &[OsString]) -> Result<()> {
    let flags = Flags::parse(args, &["--out"], &["--native"])?;
    let (native, out) = (flags.has("--native"), flags.path("--out"));
    if !native && out.is_none() {
        return run(&flags.directory);
    }
    let dir = flags.directory.canonicalize().map_err(|error| format!("{}: {error}", flags.directory.display()))?;
    if native && !dir.join("Cargo.toml").is_file() {
        return Err("--native builds the native library from Cargo.toml, and this folder has none".into());
    }
    let (manifest, text) = read_manifest(&dir)?;
    let staged = match &out {
        Some(out) => {
            fs::create_dir_all(out)?;
            tempfile::tempdir_in(out)?
        }
        None => tempfile::tempdir()?,
    };
    let manifest = if native {
        bundle::stage(&dir, staged.path(), true)?
    } else {
        bundle::copy(&dir, staged.path(), &manifest, &text)?;
        manifest
    };
    let unpacked = match &out {
        Some(out) => Some(replaceable(&out.join(&manifest.id), &dir)?),
        None => None,
    };
    let beside = out.as_deref().unwrap_or(&dir);
    let (package, _) = pack_to(staged.path(), |manifest| beside.join(archive_name(manifest)))?;
    if let Some(folder) = unpacked {
        if folder.exists() {
            fs::remove_dir_all(&folder)?;
        }
        fs::rename(staged.keep(), &folder)?;
        println!("Bundle {}", folder.display());
    }
    println!("Packed {}", package.display());
    Ok(())
}

/// `folder`, if nothing is there but an unpacked bundle that does not hold the source `dir`.
fn replaceable(folder: &Path, dir: &Path) -> Result<PathBuf> {
    if let Ok(found) = folder.canonicalize()
        && (dir.starts_with(&found) || !found.join(MANIFEST_FILE).is_file() || found.join("Cargo.toml").exists())
    {
        return Err(format!("{} is not an unpacked bundle, so it is left as it is; pick another --out", folder.display()).into());
    }
    Ok(folder.to_path_buf())
}

fn archive_name(manifest: &Manifest) -> String {
    format!("{}-{}.{PACKAGE_EXTENSION}", manifest.id, manifest.version)
}

pub(crate) fn pack_to(dir: &Path, target: impl FnOnce(&Manifest) -> PathBuf) -> Result<(PathBuf, Manifest)> {
    let (manifest, text) = read_manifest(dir)?;
    let mut files = bundled_files(dir, &manifest)?;
    let filename = archive_name(&manifest);
    if Path::new(&filename).file_name() != Some(OsStr::new(&filename)) || files.contains(&filename) {
        return Err("the manifest must give the package its own filename inside the plugin directory".into());
    }
    files.insert(MANIFEST_FILE.into());
    if files.len() > PACKAGE_MAX_ENTRIES {
        return Err("the package has too many files".into());
    }

    let path = target(&manifest);
    let parent = path.parent().ok_or("the package needs a folder to be written into")?;
    std::fs::create_dir_all(parent)?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    let mut zip = zip::ZipWriter::new(output.as_file_mut());
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    let mut remaining = PACKAGE_MAX_BYTES;
    for name in files {
        zip.start_file(name.as_str(), options)?;
        let written = if name == MANIFEST_FILE {
            zip.write_all(text.as_bytes())?;
            text.len() as u64
        } else {
            let file = File::open(file_in(dir, &name)?)?;
            io::copy(&mut io::Read::take(file, remaining.saturating_add(1)), &mut zip)?
        };
        remaining = remaining.checked_sub(written).ok_or("the package exceeds the unpacked size limit")?;
    }
    zip.finish()?;
    output.persist(&path)?;
    Ok((path, manifest))
}
