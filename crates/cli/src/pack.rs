use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use craft_plugin::{MANIFEST_FILE, Manifest};
use craft_plugin_host::{PACKAGE_EXTENSION, PACKAGE_MAX_BYTES, PACKAGE_MAX_ENTRIES};
use zip::write::SimpleFileOptions;

use crate::{Result, file_in, read_manifest};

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
