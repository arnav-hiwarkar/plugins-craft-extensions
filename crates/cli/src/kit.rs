use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;
use crate::args::Flags;

pub(crate) const CHECKOUT: &str = "--kit";
pub(crate) const WAIVE: &str = "--allow-unpublished";

/// Refuses to record the kit commit `rev` unless others can fetch what it names, as shown by the kit
/// checkout given with `--kit`, or by default the one craft-ext was built from.
pub(crate) fn require_published(flags: &Flags, rev: &str) -> Result<()> {
    if flags.has(WAIVE) {
        return Ok(());
    }
    let checkout = flags.path(CHECKOUT).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    published(&checkout, rev).map_err(|why| format!("{why}, or pass {WAIVE} to record it anyway").into())
}

fn published(checkout: &Path, rev: &str) -> std::result::Result<(), String> {
    let at = checkout.display();
    let top = git(checkout, &["rev-parse", "--show-toplevel"])
        .map_err(|error| format!("{at} is not a kit checkout ({error}); name one with {CHECKOUT} DIR"))?;
    git(checkout, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
        .map_err(|_| format!("commit {rev} is not in the kit checkout {at}; fetch it first"))?;
    if Path::new(&top).join(".cargo-ok").is_file() {
        return match git(checkout, &["rev-parse", "HEAD"])? == rev {
            true => Ok(()),
            false => Err(format!("{at} is Cargo's copy of one commit and cannot show that {rev} is pushed; name a kit checkout with {CHECKOUT} DIR")),
        };
    }
    if !git(checkout, &["status", "--porcelain"])?.is_empty() {
        return Err(format!("the kit checkout {at} has uncommitted changes; commit and push them first"));
    }
    if git(checkout, &["for-each-ref", "--count=1", "--contains", rev, "refs/remotes"])?.is_empty() {
        return Err(format!("commit {rev} is not on any remote branch of {at}; push it first"));
    }
    Ok(())
}

fn git(checkout: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .map_err(|error| format!("git could not run: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
