//! Which release of a package this machine gets, shared by every app, the launcher and the CLI.

use craft_ext_core::catalogue::{Index, PackageFile, Release, Severity};
use craft_ext_core::version::Version;
use craft_ext_store::{App, Incompatible, package};
use craft_plugin::Manifest;
use std::collections::BTreeMap;
use std::path::Path;

/// The releases of one package file this machine may get: the newest one an app in scope can run, and the newest
/// of all when it is newer and none of them can run it, with why.
#[derive(Debug, PartialEq)]
pub struct Offer<'a> {
    pub best: Option<&'a Release>,
    pub held: Option<(&'a Release, Incompatible)>,
}

/// Chooses among the releases of `file` that have an asset for `platform` and that `index` does not block, for
/// `apps`: a newer release none of them can run never hides an older one they can.
pub fn offer<'a>(index: &Index, file: &'a PackageFile, apps: &[App], platform: &str) -> Offer<'a> {
    let candidates: Vec<&Release> = file
        .releases
        .iter()
        .filter(|r| {
            r.asset_for(platform).is_some_and(|asset| {
                index.revocation(&file.id, r.version, Some(asset.sha256.as_str())).is_none_or(|v| v.severity < Severity::BlockNew)
            })
        })
        .collect();
    let best = candidates.iter().copied().filter(|r| unrunnable(apps, r).is_none()).max_by_key(|r| r.version);
    let newest = candidates.into_iter().filter(|r| best.is_none_or(|b| r.version > b.version)).max_by_key(|r| r.version);
    Offer { best, held: newest.and_then(|r| unrunnable(apps, r).map(|why| (r, why))) }
}

/// The first app's reason when none of `apps` can run `release`.
pub fn unrunnable(apps: &[App], release: &Release) -> Option<Incompatible> {
    let ranges: BTreeMap<String, String> = release.apps.iter().map(|(app, range)| (app.as_str().to_string(), range.to_string())).collect();
    none_runs(apps, |app| app.runs_release(release.api, &ranges))
}

/// The first app's reason when none of `apps` runs it.
pub fn none_runs(apps: &[App], runs: impl Fn(&App) -> Result<(), Incompatible>) -> Option<Incompatible> {
    let mut reasons = apps.iter().map(runs);
    let first = reasons.next()?.err()?;
    reasons.all(|r| r.is_err()).then_some(first)
}

/// The manifest inside a downloaded or kept archive, refused unless it is `id` at `version`.
pub fn checked_manifest(archive: &Path, id: &str, version: &Version) -> Result<Manifest, String> {
    let text = package::manifest_text(archive).map_err(|e| e.to_string())?;
    let manifest = Manifest::parse(&text).map_err(|e| e.to_string())?;
    if manifest.id != id || manifest.version != version.to_string() {
        return Err(format!("the download is {} {}, not {id} {version}", manifest.id, manifest.version));
    }
    Ok(manifest)
}
