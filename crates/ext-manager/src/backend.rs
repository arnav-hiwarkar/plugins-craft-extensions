use std::collections::BTreeMap;
use std::path::PathBuf;

/// Who vouches for a plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    Official,
    Verified,
    Community,
    Local,
}

/// One permission a plugin asks for, with the reason the author gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permission {
    pub id: String,
    pub reason: String,
}

impl Permission {
    /// The line the details and the permission sheet show: the author's reason, or the permission's built-in
    /// summary when the author gave none.
    pub fn text(&self) -> String {
        let reason = self.reason.trim();
        if !reason.is_empty() {
            return format!("{}: {reason}", self.id);
        }
        match craft_plugin::Permission::ALL.into_iter().find(|p| p.name() == self.id) {
            Some(known) => format!("{}: {}", self.id, known.summary()),
            None => self.id.clone(),
        }
    }
}

/// How far a revocation reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevocationKind {
    Warn,
    Block,
    Disable,
}

/// A signed-catalogue revocation for a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revocation {
    pub kind: RevocationKind,
    pub reason: String,
}

/// A release newer than the one offered that no app in scope can run, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub version: String,
    pub reason: String,
}

/// What both a catalogue listing and an installed plugin say about themselves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub tier: Tier,
    pub summary: String,
    pub permissions: Vec<Permission>,
    /// Whether `permissions` is the plugin's real list; false for a catalogue row whose release has not been read yet.
    pub permissions_known: bool,
    pub full_access: bool,
    pub apps: Vec<String>,
    pub revocation: Option<Revocation>,
    /// Why no app in scope can run `version`, for example "Needs EffectCraft 0.10 or later"; such a card is
    /// neither installed nor turned on.
    pub incompatible: Option<String>,
    /// The newest release, when it is newer than `version` and no app in scope can run it.
    pub held: Option<Held>,
    /// Why the catalogue's file for this plugin could not be read, so its releases are not known.
    pub fetch_problem: Option<String>,
}

/// The catalogue as the backend read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub cards: Vec<Card>,
    /// Seconds since the saved copy shown was signed, when the catalogue could not be reached just now.
    pub saved_age: Option<u64>,
}

/// The consent an app has given an installed plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEnable {
    pub app: String,
    pub version: String,
    pub granted: Vec<String>,
    pub full_access: bool,
}

/// What a fix button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    Update,
    Reinstall,
    Review,
    Disable,
    Uninstall,
    Restart,
}

/// A problem the store or runtime reported for an installed plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginProblem {
    pub app: Option<String>,
    pub message: String,
    pub fix: Fix,
}

/// An installed plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub card: Card,
    pub previous_version: Option<String>,
    pub update: Option<String>,
    pub settings_panel: Option<String>,
    /// The bundle digest of the installed files, when the backend knows it. Turning the plugin on with it
    /// refuses files that changed after the person saw the permission sheet.
    pub digest: Option<String>,
    /// The installation those files belong to, when the backend knows it. Turning the plugin on with it refuses
    /// a sheet shown before the plugin was removed and installed again.
    pub installation: Option<String>,
    pub enabled: Vec<AppEnable>,
    pub problems: Vec<PluginProblem>,
    /// App id to why that app cannot run the installed version; it cannot be turned on there.
    pub cannot_run: BTreeMap<String, String>,
}

/// Why the catalogue is not available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogueError {
    Offline,
    Failed(String),
}

/// Where an install comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Catalogue(String),
    File(PathBuf),
}

/// Which bundled text to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TextKind {
    Help,
    Changes,
}

/// The store, as the manager needs it. Calls are synchronous and may block, so a host runs them off the UI thread
/// or accepts the pause; the model only ever reaches a backend through `Job::execute`.
pub trait Backend {
    /// A number that changes whenever someone changes the store. A backend that cannot tell keeps it at 0.
    fn generation(&self) -> u64 {
        0
    }
    /// Every installed plugin, with revocations already applied to `card.revocation`, or why the store could not be
    /// read.
    fn installed(&mut self) -> Result<Vec<Plugin>, String>;
    /// The catalogue, or why it could not be read.
    fn catalogue(&mut self) -> Result<Listing, CatalogueError>;
    /// Installs without enabling anything; returns the plugin id.
    fn install(&mut self, source: Source) -> Result<String, String>;
    fn uninstall(&mut self, id: &str) -> Result<(), String>;
    /// Enables for one app with the granted permission ids; the plugin's newest version becomes that app's version.
    fn enable(&mut self, id: &str, app: &str, grants: &[String], full_access: bool) -> Result<(), String>;
    /// Like [`Backend::enable`], refusing when the plugin's files no longer have `digest`, the bundle digest
    /// shown when the person agreed. A backend without digests ignores it.
    fn enable_seen(&mut self, id: &str, app: &str, grants: &[String], full_access: bool, digest: Option<&str>) -> Result<(), String> {
        let _ = digest;
        self.enable(id, app, grants, full_access)
    }
    /// Like [`Backend::enable_seen`], also refusing when the plugin is no longer the `installation` shown.
    fn enable_shown(
        &mut self,
        id: &str,
        app: &str,
        grants: &[String],
        full_access: bool,
        digest: Option<&str>,
        installation: Option<&str>,
    ) -> Result<(), String> {
        let _ = installation;
        self.enable_seen(id, app, grants, full_access, digest)
    }
    fn disable(&mut self, id: &str, app: &str) -> Result<(), String>;
    /// Installs the newest release an app in scope can run. Apps whose consent covers it and that can run it move
    /// along; the others stay on their old version.
    fn update(&mut self, id: &str) -> Result<(), String>;
    /// Makes the previous version the current one.
    fn rollback(&mut self, id: &str) -> Result<(), String>;
    /// Reads the plugin's bundled help or changes text.
    fn text(&mut self, id: &str, kind: TextKind) -> Option<String>;
}
