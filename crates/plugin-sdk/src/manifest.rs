use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::wire::Value;

pub const MANIFEST_FILE: &str = "plugin.json";

/// The manifest `api` this kit runs. A host refuses a plugin that asks for another one.
pub const API: u32 = 3;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub entry: Entry,
    #[serde(default, skip_serializing_if = "Contributes::is_empty")]
    pub contributes: Contributes,
    #[serde(default)]
    pub permissions: BTreeSet<Permission>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub api: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apps: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<Permission, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub strings: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Contributes {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<ContributedPreset>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub luts: Vec<String>,
}

impl Contributes {
    pub fn is_empty(&self) -> bool {
        self.presets.is_empty() && self.luts.is_empty()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ContributedPreset {
    pub effect: String,
    pub name: String,
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub native: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    Sandboxed,
    Unsandboxed,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    #[serde(rename = "document.read")]
    DocumentRead,
    #[serde(rename = "document.write")]
    DocumentWrite,
    #[serde(rename = "files.read")]
    FilesRead,
    #[serde(rename = "files.write")]
    FilesWrite,
    #[serde(rename = "clipboard")]
    Clipboard,
}

impl Permission {
    pub const ALL: [Permission; 5] =
        [Permission::DocumentRead, Permission::DocumentWrite, Permission::FilesRead, Permission::FilesWrite, Permission::Clipboard];

    pub fn name(self) -> &'static str {
        match self {
            Permission::DocumentRead => "document.read",
            Permission::DocumentWrite => "document.write",
            Permission::FilesRead => "files.read",
            Permission::FilesWrite => "files.write",
            Permission::Clipboard => "clipboard",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Permission::DocumentRead => "Read the open project: compositions, layers, properties and selection",
            Permission::DocumentWrite => "Edit the open project: create and change layers, effects and keyframes",
            Permission::FilesRead => "Read files outside the plugin's own folders",
            Permission::FilesWrite => "Write files outside the plugin's own folders",
            Permission::Clipboard => "Read and replace the text on the system clipboard",
        }
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManifestError {
    Json(String),
    Id(String),
    Field(&'static str),
    EntryPath(String),
    DataOnlyPermissions,
    Preset(String),
    Lut(String),
    Api(u32),
    Old(u32),
    Version(String),
    AppRange { app: String, range: String },
    Reason(Permission),
    BundlePath { field: &'static str, path: String },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Json(e) => write!(f, "plugin.json is not valid: {e}"),
            ManifestError::Id(id) => {
                write!(f, "plugin id `{id}` must be reverse-domain, lower case, such as com.example.glow")
            }
            ManifestError::Field(name) => write!(f, "plugin.json field `{name}` is empty"),
            ManifestError::EntryPath(path) => {
                write!(f, "entry `{path}` must be a file name inside the plugin folder")
            }
            ManifestError::DataOnlyPermissions => {
                write!(
                    f,
                    "a plugin with no `entry` only ships presets and LUTs, so it cannot ask for permissions; remove `permissions` or add an `entry`"
                )
            }
            ManifestError::Preset(problem) => write!(f, "plugin.json preset {problem}"),
            ManifestError::Lut(path) => write!(f, "plugin.json lut `{path}` must be a .cube file name inside the plugin folder, listed once"),
            ManifestError::Api(api) => write!(f, "plugin.json asks for api {api}, but this app understands api {API} at most; update the app"),
            ManifestError::Old(api) => write!(
                f,
                "plugin.json asks for api {api}, but this app runs api {API} plugins only; rebuild the plugin with the current kit (craft-ext build) and install it again"
            ),
            ManifestError::Version(version) => write!(f, "plugin.json version `{version}` is not a semantic version such as 1.2.0"),
            ManifestError::AppRange { app, range } => {
                write!(f, "plugin.json apps.{app} `{range}` is not a version range such as \">=0.9\" or \"^1.2\"")
            }
            ManifestError::Reason(permission) => {
                write!(f, "plugin.json gives a reason for `{permission}`, which is not in `permissions`; add it there or remove the reason")
            }
            ManifestError::BundlePath { field, path } => {
                write!(f, "plugin.json {field} `{path}` must be a relative path inside the plugin folder, such as docs/help.md")
            }
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
        let manifest: Manifest = serde_json::from_str(text).map_err(|e| ManifestError::Json(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        if !valid_id(&self.id) {
            return Err(ManifestError::Id(self.id.clone()));
        }
        if self.name.trim().is_empty() {
            return Err(ManifestError::Field("name"));
        }
        if self.version.trim().is_empty() {
            return Err(ManifestError::Field("version"));
        }
        self.validate_v2()?;
        let paths: Vec<&String> = self.entry.wasm.iter().chain(self.entry.native.values()).collect();
        self.contributes.validate()?;
        if paths.is_empty() {
            if self.contributes.is_empty() {
                return Err(ManifestError::Field("entry"));
            }
            if !self.permissions.is_empty() {
                return Err(ManifestError::DataOnlyPermissions);
            }
        }
        match paths.into_iter().find(|path| !valid_entry_path(path)) {
            Some(path) => Err(ManifestError::EntryPath(path.clone())),
            None => Ok(()),
        }
    }

    fn validate_v2(&self) -> Result<(), ManifestError> {
        if self.api > API {
            return Err(ManifestError::Api(self.api));
        }
        if self.effective_api() < API {
            return Err(ManifestError::Old(self.effective_api()));
        }
        if self.effective_api() >= 2 && semver::Version::parse(&self.version).is_err() {
            return Err(ManifestError::Version(self.version.clone()));
        }
        if let Some((app, range)) = self.apps.iter().find(|(_, range)| semver::VersionReq::parse(range).is_err()) {
            return Err(ManifestError::AppRange { app: app.clone(), range: range.clone() });
        }
        if let Some(permission) = self.reasons.keys().find(|permission| !self.permissions.contains(permission)) {
            return Err(ManifestError::Reason(*permission));
        }
        let paths = self
            .help
            .iter()
            .map(|path| ("help", path))
            .chain(self.changes.iter().map(|path| ("changes", path)))
            .chain(self.strings.values().map(|path| ("strings", path)));
        match paths.into_iter().find(|(_, path)| !valid_bundle_path(path)) {
            Some((field, path)) => Err(ManifestError::BundlePath { field, path: path.clone() }),
            None => Ok(()),
        }
    }

    /// The api this manifest was written for: 1 when the field is missing.
    pub fn effective_api(&self) -> u32 {
        self.api.max(1)
    }

    /// Whether this plugin says it runs in `app_id` at `app_version`. No `apps` means every app; an app not listed is
    /// not supported, and neither is an app version that is not a semantic version.
    pub fn supports(&self, app_id: &str, app_version: &str) -> bool {
        if self.apps.is_empty() {
            return true;
        }
        let Some(range) = self.apps.get(app_id) else { return false };
        match (semver::VersionReq::parse(range), semver::Version::parse(app_version)) {
            (Ok(range), Ok(version)) => range.matches(&version),
            _ => false,
        }
    }

    pub fn is_data_only(&self) -> bool {
        self.entry.wasm.is_none() && self.entry.native.is_empty()
    }

    pub fn has_wasm(&self) -> bool {
        self.entry.wasm.is_some()
    }

    pub fn native_file(&self) -> Option<&str> {
        self.entry.native.get(&native_target()).map(String::as_str)
    }

    pub fn can_choose_unsandboxed(&self) -> bool {
        self.has_wasm() && self.native_file().is_some()
    }

    pub fn mode(&self, unsandboxed_chosen: bool) -> RunMode {
        if !self.is_data_only() && (!self.has_wasm() || (unsandboxed_chosen && self.native_file().is_some())) {
            RunMode::Unsandboxed
        } else {
            RunMode::Sandboxed
        }
    }

    pub fn entry_file(&self, mode: RunMode) -> Option<&str> {
        match mode {
            RunMode::Sandboxed => self.entry.wasm.as_deref(),
            RunMode::Unsandboxed => self.native_file(),
        }
    }
}

pub fn native_target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn valid_id(id: &str) -> bool {
    let segment_ok = |s: &str| !s.is_empty() && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    id.len() <= 128 && id.split('.').count() >= 2 && id.split('.').all(segment_ok)
}

impl Contributes {
    fn validate(&self) -> Result<(), ManifestError> {
        let mut named = BTreeSet::new();
        for preset in &self.presets {
            if preset.effect.trim().is_empty() || preset.name.trim().is_empty() {
                return Err(ManifestError::Preset("needs a non-empty `effect` and `name`".into()));
            }
            if !named.insert((&preset.effect, &preset.name)) {
                return Err(ManifestError::Preset(format!("`{}` is listed twice for effect `{}`", preset.name, preset.effect)));
            }
        }
        let mut files = BTreeSet::new();
        match self.luts.iter().find(|lut| !valid_entry_path(lut) || !lut.to_ascii_lowercase().ends_with(".cube") || !files.insert(*lut)) {
            Some(lut) => Err(ManifestError::Lut(lut.clone())),
            None => Ok(()),
        }
    }
}

fn valid_entry_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('.') && path.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn valid_bundle_path(path: &str) -> bool {
    !path.is_empty() && path.split('/').all(|part| !part.is_empty() && valid_entry_path(part))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(json: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse(json)
    }

    #[test]
    fn a_wasm_plugin_is_sandboxed_and_keeps_its_permissions() {
        let m = manifest(
            r#"{"id":"com.example.glow","name":"Glow","version":"1.0.0","api":3,"entry":{"wasm":"plugin.wasm"},
                "permissions":["document.read","files.write"]}"#,
        )
        .unwrap();
        assert_eq!(m.mode(true), RunMode::Sandboxed);
        assert_eq!(m.entry_file(RunMode::Sandboxed), Some("plugin.wasm"));
        assert_eq!(m.entry_file(RunMode::Unsandboxed), None);
        assert_eq!(m.permissions.into_iter().collect::<Vec<_>>(), [Permission::DocumentRead, Permission::FilesWrite]);
    }

    #[test]
    fn a_native_plugin_resolves_the_library_for_this_machine_only() {
        let json = format!(
            r#"{{"id":"com.example.native","name":"N","version":"1.0.0","api":3,"entry":{{"native":{{"{}":"libn.dylib","plan9-mips":"n.so"}}}}}}"#,
            native_target()
        );
        let m = manifest(&json).unwrap();
        assert_eq!(m.mode(false), RunMode::Unsandboxed);
        assert_eq!(m.entry_file(RunMode::Unsandboxed), Some("libn.dylib"));
        assert_eq!(m.entry_file(RunMode::Sandboxed), None);
    }

    #[test]
    fn a_plugin_with_both_entries_is_sandboxed_until_unsandboxed_is_chosen() {
        let json = format!(
            r#"{{"id":"com.example.both","name":"B","version":"1.0.0","api":3,"entry":{{"wasm":"b.wasm","native":{{"{}":"libb.so","plan9-mips":"b.so"}}}}}}"#,
            native_target()
        );
        let m = manifest(&json).unwrap();
        assert!(m.can_choose_unsandboxed());
        assert_eq!(m.mode(false), RunMode::Sandboxed);
        assert_eq!(m.mode(true), RunMode::Unsandboxed);
        assert_eq!(m.entry_file(RunMode::Sandboxed), Some("b.wasm"));
        assert_eq!(m.entry_file(RunMode::Unsandboxed), Some("libb.so"));
    }

    #[test]
    fn a_plugin_with_both_entries_but_no_native_build_for_this_machine_cannot_be_unsandboxed() {
        let m =
            manifest(r#"{"id":"com.example.both","name":"B","version":"1.0.0","api":3,"entry":{"wasm":"b.wasm","native":{"plan9-mips":"b.so"}}}"#)
                .unwrap();
        assert!(!m.can_choose_unsandboxed());
        assert_eq!(m.mode(true), RunMode::Sandboxed);
    }

    #[test]
    fn an_entry_with_nothing_in_it_is_refused() {
        assert_eq!(manifest(r#"{"id":"com.example.none","name":"N","version":"1.0.0","api":3,"entry":{}}"#), Err(ManifestError::Field("entry")));
    }

    #[test]
    fn ids_and_entry_paths_that_could_escape_the_folder_are_refused() {
        let with = |id: &str, entry: &str| manifest(&format!(r#"{{"id":"{id}","name":"N","version":"1.0.0","api":3,"entry":{{"wasm":"{entry}"}}}}"#));
        assert!(matches!(with("glow", "p.wasm"), Err(ManifestError::Id(_))));
        assert!(matches!(with("Com.Example.Glow", "p.wasm"), Err(ManifestError::Id(_))));
        assert!(matches!(with("com.example/../x", "p.wasm"), Err(ManifestError::Id(_))));
        assert!(matches!(with("com.example.glow", "../p.wasm"), Err(ManifestError::EntryPath(_))));
        assert!(matches!(with("com.example.glow", "/abs/p.wasm"), Err(ManifestError::EntryPath(_))));
        assert!(matches!(with("com.example.glow", "sub/p.wasm"), Err(ManifestError::EntryPath(_))));
    }

    #[test]
    fn an_unknown_permission_is_an_error_not_a_silent_grant() {
        let r = manifest(r#"{"id":"com.example.glow","name":"N","version":"1.0.0","api":3,"entry":{"wasm":"p.wasm"},"permissions":["network"]}"#);
        assert!(matches!(r, Err(ManifestError::Json(_))));
    }

    #[test]
    fn a_manifest_with_presets_or_luts_and_no_entry_is_data_only() {
        let m = manifest(
            r#"{"id":"com.example.looks","name":"Looks","version":"1.0.0","api":3,"contributes":{"luts":["warm.cube"],
                "presets":[{"effect":"ec.color.tint","name":"Warm","values":{"amount":40}}]}}"#,
        )
        .unwrap();
        assert!(m.is_data_only());
        assert_eq!(m.mode(true), RunMode::Sandboxed);
        assert_eq!(m.contributes.presets[0].values["amount"], Value::Number(40.0));
        assert!(
            !manifest(r#"{"id":"com.example.p","name":"P","version":"1.0.0","api":3,"entry":{"wasm":"p.wasm"},"contributes":{"luts":["a.cube"]}}"#)
                .unwrap()
                .is_data_only()
        );
    }

    #[test]
    fn malformed_contributions_are_refused_with_the_reason() {
        let with =
            |contributes: &str| manifest(&format!(r#"{{"id":"com.example.l","name":"L","version":"1.0.0","api":3,"contributes":{contributes}}}"#));
        assert_eq!(with("{}"), Err(ManifestError::Field("entry")));
        assert!(matches!(with(r#"{"luts":["../a.cube"]}"#), Err(ManifestError::Lut(_))));
        assert!(matches!(with(r#"{"luts":["a.png"]}"#), Err(ManifestError::Lut(_))));
        assert!(matches!(with(r#"{"luts":["a.cube","a.cube"]}"#), Err(ManifestError::Lut(_))));
        assert!(matches!(with(r#"{"presets":[{"effect":"ec.color.tint","name":" "}]}"#), Err(ManifestError::Preset(_))));
        let twice = with(r#"{"presets":[{"effect":"ec.color.tint","name":"A"},{"effect":"ec.color.tint","name":"A"}]}"#).unwrap_err();
        assert_eq!(twice.to_string(), "plugin.json preset `A` is listed twice for effect `ec.color.tint`");
        assert!(matches!(with(r#"{"luts":["a.cube"],"extra":1}"#), Err(ManifestError::Json(_))));
        let asks =
            manifest(r#"{"id":"com.example.l","name":"L","version":"1.0.0","api":3,"contributes":{"luts":["a.cube"]},"permissions":["files.read"]}"#);
        assert_eq!(asks, Err(ManifestError::DataOnlyPermissions));
    }

    #[test]
    fn v1_manifests_from_the_reference_plugins_and_host_tests_are_refused_as_old() {
        let cookbook = manifest(
            r#"{
  "id": "org.craftkit.cookbook",
  "name": "Cookbook",
  "version": "1.0.0",
  "author": "Craft Plugin Kit",
  "description": "Every recipe of docs/plugin-cookbook.md as one plugin, built and tested so the recipes keep working.",
  "license": "MIT OR Apache-2.0",
  "entry": { "wasm": "plugin.wasm" },
  "permissions": ["document.read", "document.write"]
}"#,
        );
        assert_eq!(cookbook, Err(ManifestError::Old(1)));
        let lumen = manifest(
            r#"{"id":"org.craftkit.lumen-glow","name":"Lumen Glow","version":"1.0.0","author":"Craft Kit",
                "description":"Glow.","entry":{"wasm":"plugin.wasm"},"permissions":[]}"#,
        );
        assert_eq!(lumen, Err(ManifestError::Old(1)));
        let host_test = manifest(r#"{"id":"com.example.pack","name":"Pack","version":"1","entry":{"wasm":"plugin.wasm"}}"#);
        assert_eq!(host_test, Err(ManifestError::Old(1)));
    }

    #[test]
    fn a_v2_manifest_keeps_every_new_field_through_a_round_trip() {
        let m = manifest(
            r#"{"id":"io.github.alice.glow","name":"Glow","version":"1.2.0","api":3,"entry":{"wasm":"glow.wasm"},
                "permissions":["files.read"],"apps":{"effectcraft":">=0.9","photocraft":"^1.2"},
                "reasons":{"files.read":"Loads your LUT files"},"license":"MIT","source":"https://github.com/alice/glow",
                "help":"docs/help.md","changes":"CHANGES.md","strings":{"en":"strings/en.json","de":"strings/de.json"},
                "settings":"glow.settings"}"#,
        )
        .unwrap();
        assert_eq!(m.api, 3);
        assert_eq!(m.reasons[&Permission::FilesRead], "Loads your LUT files");
        assert_eq!(m.strings["de"], "strings/de.json");
        assert_eq!(m.settings.as_deref(), Some("glow.settings"));
        assert_eq!(m.help.as_deref(), Some("docs/help.md"));
        let again = Manifest::parse(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(again, m);
        let bare =
            serde_json::to_string(&manifest(r#"{"id":"com.example.p","name":"P","version":"1.0.0","api":3,"entry":{"wasm":"p.wasm"}}"#).unwrap())
                .unwrap();
        assert!(!bare.contains("apps") && !bare.contains("strings"), "{bare}");
    }

    #[test]
    fn supports_matches_the_app_and_its_version_range() {
        let m =
            manifest(r#"{"id":"com.example.p","name":"P","version":"1.0.0","api":3,"entry":{"wasm":"p.wasm"},"apps":{"effectcraft":">=0.9, <2"}}"#)
                .unwrap();
        assert!(m.supports("effectcraft", "0.9.0"));
        assert!(m.supports("effectcraft", "1.4.2"));
        assert!(!m.supports("effectcraft", "0.8.9"));
        assert!(!m.supports("effectcraft", "2.0.0"));
        assert!(!m.supports("effectcraft", "latest"));
        assert!(!m.supports("photocraft", "1.0.0"));
        let any = manifest(r#"{"id":"com.example.p","name":"P","version":"1.0.0","api":3,"entry":{"wasm":"p.wasm"}}"#).unwrap();
        assert!(any.supports("photocraft", "0.1.0"));
    }

    #[test]
    fn an_api2_plugin_is_refused_with_rebuild_advice() {
        let refused = manifest(r#"{"id":"com.example.p","name":"P","version":"1.0.0","api":2,"entry":{"wasm":"p.wasm"}}"#).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "plugin.json asks for api 2, but this app runs api 3 plugins only; rebuild the plugin with the current kit (craft-ext build) and install it again"
        );
        let data_only = manifest(r#"{"id":"com.example.l","name":"L","version":"1.0.0","api":2,"contributes":{"luts":["a.cube"]}}"#);
        assert_eq!(data_only, Err(ManifestError::Old(2)));
    }

    #[test]
    fn v2_fields_are_validated_with_the_reason() {
        let with = |extra: &str| {
            let api = if extra.contains(r#""api""#) { "" } else { r#","api":3"# };
            manifest(&format!(
                r#"{{"id":"com.example.p","name":"P","version":"1.0.0","entry":{{"wasm":"p.wasm"}},"permissions":["clipboard"]{api}{extra}}}"#
            ))
        };
        assert!(with("").is_ok());
        assert_eq!(with(r#","api":4"#), Err(ManifestError::Api(4)));
        assert_eq!(with(r#","api":2"#), Err(ManifestError::Old(2)));
        assert_eq!(
            manifest(r#"{"id":"com.example.p","name":"P","version":"1","api":3,"entry":{"wasm":"p.wasm"}}"#),
            Err(ManifestError::Version("1".into()))
        );
        assert_eq!(with(r#","apps":{"effectcraft":"newest"}"#), Err(ManifestError::AppRange { app: "effectcraft".into(), range: "newest".into() }));
        assert_eq!(with(r#","reasons":{"files.write":"Saves"}"#), Err(ManifestError::Reason(Permission::FilesWrite)));
        assert!(with(r#","reasons":{"clipboard":"Copies the colour"}"#).is_ok());
        for (field, value) in [("help", r#""../help.md""#), ("changes", r#""/etc/passwd""#), ("help", r#""docs//a.md""#)] {
            assert!(matches!(with(&format!(r#","{field}":{value}"#)), Err(ManifestError::BundlePath { .. })), "{field} {value}");
        }
        assert_eq!(
            with(r#","strings":{"de":"strings/../../de.json"}"#),
            Err(ManifestError::BundlePath { field: "strings", path: "strings/../../de.json".into() })
        );
        assert_eq!(
            with(r#","apps":{"effectcraft":"newest"}"#).unwrap_err().to_string(),
            "plugin.json apps.effectcraft `newest` is not a version range such as \">=0.9\" or \"^1.2\""
        );
    }
}
