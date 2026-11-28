use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::{Result, pack, read_manifest};

const TARGET: &str = "wasm32-unknown-unknown";
const TARGET_FEATURES: &str = "target-feature=+simd128,+bulk-memory,+nontrapping-fptoint";

#[derive(Clone, Copy)]
pub(crate) enum Target {
    Wasm,
    Native,
}

#[derive(Deserialize)]
#[serde(tag = "reason")]
enum Message {
    #[serde(rename = "compiler-artifact")]
    Artifact { manifest_path: PathBuf, filenames: Vec<PathBuf> },
    #[serde(rename = "compiler-message")]
    Diagnostic { message: Diagnostic },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Diagnostic {
    rendered: Option<String>,
}

pub(crate) fn run(directory: &Path) -> Result<()> {
    let dir = directory.canonicalize()?;
    let (manifest, _) = read_manifest(&dir)?;
    let wasm = manifest.entry.wasm.as_deref().ok_or("plugin.json needs a WASM entry to build")?;
    let target = dir.join(wasm);
    let parent = target.parent().ok_or("invalid WASM entry path")?;
    if !parent.canonicalize()?.starts_with(&dir) || target == dir.join(craft_plugin::MANIFEST_FILE) || target == dir.join("Cargo.toml") {
        return Err("the WASM entry must be a separate file inside the plugin directory".into());
    }

    let artifact = artifact(&dir, Target::Wasm)?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut File::open(artifact)?, &mut output)?;
    output.persist(&target)?;
    pack::run(&dir)
}

/// Builds the library of the crate in `dir`, which must be canonical, and returns the file Cargo wrote.
pub(crate) fn artifact(dir: &Path, target: Target) -> Result<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let manifest_path = dir.join("Cargo.toml");
    let mut command = Command::new(cargo);
    command.current_dir(dir).arg("build");
    let (extension, hint) = match target {
        Target::Wasm => {
            let flags = rustflags(inherited("CARGO_ENCODED_RUSTFLAGS")?.as_deref(), inherited("RUSTFLAGS")?.as_deref());
            command.env("CARGO_ENCODED_RUSTFLAGS", flags).args(["--target", TARGET]);
            ("wasm", "WASM library")
        }
        Target::Native => (std::env::consts::DLL_EXTENSION, "native library"),
    };
    let mut child = command
        .args(["--release", "--lib", "--message-format=json-render-diagnostics", "--manifest-path"])
        .arg(&manifest_path)
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or("Cargo did not provide output")?;
    let artifacts = artifacts(BufReader::new(stdout), &manifest_path, extension);
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("Cargo build failed ({status})").into());
    }
    match <[PathBuf; 1]>::try_from(artifacts?) {
        Ok([artifact]) => Ok(artifact),
        Err(_) => Err(format!("expected one {hint} from Cargo; set crate-type = [\"cdylib\"] in Cargo.toml").into()),
    }
}

fn inherited(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(format!("{name} is not valid UTF-8").into()),
    }
}

fn rustflags(encoded: Option<&str>, plain: Option<&str>) -> String {
    let inherited: Vec<&str> = match (encoded, plain) {
        (Some(encoded), _) => encoded.split('\x1f').filter(|flag| !flag.is_empty()).collect(),
        (None, Some(plain)) => plain.split_whitespace().collect(),
        (None, None) => Vec::new(),
    };
    inherited.into_iter().chain(["-C", TARGET_FEATURES]).collect::<Vec<_>>().join("\x1f")
}

fn artifacts(stdout: impl BufRead, manifest_path: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    let mut artifacts = Vec::new();
    for line in stdout.lines() {
        let line = line?;
        match serde_json::from_str::<Message>(&line) {
            Ok(Message::Artifact { manifest_path: source, filenames }) if fs::canonicalize(&source).is_ok_and(|path| path == manifest_path) => {
                artifacts.extend(filenames.into_iter().filter(|path| path.extension().is_some_and(|ext| ext == extension)));
            }
            Ok(Message::Diagnostic { message: Diagnostic { rendered: Some(rendered) } }) => eprint!("{rendered}"),
            Ok(_) => {}
            Err(_) => eprintln!("{line}"),
        }
    }
    Ok(artifacts)
}

#[cfg(test)]
mod tests {
    use super::rustflags;

    #[test]
    fn build_passes_simd128_and_keeps_inherited_rustflags() {
        let features = "-C\x1ftarget-feature=+simd128,+bulk-memory,+nontrapping-fptoint";
        assert_eq!(rustflags(None, None), features);
        assert_eq!(rustflags(None, Some("  -C opt-level=2\t--cfg x ")), format!("-C\x1fopt-level=2\x1f--cfg\x1fx\x1f{features}"));
        assert_eq!(rustflags(Some("--cfg\x1fa b"), Some("--cfg ignored")), format!("--cfg\x1fa b\x1f{features}"));
        assert_eq!(rustflags(Some(""), Some("--cfg ignored")), features);
    }
}
