use std::path::Path;

use craft_plugin::FileRef;
use sha2::{Digest, Sha256};

/// The [`FileRef`] a file param saves for the file at `path`: the path as given, its SHA-256 and its size.
pub fn file_ref(path: &Path) -> std::io::Result<FileRef> {
    let bytes = std::fs::read(path)?;
    Ok(FileRef { path: path.to_string_lossy().into_owned(), digest: Sha256::digest(&bytes).into(), size: bytes.len() as u64 })
}
