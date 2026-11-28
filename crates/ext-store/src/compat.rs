//! Which apps can run a release: its plugin API level and its app version ranges, against the app's own.

use craft_plugin::{API, Manifest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// An app the store installs for: its id, the name people know it by, its version and the plugin API it hosts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: u32,
}

/// Why an app cannot run a release. The text is what the manager shows.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Incompatible {
    #[error("Built for a newer plugin API ({needs}; this app has {has})")]
    Api { needs: u32, has: u32 },
    #[error("Not made for {app}")]
    NotFor { app: String },
    #[error("Needs {app} {needs} or later")]
    Older { app: String, needs: String },
    #[error("Needs {app} {needs}; this is {has}")]
    Range { app: String, needs: String, has: String },
    #[error("Made for particular versions of {app}, and this caller did not say which version it is")]
    Unversioned { app: String },
}

impl App {
    /// `id` at `version`, hosting this build's plugin API.
    pub fn new(id: &str, name: &str, version: &str) -> App {
        App { id: id.to_string(), name: name.to_string(), version: version.to_string(), api: API }
    }

    /// `id` when the store was never told its version: it runs only releases that name no app versions.
    pub(crate) fn unversioned(id: &str) -> App {
        App { id: id.to_string(), name: id.to_string(), version: String::new(), api: API }
    }

    /// Whether the version is known, so the store may remember it for other apps' changes.
    pub(crate) fn is_versioned(&self) -> bool {
        !self.version.is_empty()
    }

    /// Whether this app runs `manifest`, and if not, why.
    pub fn runs(&self, manifest: &Manifest) -> Result<(), Incompatible> {
        self.runs_release(manifest.effective_api(), &manifest.apps)
    }

    /// Whether this app runs a release built for plugin API `api` (0 means 1) with these app version ranges
    /// (app id to semver range; none means every app), and if not, why.
    pub fn runs_release(&self, api: u32, apps: &BTreeMap<String, String>) -> Result<(), Incompatible> {
        let needs = api.max(1);
        if needs > self.api {
            return Err(Incompatible::Api { needs, has: self.api });
        }
        if apps.is_empty() {
            return Ok(());
        }
        let app = self.name.clone();
        let range = apps.get(&self.id).ok_or_else(|| Incompatible::NotFor { app: app.clone() })?;
        if !self.is_versioned() {
            return Err(Incompatible::Unversioned { app });
        }
        let unmet = || Incompatible::Range { app: app.clone(), needs: range.clone(), has: self.version.clone() };
        let req = semver::VersionReq::parse(range).map_err(|_| unmet())?;
        let version = semver::Version::parse(&self.version).map_err(|_| unmet())?;
        if req.matches(&version) {
            return Ok(());
        }
        let open = req.comparators.iter().all(|c| matches!(c.op, semver::Op::Greater | semver::Op::GreaterEq));
        match req.comparators.iter().find(|c| below(&version, c)) {
            Some(c) if open => Err(Incompatible::Older { app, needs: short(c) }),
            _ => Err(unmet()),
        }
    }
}

fn below(version: &semver::Version, c: &semver::Comparator) -> bool {
    (version.major, version.minor, version.patch) < (c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0))
}

fn short(c: &semver::Comparator) -> String {
    match (c.minor, c.patch) {
        (None, _) => c.major.to_string(),
        (Some(minor), None | Some(0)) => format!("{}.{minor}", c.major),
        (Some(minor), Some(patch)) => format!("{}.{minor}.{patch}", c.major),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(a, r)| (a.to_string(), r.to_string())).collect()
    }

    #[test]
    fn each_reason_names_what_the_app_lacks() {
        let ec = App::new("effectcraft", "EffectCraft", "0.9.4");
        assert_eq!(ec.runs_release(0, &BTreeMap::new()), Ok(()));
        assert_eq!(ec.runs_release(1, &ranges(&[("effectcraft", ">=0.9")])), Ok(()));
        let older = ec.runs_release(1, &ranges(&[("effectcraft", ">=0.10")])).unwrap_err();
        assert_eq!(older.to_string(), "Needs EffectCraft 0.10 or later");
        let capped = ec.runs_release(1, &ranges(&[("effectcraft", "<0.9")])).unwrap_err();
        assert_eq!(capped.to_string(), "Needs EffectCraft <0.9; this is 0.9.4");
        let other = ec.runs_release(1, &ranges(&[("photocraft", "*")])).unwrap_err();
        assert_eq!(other.to_string(), "Not made for EffectCraft");
        let api = ec.runs_release(API + 1, &BTreeMap::new()).unwrap_err();
        assert_eq!(api.to_string(), format!("Built for a newer plugin API ({}; this app has {API})", API + 1));
    }

    #[test]
    fn a_bounded_or_exact_range_is_shown_whole_and_never_as_or_later() {
        let ec = App::new("effectcraft", "EffectCraft", "0.9.4");
        for range in [">=0.10, <0.12", "=0.10.0", "^1.2.3", "~0.10", "0.10.*"] {
            let refused = ec.runs_release(1, &ranges(&[("effectcraft", range)])).unwrap_err();
            assert_eq!(refused.to_string(), format!("Needs EffectCraft {range}; this is 0.9.4"));
        }
        let open = ec.runs_release(1, &ranges(&[("effectcraft", ">=1.2.3")])).unwrap_err();
        assert_eq!(open.to_string(), "Needs EffectCraft 1.2.3 or later");
    }

    #[test]
    fn an_unversioned_app_runs_only_releases_that_name_no_app_versions() {
        let unknown = App::unversioned("effectcraft");
        assert_eq!(unknown.runs_release(1, &BTreeMap::new()), Ok(()));
        assert_eq!(unknown.runs_release(1, &ranges(&[("effectcraft", "*")])), Err(Incompatible::Unversioned { app: "effectcraft".into() }));
        assert!(matches!(unknown.runs_release(API + 1, &BTreeMap::new()), Err(Incompatible::Api { .. })));
    }
}
