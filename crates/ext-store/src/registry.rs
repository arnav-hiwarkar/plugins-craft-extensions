//! The installed plugins and per-app consents.
//!
//! Content: every installed release is an immutable folder `<plugins>/<id>/<digest>/` named by its bundle
//! digest, published by one rename from `<plugins>/.tmp/` before any metadata names it.
//!
//! Metadata: one file, `<suite>/store.json`, holds every plugin's current digest and recorded versions with
//! their origins, every app's consent and every quarantine. Every change takes the one store lock, reads the
//! file, changes it in memory and writes it back by one rename. Running apps hold a lease on every folder
//! they load; garbage collection, in the same locked change, deletes only folders that no consent and no
//! current version names and no lease holds.
//!
//! Invariants: an install enables nothing; approval is bound to the bundle digest; a version asking for
//! more permissions waits for consent again; a file never replaces a store install; a revoked plugin is
//! refused at install, enable and load.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use craft_plugin::{MANIFEST_FILE, Manifest, ManifestError, Permission, RunMode, native_target};

use craft_ext_core::catalogue::{Revocation, Severity, strongest};
use craft_ext_core::id::ExtensionId;
use craft_ext_core::version::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::compat::{App, Incompatible};
use crate::package::{self, PackageError};

pub const PLUGINS_DIR: &str = "plugins";
pub const APPS_DIR: &str = "apps";
/// The generation counter file older stores kept; the generation now lives in [`STORE_FILE`].
pub const GENERATION_FILE: &str = "generation";
/// `<suite>/store.json`: every installed release, every app's consent and every quarantine.
pub const STORE_FILE: &str = "store.json";
/// `<suite>/downloads/`: every release archive the manager downloaded, kept for rollback.
pub const DOWNLOADS_DIR: &str = "downloads";
/// `<suite>/catalogue/`: the verified catalogue cache.
pub const CATALOGUE_DIR: &str = "catalogue";
const STORE_LOCK: &str = "store.lock";
const STORE_CREATED: &str = "store.created";
const STORE_SCHEMA: u32 = 1;
const STORE_NEW: &str = "store.json.new";
const LEASES_DIR: &str = ".leases";
const TMP_DIR: &str = ".tmp";
const DATA_DIR: &str = ".data";
const RUNS_DIR: &str = ".runs";
const UNCLEAN_EXIT: &str = "the app closed unexpectedly while it ran unsandboxed";
const DIGEST_LEN: usize = 64;
const OLD_ORIGINS_DIR: &str = ".origins";
const OLD_ORIGIN_FILE: &str = ".origin.json";
const OLD_CURRENT_FILE: &str = ".current";
const OLD_INTENT_FILE: &str = ".intent.json";
const OLD_INSTALL_LOCK: &str = ".install.lock";
const OLD_STATE_FILE: &str = "state.json";
const OLD_STATE_LOCK: &str = "state.lock";
const OLD_SNAPSHOTS_DIR: &str = ".snapshots";
const OLD_CONVERTING_DIR: &str = ".convert-";
const OLD_UNPACKING_DIR: &str = ".unpacking";
const OLD_INSTALLING_DIR: &str = ".installing-";
const OLD_REPLACED_DIR: &str = ".replaced-";

/// The plugins folder that owns `data_folder` (the parent of `.data`).
pub fn install_root(data_folder: &Path) -> Option<&Path> {
    data_folder.file_name().is_some_and(|name| name == DATA_DIR).then(|| data_folder.parent()).flatten()
}

#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("this plugin has no build for {0}")]
    NoBuildForThisMachine(String),
    #[error("plugin `{0}` is not installed")]
    NotInstalled(String),
    #[error(transparent)]
    Package(#[from] PackageError),
    #[error("plugin `{0}` has no build for this machine, so it cannot run unsandboxed")]
    NoNativeBuild(String),
    #[error("the plugin's entry file {0} is missing")]
    MissingEntry(PathBuf),
    #[error("the plugin lists the LUT file {0}, but it is missing")]
    MissingLut(PathBuf),
    #[error("{0}")]
    Rejected(String),
    #[error(
        "plugin `{0}` version {1} is already approved with different files; give this build a new version number or remove the installed one first"
    )]
    VersionReused(String, String),
    #[error("plugin `{0}` was installed from the store; remove it before installing it from a file")]
    WouldReplaceStorePackage(String),
    #[error("plugin `{0}` cannot be used: {1}")]
    Refused(String, Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("it has not been approved yet")]
    NotApproved,
    #[error("it is turned off")]
    Disabled,
    #[error("it was turned off because {0}")]
    Quarantined(String),
    #[error("it asks for more permissions than you approved")]
    Wider,
    #[error("its files changed since you approved them ({0})")]
    Changed(String),
    #[error("{}", revoked_text(*.0))]
    Revoked(Severity),
    #[error("its id `{0}` cannot be checked against the store's withdrawals")]
    Unchecked(String),
    #[error("{0}")]
    Incompatible(Incompatible),
}

fn revoked_text(severity: Severity) -> &'static str {
    match severity {
        Severity::Advisory => "the store warns about it",
        Severity::BlockNew => "the store withdrew it, so it cannot be installed or turned on",
        Severity::Disable => "the store withdrew it and turned it off everywhere",
    }
}

/// Where an installed release came from, recorded in `store.json` in the same write that records the release.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    pub source: Source,
    /// The sha256 of the downloaded `.craftplugin` file, for a store install.
    #[serde(default)]
    pub archive_sha256: Option<String>,
    /// The catalogue vendor login, for a store install.
    #[serde(default)]
    pub vendor: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    File,
    Store,
}

impl Origin {
    pub fn file() -> Origin {
        Origin { source: Source::File, archive_sha256: None, vendor: None }
    }

    /// A release downloaded from the catalogue with this archive sha256, from this vendor.
    pub fn store(archive_sha256: &str, vendor: &str) -> Origin {
        Origin { source: Source::Store, archive_sha256: Some(archive_sha256.to_ascii_lowercase()), vendor: Some(vendor.to_string()) }
    }
}

/// A running app's claim on one digest folder: a locked file under `<digest>/.leases/`. Garbage
/// collection never removes a folder while a lease on it is held. Released on drop.
#[derive(Debug)]
pub struct Lease {
    path: PathBuf,
    _file: File,
}

impl PartialEq for Lease {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub mode: RunMode,
    protected_paths: Option<Vec<PathBuf>>,
    roots: Option<Roots>,
    quarantine: Option<Quarantine>,
    lease: Option<Arc<Lease>>,
    installation: Option<String>,
}

/// The folders a registry designates for a running bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    /// The plugins folder: the one protected folder a plugin's digest folder and data folder may sit inside.
    pub plugins: PathBuf,
}

impl Bundle {
    pub fn open(dir: &Path) -> Result<Bundle, BundleError> {
        let file = dir.join(MANIFEST_FILE);
        let text = std::fs::read_to_string(&file).map_err(|e| BundleError::Io(file, e))?;
        let manifest = Manifest::parse(&text)?;
        Ok(Bundle::new(dir, manifest))
    }

    fn new(dir: &Path, manifest: Manifest) -> Bundle {
        let mode = manifest.mode(false);
        Bundle { dir: dir.to_path_buf(), manifest, mode, protected_paths: None, roots: None, quarantine: None, lease: None, installation: None }
    }

    pub fn protected_paths(&self) -> Option<&[PathBuf]> {
        self.protected_paths.as_deref()
    }

    /// The registry-designated folders, for a bundle from [`Registry::running`].
    pub fn roots(&self) -> Option<&Roots> {
        self.roots.as_ref()
    }

    /// Whether this bundle carries a lease on its digest folder (from [`Registry::approved`]).
    pub fn leased(&self) -> bool {
        self.lease.is_some()
    }

    /// The installation this bundle was read from: a new one begins with every install after an uninstall.
    pub fn installation(&self) -> Option<&str> {
        self.installation.as_deref()
    }

    /// This bundle as the person was shown it, in `installation`; an approval of it is refused once the
    /// plugin was uninstalled and installed again.
    pub fn shown_in(mut self, installation: &str) -> Bundle {
        self.installation = Some(installation.to_string());
        self
    }

    /// The digest this bundle's folder is named by, for a folder in a registry.
    pub fn folder_digest(&self) -> Option<String> {
        self.dir.file_name().and_then(|name| name.to_str()).filter(|name| is_digest(name)).map(str::to_string)
    }

    /// Records a quarantine for exactly the digest this bundle was loaded from, in the app that loaded it.
    pub fn quarantine(&self, reason: &str) -> Result<(), BundleError> {
        let Some(approval) = &self.quarantine else { return Ok(()) };
        let mut registry = Registry::with(approval.paths.clone(), App::unversioned(&approval.paths.app));
        let (app, id, digest) = (&approval.paths.app, &approval.id, &approval.digest);
        registry.change(|_, store| {
            let recorded = store.plugins.get(id).is_some_and(|plugin| plugin.versions.contains_key(digest));
            let known = store.quarantined.iter().any(|q| &q.app == app && &q.id == id && &q.digest == digest);
            if recorded && !known {
                store.quarantined.push(Quarantined { app: app.clone(), id: id.clone(), digest: digest.clone(), reason: reason.to_owned() });
            }
            Ok(())
        })
    }

    pub fn manifest_of(source: &Path) -> Result<Manifest, BundleError> {
        if source.is_file() {
            return Ok(Manifest::parse(&package::manifest_text(source)?)?);
        }
        Bundle::open(source).map(|bundle| bundle.manifest)
    }

    pub fn with_mode(mut self, mode: RunMode) -> Bundle {
        self.mode = mode;
        self
    }

    /// The bundle digest: sha256 of the sorted file table (path, size and bytes of every file).
    /// Consent is bound to it. Not the archive sha256 the catalogue pins.
    pub fn digest(&self) -> Result<String, BundleError> {
        read_files(&self.dir, None).map(|(digest, _)| digest)
    }

    pub fn read(dir: &Path) -> Result<(Bundle, String), BundleError> {
        let (digest, text) = read_files(dir, Some(MANIFEST_FILE))?;
        let text = text.ok_or_else(|| BundleError::Io(dir.join(MANIFEST_FILE), std::io::ErrorKind::NotFound.into()))?;
        let text =
            String::from_utf8(text).map_err(|e| BundleError::Io(dir.join(MANIFEST_FILE), std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
        let manifest = Manifest::parse(&text)?;
        Ok((Bundle::new(dir, manifest), digest))
    }

    /// Copies the bundle into the new private folder `into` and returns the copy, only if the copy has
    /// `digest`; otherwise the copy is removed. For bundles outside a registry, whose folder may change.
    pub fn snapshot(&self, into: &Path, digest: &str) -> Result<Bundle, BundleError> {
        let io = |e| BundleError::Io(into.to_path_buf(), e);
        into.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| private_dir(into)).map_err(io)?;
        let copied = copy_dir(&self.dir, into).map_err(io).and_then(|()| Bundle::read(into));
        match copied {
            Ok((copy, found)) if found == digest => Ok(copy.with_mode(self.mode)),
            Ok((copy, found)) => {
                let _ = std::fs::remove_dir_all(into);
                let why = format!("approved {digest:.12}, found {} {found:.12}", copy.manifest.version);
                Err(BundleError::Refused(self.manifest.id.clone(), Refusal::Changed(why)))
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(into);
                Err(error)
            }
        }
    }

    /// The entry file's bytes, only if the bundle still has the digest it was started with.
    pub fn entry_if_unchanged(&self, digest: &str) -> Result<Vec<u8>, String> {
        let entry = self.manifest.entry_file(self.mode).ok_or_else(|| BundleError::NoBuildForThisMachine(native_target()).to_string())?;
        match read_files(&self.dir, Some(entry)).map_err(|e| e.to_string())? {
            (found, Some(bytes)) if found == digest => Ok(bytes),
            (_, Some(_)) => Err("the plugin's files changed since it was started; turn it off and on again".into()),
            (_, None) => Err(format!("{}: the entry file is missing", self.dir.join(entry).display())),
        }
    }

    fn has_file(&self, relative: &str) -> bool {
        let mut files = Vec::new();
        list_files(&self.dir, "", &mut files).is_ok() && files.iter().any(|file| file == relative)
    }

    pub fn entry_path(&self) -> Result<PathBuf, BundleError> {
        self.manifest.entry_file(self.mode).map(|file| self.dir.join(file)).ok_or_else(|| BundleError::NoBuildForThisMachine(native_target()))
    }
}

/// One app's consent for one plugin. `quarantined` is filled from the store's quarantine records for the
/// approved digest; it is never written as part of the consent.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Consent {
    pub enabled: bool,
    #[serde(default)]
    pub granted: BTreeSet<Permission>,
    #[serde(default)]
    pub unsandboxed: Option<String>,
    pub approved: Option<Approved>,
    #[serde(default, skip_serializing)]
    pub quarantined: Option<String>,
}

impl Consent {
    /// Whether this consent already allows `manifest`: every permission granted, and full access chosen
    /// when the plugin has only a native build.
    pub fn covers(&self, manifest: &Manifest) -> bool {
        manifest.permissions.is_subset(&self.granted) && (!needs_native(manifest) || self.unsandboxed.is_some())
    }
}

fn needs_native(manifest: &Manifest) -> bool {
    !manifest.has_wasm() && !manifest.is_data_only()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Approved {
    pub version: String,
    pub digest: String,
}

pub struct ApprovedBundle {
    pub grants: BTreeSet<Permission>,
    pub digest: String,
    pub bundle: Bundle,
}

type Consents = BTreeMap<String, Consent>;

/// Everything `store.json` holds. `schema` is required, so an empty object is not a store.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Store {
    schema: u32,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    plugins: BTreeMap<String, Installed>,
    #[serde(default)]
    apps: BTreeMap<String, Consents>,
    #[serde(default)]
    quarantined: Vec<Quarantined>,
    /// Run markers already turned into quarantines, as `<app>/<file name>`, so a marker left by a crash
    /// after the commit is not counted twice.
    #[serde(default)]
    consumed: BTreeSet<String>,
    /// Each app's version and plugin API as it last told the store, so a change made by another app or the
    /// launcher never moves it onto a release it cannot run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    seen: BTreeMap<String, App>,
}

/// One installed plugin: the digest the store offers and every recorded release.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Installed {
    installation: String,
    current: String,
    #[serde(default)]
    versions: BTreeMap<String, Release>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Release {
    version: String,
    #[serde(default)]
    origins: Vec<Origin>,
}

impl Release {
    fn record(&mut self, origins: &[Origin]) {
        for origin in origins {
            if !self.origins.contains(origin) {
                self.origins.push(origin.clone());
            }
        }
    }
}

/// A quarantine of one app's approval of one digest.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Quarantined {
    app: String,
    id: String,
    digest: String,
    reason: String,
}

impl Store {
    fn fresh() -> Store {
        Store {
            schema: STORE_SCHEMA,
            generation: 0,
            plugins: BTreeMap::new(),
            apps: BTreeMap::new(),
            quarantined: Vec::new(),
            consumed: BTreeSet::new(),
            seen: BTreeMap::new(),
        }
    }

    fn consents(&self, app: &str) -> Consents {
        let mut consents = self.apps.get(app).cloned().unwrap_or_default();
        for (id, consent) in &mut consents {
            let digest = consent.approved.as_ref().map(|approved| approved.digest.as_str());
            consent.quarantined =
                self.quarantined.iter().find(|q| q.app == app && &q.id == id && Some(q.digest.as_str()) == digest).map(|q| q.reason.clone());
        }
        consents
    }

    fn origins(&self, id: &str, digest: &str) -> Vec<Origin> {
        self.plugins.get(id).and_then(|plugin| plugin.versions.get(digest)).map(|release| release.origins.clone()).unwrap_or_default()
    }

    /// Per plugin id, every digest the current version or any consent names.
    fn named(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut named: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (id, plugin) in &self.plugins {
            named.entry(id).or_default().insert(&plugin.current);
        }
        for consents in self.apps.values() {
            for (id, consent) in consents {
                if let Some(approved) = &consent.approved {
                    named.entry(id).or_default().insert(&approved.digest);
                }
            }
        }
        named
    }
}

/// Where a registry keeps its files and which app it speaks for.
#[derive(Debug, Clone, PartialEq)]
struct Paths {
    root: PathBuf,
    meta: PathBuf,
    app: String,
    apps: Option<PathBuf>,
    runs: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
struct Quarantine {
    paths: Paths,
    id: String,
    digest: String,
}

/// What a run marker records: each unsandboxed plugin with the digest it was approved at.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Run {
    Digests(BTreeMap<String, String>),
    Ids(Vec<String>),
}

/// Refuses an update of `manifest` unless the plugin is still in `installation` and `manifest` is newer than
/// the current release.
fn refuse_stale_update(store: &Store, manifest: &Manifest, installation: &str) -> Result<(), BundleError> {
    let id = &manifest.id;
    let plugin = store.plugins.get(id).filter(|plugin| plugin.installation == installation);
    let Some(plugin) = plugin else { return Err(BundleError::NotInstalled(id.clone())) };
    let current = plugin.versions.get(&plugin.current).map(|release| release.version.as_str()).unwrap_or_default();
    let newer = match (Version::parse(&manifest.version), Version::parse(current)) {
        (Ok(new), Ok(have)) => new > have,
        _ => false,
    };
    if newer {
        return Ok(());
    }
    let why = format!("{current} is already installed, so {} is not an update", manifest.version);
    Err(BundleError::Refused(id.clone(), Refusal::Changed(why)))
}

/// What an install commits besides the new release.
enum Commit<'a> {
    Install,
    Rebind,
    Update { installation: &'a str },
}

enum ApprovalChoice {
    Keep,
    Choose(bool),
    Import(Option<RunMode>),
}

/// The installed plugins and one app's consents.
pub struct Registry {
    paths: Paths,
    app: App,
    known: Vec<App>,
    consents: Consents,
    revocations: Vec<Revocation>,
    run: Option<(PathBuf, File)>,
}

impl Registry {
    /// A single-app plugin folder: bundles, `store.json` and its lock all in `root`.
    /// It knows no app version, so it refuses every release that names app versions.
    pub fn open(root: &Path) -> Registry {
        let paths = Paths { root: root.to_path_buf(), meta: root.to_path_buf(), app: String::new(), apps: None, runs: root.join(RUNS_DIR) };
        Registry::with(paths, App::unversioned(""))
    }

    /// The suite store as app `app_id`: bundles in `<suite>/plugins/<id>/<digest>/`, metadata in
    /// `<suite>/store.json`, this app's run markers in `<suite>/apps/<app_id>/.runs/`. It knows no app version,
    /// so install, update, approval and loading refuse every release that names app versions; apps use
    /// [`Registry::for_app_at`].
    pub fn for_app(suite_root: &Path, app_id: &str) -> Registry {
        Registry::in_suite(suite_root, App::unversioned(app_id))
    }

    /// Like [`Registry::for_app`] for `app` at its version: install, update, approval and loading refuse a
    /// release it cannot run, and the store remembers the version so other apps' changes never move it onto one.
    pub fn for_app_at(suite_root: &Path, app: &App) -> Registry {
        Registry::in_suite(suite_root, app.clone())
    }

    fn in_suite(suite_root: &Path, app: App) -> Registry {
        let app_id = app.id.clone();
        let apps = suite_root.join(APPS_DIR);
        let paths = Paths {
            root: suite_root.join(PLUGINS_DIR),
            meta: suite_root.to_path_buf(),
            app: app_id.to_string(),
            runs: apps.join(&app_id).join(RUNS_DIR),
            apps: Some(apps),
        };
        Registry::with(paths, app)
    }

    /// Tells the store the versions of other apps the caller knows (the launcher knows them all), so an
    /// install made here is refused only when none of them can run it, and an update moves only the apps that can.
    pub fn know_apps(&mut self, apps: &[App]) {
        self.known = apps.to_vec();
    }

    fn with(paths: Paths, app: App) -> Registry {
        let mut registry = Registry { paths, app, known: Vec::new(), consents: Consents::new(), revocations: Vec::new(), run: None };
        if registry.needs_tidy() {
            let _ = registry.lock(false);
        }
        registry.consents = registry.snapshot().consents(&registry.paths.app);
        registry
    }

    fn store_file(&self) -> PathBuf {
        self.paths.meta.join(STORE_FILE)
    }

    fn needs_tidy(&self) -> bool {
        let tmp = std::fs::read_dir(self.paths.root.join(TMP_DIR)).is_ok_and(|mut inside| inside.next().is_some());
        let leftovers = self.entries().iter().any(|(name, _)| [OLD_UNPACKING_DIR, OLD_INSTALLING_DIR].iter().any(|prefix| name.starts_with(prefix)));
        tmp || leftovers || self.must_convert()
    }

    fn created(&self) -> bool {
        self.paths.meta.join(STORE_CREATED).exists() || self.store_file().exists()
    }

    /// Conversion runs only for a store never created, and only on positive evidence of an older layout:
    /// a per-app `state.json`, a `<plugins>/<id>/.current`, a mutable `<plugins>/<id>/plugin.json` or the
    /// folders an interrupted old install or conversion left. Bare digest folders are never evidence.
    fn must_convert(&self) -> bool {
        if self.created() {
            return false;
        }
        let content = self.entries().iter().any(|(name, path)| {
            let marked = |file: &str| !name.starts_with('.') && path.join(file).is_file();
            marked(MANIFEST_FILE)
                || marked(OLD_CURRENT_FILE)
                || name == OLD_ORIGINS_DIR
                || name.starts_with(OLD_CONVERTING_DIR)
                || name.starts_with(OLD_REPLACED_DIR)
        });
        content || !self.old_states().is_empty()
    }

    /// The folder that holds the plugin bundles.
    pub fn root(&self) -> &Path {
        &self.paths.root
    }

    /// The store, validated. A missing `store.json` is an empty store only while no store was ever created
    /// here; any other missing, unreadable or invalid file is an error that blocks writes and collection.
    fn read_store(&self) -> Result<Store, BundleError> {
        let file = self.store_file();
        let invalid = |why: String| BundleError::Io(file.clone(), std::io::Error::new(std::io::ErrorKind::InvalidData, why));
        match std::fs::read(&file) {
            Ok(bytes) => {
                let store: Store = serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
                if store.schema != STORE_SCHEMA {
                    return Err(invalid(format!("store schema {} is not {STORE_SCHEMA}", store.schema)));
                }
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !self.paths.meta.join(STORE_CREATED).exists() => Ok(Store::fresh()),
            Err(e) => Err(BundleError::Io(file, e)),
        }
    }

    fn snapshot(&self) -> Store {
        self.read_store().unwrap_or_else(|_| Store::fresh())
    }

    /// Records durably that a store exists here, so a later missing `store.json` is never taken for a new one.
    fn mark_created(&self) -> Result<(), BundleError> {
        let marker = self.paths.meta.join(STORE_CREATED);
        if marker.exists() {
            return Ok(());
        }
        File::create(&marker).and_then(|file| file.sync_all()).and_then(|()| sync_dir(&self.paths.meta)).map_err(|e| BundleError::Io(marker, e))
    }

    fn write_store(&self, store: &Store) -> Result<(), BundleError> {
        let meta = &self.paths.meta;
        let staging = meta.join(STORE_NEW);
        let bytes = serde_json::to_vec_pretty(store).unwrap_or_default();
        File::create(&staging)
            .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
            .and_then(|()| std::fs::rename(&staging, self.store_file()))
            .and_then(|()| sync_dir(meta))
            .map_err(|e| BundleError::Io(self.store_file(), e))
    }

    /// Grows on every change by any app sharing the store.
    pub fn generation(&self) -> u64 {
        self.snapshot().generation
    }

    /// The one store lock. Exclusive for every change, shared for a load; taking it exclusively first deletes
    /// `.tmp/` leftovers and converts an old layout.
    fn lock(&self, shared: bool) -> Result<File, BundleError> {
        let lock = self.paths.meta.join(STORE_LOCK);
        let held = std::fs::create_dir_all(&self.paths.meta)
            .and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock))
            .and_then(|held| (if shared { held.lock_shared() } else { held.lock() }).map(|()| held))
            .map_err(|e| BundleError::Io(lock, e))?;
        if !shared {
            self.tidy()?;
        }
        Ok(held)
    }

    /// One locked change: read `store.json`, apply `change`, collect garbage, write it back by one rename.
    /// Nothing is written when `change` fails or the file cannot be read. A new store is first written empty,
    /// so a crash during the first install never leaves folders without a store.
    fn change<T>(&mut self, change: impl FnOnce(&Self, &mut Store) -> Result<T, BundleError>) -> Result<T, BundleError> {
        let held = self.lock(false)?;
        let mut store = self.read_store()?;
        if !self.store_file().exists() {
            self.write_store(&store)?;
        }
        self.mark_created()?;
        let result = change(self, &mut store)?;
        if self.app.is_versioned() && !self.app.id.is_empty() {
            store.seen.insert(self.app.id.clone(), self.app.clone());
        }
        let doomed = self.doomed(&mut store);
        if doomed.is_some() {
            let Store { plugins, quarantined, .. } = &mut store;
            quarantined.retain(|q| plugins.get(&q.id).is_some_and(|plugin| plugin.versions.contains_key(&q.digest)));
        }
        store.generation = store.generation.saturating_add(1);
        self.write_store(&store)?;
        for folder in doomed.unwrap_or_default() {
            self.discard(&folder);
            if let Some(dir) = folder.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
        self.consents = store.consents(&self.paths.app);
        drop(held);
        Ok(result)
    }

    /// The digest folders to delete: named by no consent and no current version, and leased by nobody.
    /// Their records leave `store` before the write, so no metadata names a deleted folder. Every lease of
    /// every folder, named or not, is read first; nothing is deleted when any of them cannot be read.
    fn doomed(&self, store: &mut Store) -> Option<Vec<PathBuf>> {
        let named = store.named();
        let mut doomed = Vec::new();
        for (id, dir) in self.entries().into_iter().filter(|(name, path)| !name.starts_with('.') && path.is_dir()) {
            for digest in digest_folders(&dir) {
                let folder = dir.join(&digest);
                let held = leased(&folder)?;
                let kept = named.get(id.as_str()).is_some_and(|digests| digests.contains(digest.as_str()));
                if !kept && !held {
                    doomed.push((id.clone(), digest, folder));
                }
            }
        }
        for (id, digest, _) in &doomed {
            if let Some(plugin) = store.plugins.get_mut(id) {
                plugin.versions.remove(digest);
            }
        }
        Some(doomed.into_iter().map(|(_, _, folder)| folder).collect())
    }

    fn entries(&self) -> Vec<(String, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(&self.paths.root) else { return Vec::new() };
        let mut found: Vec<(String, PathBuf)> = entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                Some((entry.file_name().into_string().ok()?, entry.path()))
            })
            .collect();
        found.sort();
        found
    }

    fn tidy(&self) -> Result<(), BundleError> {
        if let Ok(entries) = std::fs::read_dir(self.paths.root.join(TMP_DIR)) {
            for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
                let _ = remove_any(&path);
            }
        }
        let _ = std::fs::remove_dir(self.paths.root.join(TMP_DIR));
        for (name, path) in self.entries() {
            if [OLD_UNPACKING_DIR, OLD_INSTALLING_DIR].iter().any(|prefix| name.starts_with(prefix)) {
                let _ = remove_any(&path);
            }
        }
        if self.must_convert() { self.convert() } else { Ok(()) }
    }

    /// The state files of the layouts before `store.json`, with their app ids.
    fn old_states(&self) -> Vec<(String, PathBuf)> {
        self.try_old_states().unwrap_or_default()
    }

    fn try_old_states(&self) -> Result<Vec<(String, PathBuf)>, BundleError> {
        let dirs = match &self.paths.apps {
            Some(apps) => listing(apps)?,
            None => vec![(String::new(), self.paths.meta.clone())],
        };
        Ok(dirs.into_iter().filter(|(_, dir)| dir.join(OLD_STATE_FILE).is_file()).collect())
    }

    /// Converts the mutable `<plugins>/<id>/` layout and the per-app `state.json`, `.current` and `.origin.json`
    /// layout into digest folders and `store.json`. Legacy bundles are copied, never moved: each copy is
    /// published like an install (an identical digest folder is reused), `store.json` is written last, and
    /// legacy files are deleted only after it is. Any failure, including a folder that cannot be listed,
    /// commits nothing and leaves the legacy layout as it was, so a rerun starts over from the same files.
    fn convert(&self) -> Result<(), BundleError> {
        let entries = listing(&self.paths.root)?;
        let mut sources: BTreeMap<String, (u8, PathBuf)> = BTreeMap::new();
        let mut retired = Vec::new();
        for (name, path) in &entries {
            let rank = if !name.starts_with('.') && path.join(MANIFEST_FILE).is_file() {
                0
            } else if name.starts_with(OLD_CONVERTING_DIR) {
                1
            } else if name.starts_with(OLD_REPLACED_DIR) {
                2
            } else {
                continue;
            };
            if rank > 0 {
                retired.push(path.clone());
            }
            let id = Bundle::open(path)?.manifest.id;
            let source = sources.entry(id).or_insert((rank, path.clone()));
            if rank < source.0 {
                *source = (rank, path.clone());
            }
        }
        let mut converted = BTreeMap::new();
        for (id, (_, source)) in &sources {
            converted.insert(id.clone(), self.copy_legacy(id, source)?);
        }
        let mut store = Store::fresh();
        store.generation = read_number(&self.paths.meta.join(GENERATION_FILE)).saturating_add(1);
        for (id, dir) in entries.iter().filter(|(name, path)| !name.starts_with('.') && path.join(OLD_CURRENT_FILE).is_file()) {
            let mut versions = BTreeMap::new();
            for digest in try_digest_folders(dir)? {
                let folder = dir.join(&digest);
                let bundle = Bundle::open(&folder)?;
                if &bundle.manifest.id == id {
                    versions.insert(digest, Release { version: bundle.manifest.version, origins: old_origins(&folder)? });
                }
            }
            let file = dir.join(OLD_CURRENT_FILE);
            let named = std::fs::read_to_string(&file).map_err(|e| BundleError::Io(file, e))?.trim().to_string();
            let newest = || {
                versions
                    .iter()
                    .max_by_key(|(digest, release)| (Version::parse(&release.version).ok(), modified(&dir.join(digest))))
                    .map(|(digest, _)| digest.clone())
            };
            if let Some(current) = Some(named).filter(|digest| versions.contains_key(digest)).or_else(newest) {
                store.plugins.insert(id.clone(), Installed { installation: new_installation(), current, versions });
            }
        }
        for (id, (digest, release)) in converted {
            let plugin = store.plugins.entry(id).or_insert_with(|| Installed {
                installation: new_installation(),
                current: digest.clone(),
                versions: BTreeMap::new(),
            });
            plugin.versions.insert(digest.clone(), release);
            plugin.current = digest;
        }
        let states = self.try_old_states()?;
        for (app, dir) in &states {
            let file = dir.join(OLD_STATE_FILE);
            let bytes = std::fs::read(&file).map_err(|e| BundleError::Io(file.clone(), e))?;
            let consents: Consents =
                serde_json::from_slice(&bytes).map_err(|e| BundleError::Io(file, std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
            for (id, mut consent) in consents.into_iter().filter(|(id, _)| store.plugins.contains_key(id)) {
                if let (Some(reason), Some(approved)) = (consent.quarantined.take(), &consent.approved) {
                    store.quarantined.push(Quarantined { app: app.clone(), id: id.clone(), digest: approved.digest.clone(), reason });
                }
                store.apps.entry(app.clone()).or_default().insert(id, consent);
            }
        }
        self.write_store(&store)?;
        self.mark_created()?;
        for (rank, source) in sources.values() {
            if *rank == 0 {
                for (name, path) in listing(source).unwrap_or_default() {
                    if !(is_digest(&name) && path.is_dir()) {
                        let _ = remove_any(&path);
                    }
                }
            }
        }
        for path in retired {
            self.discard(&path);
        }
        for (name, dir) in &entries {
            if !name.starts_with('.') {
                for old in [OLD_CURRENT_FILE, OLD_INTENT_FILE] {
                    let _ = std::fs::remove_file(dir.join(old));
                    let _ = std::fs::remove_file(dir.join(format!("{old}.new")));
                }
            }
        }
        let _ = std::fs::remove_dir_all(self.paths.root.join(OLD_ORIGINS_DIR));
        let _ = std::fs::remove_file(self.paths.root.join(OLD_INSTALL_LOCK));
        for name in [GENERATION_FILE, "generation.lock", "generation.new"] {
            let _ = std::fs::remove_file(self.paths.meta.join(name));
        }
        for (_, dir) in states {
            for name in [OLD_STATE_FILE, OLD_STATE_LOCK, "state.json.new"] {
                let _ = std::fs::remove_file(dir.join(name));
            }
            let _ = std::fs::remove_dir_all(dir.join(OLD_SNAPSHOTS_DIR));
        }
        Ok(())
    }

    /// Copies the legacy bundle `source` of `id` into `.tmp/`, without the digest folders an earlier run may have
    /// published inside it, hashes the copy and publishes it as `<id>/<digest>/` unless an identical folder is
    /// already there. Returns the digest and the release with the legacy origins.
    fn copy_legacy(&self, id: &str, source: &Path) -> Result<(String, Release), BundleError> {
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |e| BundleError::Io(path, e)
        };
        let tmp = self.paths.root.join(TMP_DIR);
        let staging = tmp.join(unique());
        let published = (|| {
            std::fs::create_dir_all(&tmp).map_err(io(&tmp))?;
            copy_bundle_files(source, &staging).map_err(io(source))?;
            std::fs::create_dir(staging.join(LEASES_DIR)).and_then(|()| sync_tree(&staging)).map_err(io(&staging))?;
            let (bundle, digest) = Bundle::read(&staging)?;
            if bundle.manifest.id != id {
                return Err(BundleError::Rejected(format!("{} holds plugin {}, not {id}", source.display(), bundle.manifest.id)));
            }
            let target = self.folder(id, &digest);
            if target.exists() {
                if !Bundle::read(&target).is_ok_and(|(_, found)| found == digest) {
                    return Err(BundleError::Refused(id.to_string(), Refusal::Changed(format!("{} is damaged", target.display()))));
                }
                remove_any(&staging).map_err(io(&staging))?;
            } else {
                self.publish_folder(&staging, &target).map_err(io(&target))?;
            }
            let legacy = self.paths.root.join(OLD_ORIGINS_DIR).join(format!("{id}.json"));
            let origins = if source.join(OLD_ORIGIN_FILE).is_file() || !legacy.is_file() { old_origins(source)? } else { old_origins_file(&legacy)? };
            Ok((digest, Release { version: bundle.manifest.version, origins }))
        })();
        if published.is_err() {
            let _ = remove_any(&staging);
        }
        let _ = std::fs::remove_dir(&tmp);
        published
    }

    /// Publishes the synced folder `staging` as `target` by one rename, creating and syncing `<id>/` first,
    /// then syncs both parents.
    fn publish_folder(&self, staging: &Path, target: &Path) -> std::io::Result<()> {
        let dir = target.parent().unwrap_or(&self.paths.root);
        if !dir.is_dir() {
            std::fs::create_dir_all(dir)?;
            sync_dir(&self.paths.root)?;
        }
        std::fs::rename(staging, target)?;
        sync_dir(dir)?;
        sync_dir(staging.parent().unwrap_or(&self.paths.root))
    }

    /// Moves `path` into `.tmp/` and deletes it there, so a half-deleted folder never keeps its name.
    fn discard(&self, path: &Path) {
        let tmp = self.paths.root.join(TMP_DIR);
        let gone = tmp.join(unique());
        if std::fs::create_dir_all(&tmp).and_then(|()| std::fs::rename(path, &gone)).is_ok() {
            let _ = remove_any(&gone);
        }
        let _ = std::fs::remove_dir(&tmp);
    }

    /// Files and folders a plugin must never reach as user files: `store.json`, its lock and staging file,
    /// every app's folder, the suite's downloads and catalogue cache, and the whole plugins folder, which
    /// holds every digest folder, lease, temporary folder and data folder, including ones created later.
    /// A plugin reaches its own data folder only through its data root, and a sandbox lets it through by
    /// skipping the protected folders that contain that data folder.
    pub fn protected_paths(&self, _id: &str) -> Vec<PathBuf> {
        let meta = &self.paths.meta;
        let mut paths = match &self.paths.apps {
            Some(apps) => vec![apps.clone(), meta.join(DOWNLOADS_DIR), meta.join(CATALOGUE_DIR)],
            None => vec![self.paths.runs.clone(), meta.join(OLD_STATE_FILE)],
        };
        paths.extend([STORE_FILE, STORE_LOCK, STORE_NEW, STORE_CREATED, GENERATION_FILE].iter().map(|name| meta.join(name)));
        paths.push(self.paths.root.clone());
        paths.sort();
        paths.dedup();
        paths
    }

    /// The origin of the current version of `id`: its store origin when it has one.
    pub fn origin(&self, id: &str) -> Option<Origin> {
        let origins = self.origins(id);
        origins.iter().find(|origin| origin.source == Source::Store).or(origins.first()).cloned()
    }

    /// Every origin the current version of `id` was installed from: the same bytes can come from a file
    /// and from the store.
    pub fn origins(&self, id: &str) -> Vec<Origin> {
        let store = self.snapshot();
        store.plugins.get(id).map(|plugin| store.origins(id, &plugin.current)).unwrap_or_default()
    }

    /// Uses these revocations (from the verified catalogue cache) at install, enable and load.
    pub fn set_revocations(&mut self, revocations: Vec<Revocation>) {
        self.revocations = revocations;
    }

    /// The strongest revocation for this installed or incoming manifest, with the current version's origins.
    pub fn revocation(&self, manifest: &Manifest) -> Option<&Revocation> {
        self.revocation_with(manifest, &self.origins(&manifest.id))
    }

    /// The strongest revocation for this installed bundle, with the origins recorded for its digest.
    pub fn revocation_of(&self, bundle: &Bundle) -> Option<&Revocation> {
        let origins = bundle.folder_digest().map(|digest| self.snapshot().origins(&bundle.manifest.id, &digest)).unwrap_or_default();
        self.revocation_with(&bundle.manifest, &origins)
    }

    /// The strongest revocation matching any of `origins` (a file install when there are none).
    fn revocation_with(&self, manifest: &Manifest, origins: &[Origin]) -> Option<&Revocation> {
        let file = [Origin::file()];
        let origins = if origins.is_empty() { &file[..] } else { origins };
        origins.iter().filter_map(|origin| self.revocation_for(manifest, origin)).max_by_key(|r| r.severity)
    }

    /// A version that does not parse matches every version range.
    fn revocation_for(&self, manifest: &Manifest, origin: &Origin) -> Option<&Revocation> {
        let id = ExtensionId::new(&manifest.id).ok()?;
        let (sha, vendor) = (origin.archive_sha256.as_deref(), origin.vendor.as_deref());
        match Version::parse(&manifest.version) {
            Ok(version) => strongest(&self.revocations, &id, version, sha, vendor),
            Err(_) => self
                .revocations
                .iter()
                .filter(|r| Revocation { versions: None, ..(*r).clone() }.matches(&id, Version::new(0, 0, 0), sha, vendor))
                .max_by_key(|r| r.severity),
        }
    }

    fn refuse_revoked(&self, manifest: &Manifest, origins: &[Origin], from: Severity) -> Result<(), Refusal> {
        if ExtensionId::new(&manifest.id).is_err() {
            return Err(Refusal::Unchecked(manifest.id.clone()));
        }
        match self.revocation_with(manifest, origins) {
            Some(r) if r.severity >= from => Err(Refusal::Revoked(r.severity)),
            _ => Ok(()),
        }
    }

    /// App `app` as this registry knows it: itself (never what another process recorded for it), an app the
    /// caller named, or the version it last recorded.
    fn target(&self, store: &Store, app: &str) -> Option<App> {
        if app == self.app.id {
            return Some(self.app.clone());
        }
        self.known.iter().find(|known| known.id == app).cloned().or_else(|| store.seen.get(app).cloned())
    }

    /// Whether `app` runs `manifest`: `Ok(true)` when it does, `Ok(false)` when the manifest names app versions
    /// and the app's version is not known, and why when it cannot.
    fn fits(&self, store: &Store, app: &str, manifest: &Manifest) -> Result<bool, Incompatible> {
        match self.target(store, app).unwrap_or_else(|| App::unversioned(app)).runs(manifest) {
            Ok(()) => Ok(true),
            Err(Incompatible::Unversioned { .. }) => Ok(false),
            Err(why) => Err(why),
        }
    }

    /// Refuses `manifest` when this registry knows the apps it installs for and none of them can run it.
    fn refuse_unrunnable(&self, manifest: &Manifest) -> Result<(), Refusal> {
        let mut reasons = std::iter::once(&self.app).chain(&self.known).map(|app| app.runs(manifest));
        match reasons.next() {
            Some(Err(first)) if reasons.all(|r| r.is_err()) => Err(Refusal::Incompatible(first)),
            _ => Ok(()),
        }
    }

    fn folder(&self, id: &str, digest: &str) -> PathBuf {
        self.paths.root.join(id).join(digest)
    }

    /// The version of `id` the store offers: the one installed last, or the one a rollback chose.
    pub fn current(&self, id: &str) -> Option<Bundle> {
        let store = self.snapshot();
        let plugin = store.plugins.get(id)?;
        Bundle::open(&self.folder(id, &plugin.current)).ok().map(|bundle| bundle.shown_in(&plugin.installation))
    }

    /// Every recorded version of `id`, oldest first.
    pub fn versions(&self, id: &str) -> Vec<Bundle> {
        let store = self.snapshot();
        let Some(plugin) = store.plugins.get(id) else { return Vec::new() };
        let mut found: Vec<(Option<Version>, SystemTime, Bundle)> = plugin
            .versions
            .keys()
            .filter_map(|digest| Bundle::open(&self.folder(id, digest)).ok())
            .map(|bundle| bundle.shown_in(&plugin.installation))
            .map(|bundle| (Version::parse(&bundle.manifest.version).ok(), modified(&bundle.dir), bundle))
            .collect();
        found.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        found.into_iter().map(|(_, _, bundle)| bundle).collect()
    }

    /// The recorded version of `id` with this bundle digest.
    pub fn version(&self, id: &str, digest: &str) -> Result<Bundle, BundleError> {
        let store = self.snapshot();
        let plugin = store.plugins.get(id).filter(|plugin| is_digest(digest) && plugin.versions.contains_key(digest));
        let Some(plugin) = plugin else { return Err(BundleError::NotInstalled(id.to_string())) };
        Bundle::open(&self.folder(id, digest))
            .map(|bundle| bundle.shown_in(&plugin.installation))
            .map_err(|_| BundleError::NotInstalled(id.to_string()))
    }

    fn loaded_in(&self, store: &Store, id: &str) -> Option<Bundle> {
        let plugin = store.plugins.get(id)?;
        let approved = store.apps.get(&self.paths.app).and_then(|consents| consents.get(id)).and_then(|consent| consent.approved.as_ref());
        let approved = approved.map(|approved| approved.digest.as_str()).filter(|digest| is_digest(digest) && self.folder(id, digest).is_dir());
        Bundle::open(&self.folder(id, approved.unwrap_or(&plugin.current))).ok().map(|bundle| bundle.shown_in(&plugin.installation))
    }

    /// The version of `id` this app loads: the one it approved while that is installed, otherwise the
    /// current one.
    pub fn bundle(&self, id: &str) -> Option<Bundle> {
        self.loaded_in(&self.snapshot(), id)
    }

    /// The current version of `id`, when this app approved another one, its consent does not cover the current
    /// one and it is not known to be unable to run it: an update waiting for this app's approval.
    pub fn pending(&self, id: &str) -> Option<Bundle> {
        let store = self.snapshot();
        let consents = store.consents(&self.paths.app);
        let consent = consents.get(id)?;
        let approved = consent.approved.as_ref()?;
        let plugin = store.plugins.get(id)?;
        let current = Bundle::open(&self.folder(id, &plugin.current)).ok()?.shown_in(&plugin.installation);
        self.fits(&store, &self.paths.app, &current.manifest).ok()?;
        (current.folder_digest().as_deref() != Some(approved.digest.as_str()) && !consent.covers(&current.manifest)).then_some(current)
    }

    /// One bundle per installed plugin, the version this app loads (see [`Registry::bundle`]), sorted by id.
    /// An unreadable store lists nothing; [`Registry::try_bundles`] tells it apart from an empty one.
    pub fn bundles(&self) -> Vec<Result<Bundle, BundleError>> {
        self.try_bundles().unwrap_or_default()
    }

    /// Like [`Registry::bundles`], but a missing, unreadable or invalid `store.json` is an error, never an
    /// empty list.
    pub fn try_bundles(&self) -> Result<Vec<Result<Bundle, BundleError>>, BundleError> {
        let store = self.read_store()?;
        Ok(store.plugins.keys().map(|id| self.loaded_in(&store, id).ok_or_else(|| BundleError::NotInstalled(id.clone()))).collect())
    }

    pub fn consent(&self, id: &str) -> Option<&Consent> {
        self.consents.get(id)
    }

    pub fn mode(&self, manifest: &Manifest) -> RunMode {
        let chosen = self.consents.get(&manifest.id).is_some_and(|consent| consent.unsandboxed.as_ref() == Some(&manifest.version));
        manifest.mode(chosen)
    }

    pub fn grants(&self, bundle: &Bundle) -> Result<BTreeSet<Permission>, Refusal> {
        self.approved(bundle).map(|approved| approved.grants)
    }

    /// The load check: approved in this app, enabled, not quarantined or revoked, still installed, and
    /// `bundle` is the digest folder this app approved with its files unchanged. The consent is read fresh
    /// from `store.json` under the store lock, and the lease is taken under the same lock. The returned
    /// bundle holds that lease for as long as it or any clone lives.
    pub fn approved(&self, bundle: &Bundle) -> Result<ApprovedBundle, Refusal> {
        let id = &bundle.manifest.id;
        let unreadable = |e: BundleError| Refusal::Changed(e.to_string());
        let held = self.lock(true).map_err(unreadable)?;
        let store = self.read_store().map_err(unreadable)?;
        let shown = bundle.folder_digest().map(|digest| store.origins(id, &digest)).unwrap_or_default();
        self.refuse_revoked(&bundle.manifest, &shown, Severity::Disable)?;
        let consents = store.consents(&self.paths.app);
        let consent = consents.get(id).ok_or(Refusal::NotApproved)?;
        if let Some(reason) = &consent.quarantined {
            return Err(Refusal::Quarantined(reason.clone()));
        }
        if !consent.enabled {
            return Err(Refusal::Disabled);
        }
        let approved = consent.approved.as_ref().ok_or_else(|| Refusal::Changed("approved before files were recorded".into()))?;
        let changed = |version: &str, found: &str| {
            Refusal::Changed(format!("approved {} {:.12}, found {version} {found:.12}", approved.version, approved.digest))
        };
        let dir = self.folder(id, &approved.digest);
        if !is_digest(&approved.digest) || bundle.dir != dir {
            let (other, found) = Bundle::read(&bundle.dir).map_err(|e| Refusal::Changed(e.to_string()))?;
            if !other.manifest.permissions.is_subset(&consent.granted) {
                return Err(Refusal::Wider);
            }
            return Err(changed(&other.manifest.version, &found));
        }
        if !store.plugins.contains_key(id) {
            return Err(Refusal::NotApproved);
        }
        let lease = lease(&dir).map_err(unreadable)?;
        drop(held);
        let (bundle, found) = Bundle::read(&dir).map_err(|e| Refusal::Changed(e.to_string()))?;
        let manifest = &bundle.manifest;
        self.refuse_revoked(manifest, &store.origins(id, &approved.digest), Severity::Disable)?;
        if !manifest.permissions.is_subset(&consent.granted) {
            return Err(Refusal::Wider);
        }
        self.app.runs(manifest).map_err(Refusal::Incompatible)?;
        let mode = manifest.mode(consent.unsandboxed.as_ref() == Some(&manifest.version));
        if mode == RunMode::Unsandboxed && consent.unsandboxed.as_ref() != Some(&manifest.version) {
            return Err(Refusal::NotApproved);
        }
        if approved.digest != found {
            return Err(changed(&manifest.version, &found));
        }
        let mut running = self.running(&bundle).with_mode(mode);
        running.lease = Some(Arc::new(lease));
        running.quarantine = Some(Quarantine { paths: self.paths.clone(), id: manifest.id.clone(), digest: found.clone() });
        Ok(ApprovedBundle { grants: manifest.permissions.clone(), digest: found, bundle: running })
    }

    pub fn running(&self, bundle: &Bundle) -> Bundle {
        let mut running = bundle.clone().with_mode(self.mode(&bundle.manifest));
        running.protected_paths = Some(self.protected_paths(&bundle.manifest.id));
        running.roots = Some(Roots { plugins: self.paths.root.clone() });
        running
    }

    /// The plugin's own data folder, shared by all its versions.
    pub fn data_dir(&self, id: &str) -> PathBuf {
        self.paths.root.join(DATA_DIR).join(id)
    }

    /// Installs a package file or bundle folder the person chose. Enables nothing.
    pub fn install(&mut self, source: &Path) -> Result<Bundle, BundleError> {
        self.install_checked(source, |_| Ok(()))
    }

    pub fn install_checked(&mut self, source: &Path, check: impl FnOnce(&Bundle) -> Result<(), String>) -> Result<Bundle, BundleError> {
        self.install_from(source, Origin::file(), check, Commit::Install).map(|(bundle, _)| bundle)
    }

    /// Copies the release of `id` that `from`'s app loads into this registry with every origin `from`
    /// recorded for it, so its archive digest and catalogue origin keep revocations and updates applying.
    /// The copy must hash to the digest `from` published it under, and this registry's revocations and apps
    /// are checked against those origins. Importing bytes this registry already has as the current release
    /// checks its copy and only adds the origins; a different current release of `id` is refused. Enables
    /// nothing.
    pub fn import_release(&mut self, from: &Registry, id: &str) -> Result<Bundle, BundleError> {
        let source = from.read_store()?;
        let shown = from.loaded_in(&source, id).ok_or_else(|| BundleError::NotInstalled(id.to_string()))?;
        let (_, digest) = from.verified(&shown.dir)?;
        let recorded = source.origins(id, &digest);
        let origins = if recorded.is_empty() { vec![Origin::file()] } else { recorded };
        let tmp = self.paths.root.join(TMP_DIR);
        let staging = tmp.join(unique());
        let imported = self.change(|this, store| {
            if let Some(plugin) = store.plugins.get_mut(id) {
                if plugin.current != digest {
                    return Err(BundleError::Rejected(format!("this store already has a different plug-in `{id}`")));
                }
                let (bundle, _) = this.verified(&this.folder(id, &digest))?;
                this.refuse_revoked(&bundle.manifest, &origins, Severity::BlockNew).map_err(|r| BundleError::Refused(id.to_string(), r))?;
                if let Some(release) = plugin.versions.get_mut(&digest) {
                    release.record(&origins);
                }
                return Ok((bundle.shown_in(&plugin.installation), Vec::new()));
            }
            let unchanged = |staged: &Bundle| match staged.digest() {
                Ok(found) if found == digest => Ok(()),
                Ok(found) => Err(format!("the plug-in `{id}` changed while it was copied ({digest:.12}, found {found:.12})")),
                Err(error) => Err(error.to_string()),
            };
            this.publish(store, &shown.dir, &staging, &origins, unchanged, Commit::Install)
        });
        if imported.is_err() {
            let _ = remove_any(&staging);
        }
        let _ = std::fs::remove_dir(&tmp);
        imported.map(|(bundle, _)| bundle)
    }

    /// Installs a release archive downloaded from the catalogue, recording its archive sha256 and
    /// vendor so revocations by digest or vendor apply. Enables nothing.
    pub fn install_from_store(&mut self, archive: &Path, origin: Origin) -> Result<Bundle, BundleError> {
        self.install_from(archive, origin, |_| Ok(()), Commit::Install).map(|(bundle, _)| bundle)
    }

    /// An update: installs a release archive from the catalogue and, in the same write of `store.json`,
    /// moves every app whose consent covers it onto it. Returns the bundle and the apps that moved.
    pub fn install_and_rebind(&mut self, archive: &Path, origin: Origin) -> Result<(Bundle, Vec<String>), BundleError> {
        self.install_from(archive, origin, |_| Ok(()), Commit::Rebind)
    }

    /// Like [`Registry::install_and_rebind`] for an update of the plugin in `installation`, checked in the same
    /// locked change: refused when it was removed since, or when the release is not newer than its current one.
    pub fn update_from_store(&mut self, archive: &Path, origin: Origin, installation: &str) -> Result<(Bundle, Vec<String>), BundleError> {
        self.install_from(archive, origin, |_| Ok(()), Commit::Update { installation })
    }

    fn install_from(
        &mut self,
        source: &Path,
        origin: Origin,
        check: impl FnOnce(&Bundle) -> Result<(), String>,
        commit: Commit,
    ) -> Result<(Bundle, Vec<String>), BundleError> {
        let tmp = self.paths.root.join(TMP_DIR);
        let staging = tmp.join(unique());
        let installed = self.change(|this, store| this.publish(store, source, &staging, std::slice::from_ref(&origin), check, commit));
        if installed.is_err() {
            let _ = remove_any(&staging);
        }
        let _ = std::fs::remove_dir(&tmp);
        installed
    }

    /// Unpacks or copies `source` into `staging`, checks and hashes those bytes, publishes them by one
    /// rename to `<id>/<digest>/` (bytes already installed are not published twice), then records the
    /// release, its origins and the new current digest in `store`, which the caller writes.
    fn publish(
        &self,
        store: &mut Store,
        source: &Path,
        staging: &Path,
        origins: &[Origin],
        check: impl FnOnce(&Bundle) -> Result<(), String>,
        commit: Commit,
    ) -> Result<(Bundle, Vec<String>), BundleError> {
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |e| BundleError::Io(path, e)
        };
        let tmp = staging.parent().unwrap_or(&self.paths.root);
        std::fs::create_dir_all(tmp).map_err(io(tmp))?;
        if source.is_file() {
            package::unpack(source, staging)?;
        } else {
            copy_dir(source, staging).map_err(io(staging))?;
        }
        for reserved in [LEASES_DIR, OLD_ORIGIN_FILE] {
            let path = staging.join(reserved);
            if path.symlink_metadata().is_ok() {
                remove_any(&path).map_err(io(&path))?;
            }
        }
        let (bundle, digest) = Bundle::read(staging)?;
        let manifest = &bundle.manifest;
        if manifest.is_data_only() {
            if let Some(lut) = manifest.contributes.luts.iter().map(|lut| bundle.dir.join(lut)).find(|lut| !lut.is_file()) {
                return Err(BundleError::MissingLut(lut));
            }
        } else {
            let entry = bundle.entry_path()?;
            if !manifest.entry_file(bundle.mode).is_some_and(|file| bundle.has_file(file)) {
                return Err(BundleError::MissingEntry(entry));
            }
        }
        let id = manifest.id.clone();
        self.refuse_revoked(manifest, origins, Severity::BlockNew).map_err(|r| BundleError::Refused(id.clone(), r))?;
        self.refuse_unrunnable(manifest).map_err(|r| BundleError::Refused(id.clone(), r))?;
        if let Commit::Update { installation } = commit {
            refuse_stale_update(store, manifest, installation)?;
        }
        let current_origins = store.plugins.get(&id).map(|plugin| store.origins(&id, &plugin.current)).unwrap_or_default();
        if origins.iter().all(|o| o.source == Source::File) && current_origins.iter().any(|o| o.source == Source::Store) {
            return Err(BundleError::WouldReplaceStorePackage(id));
        }
        check(&bundle).map_err(BundleError::Rejected)?;
        let reused = store.apps.values().any(|consents| {
            consents
                .get(&id)
                .and_then(|consent| consent.approved.as_ref())
                .is_some_and(|approved| approved.version == manifest.version && approved.digest != digest)
        });
        if reused {
            return Err(BundleError::VersionReused(id, manifest.version.clone()));
        }
        std::fs::create_dir(staging.join(LEASES_DIR)).map_err(io(staging))?;
        sync_tree(staging).map_err(io(staging))?;
        let target = self.folder(&id, &digest);
        if target.exists() {
            if Bundle::read(&target).is_ok_and(|(_, found)| found == digest) {
                remove_any(staging).map_err(io(staging))?;
            } else if leased(&target) != Some(false) {
                return Err(BundleError::Refused(id, Refusal::Changed(format!("a running app still uses the damaged copy {digest:.12}"))));
            } else {
                self.discard(&target);
            }
        }
        if staging.exists() {
            self.publish_folder(staging, &target).map_err(io(&target))?;
        }
        let version = manifest.version.clone();
        let plugin = store.plugins.entry(id.clone()).or_insert_with(|| Installed {
            installation: new_installation(),
            current: digest.clone(),
            versions: BTreeMap::new(),
        });
        let installation = plugin.installation.clone();
        let release = plugin.versions.entry(digest.clone()).or_insert_with(|| Release { version, origins: Vec::new() });
        release.record(origins);
        plugin.current = digest.clone();
        let installed = Bundle::open(&target)?.shown_in(&installation);
        let moved = match commit {
            Commit::Install => Vec::new(),
            Commit::Rebind | Commit::Update { .. } => self.bind_apps(store, &installed, &digest)?,
        };
        Ok((installed, moved))
    }

    /// The app ids that keep consents in this store, sorted. Empty for a single-app folder.
    pub fn app_ids(&self) -> Vec<String> {
        if self.paths.apps.is_none() {
            return Vec::new();
        }
        self.snapshot().apps.keys().cloned().collect()
    }

    /// Removes `id`: its record and every app's consent and quarantine for it, in one write. Its digest
    /// folders are then collected, except ones a running app still leases, which stay invisible to every
    /// app until a later collection.
    pub fn uninstall(&mut self, id: &str) -> Result<(), BundleError> {
        self.change(|_, store| {
            store.plugins.remove(id).ok_or_else(|| BundleError::NotInstalled(id.to_string()))?;
            for consents in store.apps.values_mut() {
                consents.remove(id);
            }
            store.apps.retain(|_, consents| !consents.is_empty());
            store.quarantined.retain(|q| q.id != id);
            Ok(())
        })
    }

    /// Enables `bundle` in this app with exactly the permissions it asks for, bound to its digest folder.
    pub fn approve(&mut self, bundle: &Bundle) -> Result<(), BundleError> {
        self.approve_expecting(bundle, None, ApprovalChoice::Keep)
    }

    /// Like [`Registry::approve`], refused with [`Refusal::Changed`] unless the files on disk have
    /// `expected`, the bundle digest the person was shown.
    pub fn approve_digest(&mut self, bundle: &Bundle, expected: &str) -> Result<(), BundleError> {
        self.approve_expecting(bundle, Some(expected), ApprovalChoice::Keep)
    }

    /// Like [`Registry::approve_digest`], with the full-access choice for a plugin that has both builds
    /// written in the same change, bound to the same digest.
    pub fn approve_choosing(&mut self, bundle: &Bundle, expected: &str, unsandboxed: bool) -> Result<(), BundleError> {
        self.approve_expecting(bundle, Some(expected), ApprovalChoice::Choose(unsandboxed))
    }

    pub fn import_consent_if_absent(&mut self, bundle: &Bundle, expected: &str, mode: Option<RunMode>) -> Result<(), BundleError> {
        self.approve_expecting(bundle, Some(expected), ApprovalChoice::Import(mode))
    }

    /// Reads a digest folder of this registry, refused unless its files hash to the name it was published under.
    fn verified(&self, dir: &Path) -> Result<(Bundle, String), BundleError> {
        let (bundle, digest) = Bundle::read(dir)?;
        if dir != self.folder(&bundle.manifest.id, &digest) {
            let found = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let why = format!("installed as {found:.12}, found {digest:.12}");
            return Err(BundleError::Refused(bundle.manifest.id, Refusal::Changed(why)));
        }
        Ok((bundle, digest))
    }

    /// Approval checks, in the same snapshot it writes, that the plugin is still installed, in the installation
    /// `shown` was read from, and that the digest is a recorded version of it: a sheet shown before an
    /// uninstall finds nothing to approve, even after the same bytes are installed again.
    fn approve_expecting(&mut self, shown: &Bundle, expected: Option<&str>, choice: ApprovalChoice) -> Result<(), BundleError> {
        self.change(|this, store| {
            let (bundle, digest) = this.verified(&shown.dir)?;
            let manifest = &bundle.manifest;
            let id = manifest.id.clone();
            let plugin = store.plugins.get(&id).ok_or_else(|| BundleError::NotInstalled(id.clone()))?;
            if shown.installation.as_deref() != Some(plugin.installation.as_str()) {
                let why = "it was removed and installed again since it was shown".to_string();
                return Err(BundleError::Refused(id, Refusal::Changed(why)));
            }
            let release = plugin.versions.get(&digest).ok_or_else(|| BundleError::NotInstalled(id.clone()))?;
            if let Some(expected) = expected.filter(|expected| *expected != digest) {
                let why = format!("shown {expected:.12}, found {digest:.12}");
                return Err(BundleError::Refused(id, Refusal::Changed(why)));
            }
            if expected.is_none() && *manifest != shown.manifest {
                let why = format!("its plugin.json changed, found {digest:.12}");
                return Err(BundleError::Refused(id, Refusal::Changed(why)));
            }
            let fits = this.app.runs(manifest);
            let app = this.paths.app.clone();
            let consents = store.apps.entry(app.clone()).or_default();
            if matches!(choice, ApprovalChoice::Import(_)) && consents.contains_key(&id) {
                return Ok(());
            }
            let choice = match choice {
                ApprovalChoice::Keep => None,
                ApprovalChoice::Choose(unsandboxed) => Some(unsandboxed),
                ApprovalChoice::Import(Some(mode)) => Some(mode == RunMode::Unsandboxed),
                ApprovalChoice::Import(None) => {
                    consents.insert(id, Consent::default());
                    return Ok(());
                }
            };
            if choice == Some(true) && !manifest.can_choose_unsandboxed() && !needs_native(manifest) {
                return Err(BundleError::NoNativeBuild(id));
            }
            this.refuse_revoked(manifest, &release.origins, Severity::BlockNew).map_err(|r| BundleError::Refused(id.clone(), r))?;
            fits.map_err(|why| BundleError::Refused(id.clone(), Refusal::Incompatible(why)))?;
            let kept = consents.get(&id).and_then(|consent| consent.unsandboxed.clone()).filter(|version| version == &manifest.version);
            let chosen = match choice {
                Some(full) => full.then(|| manifest.version.clone()),
                None => kept,
            };
            let unsandboxed = if needs_native(manifest) { Some(manifest.version.clone()) } else { chosen.filter(|_| manifest.has_wasm()) };
            let approved = Some(Approved { version: manifest.version.clone(), digest });
            consents.insert(id.clone(), Consent { enabled: true, granted: manifest.permissions.clone(), unsandboxed, approved, quarantined: None });
            store.quarantined.retain(|q| !(q.app == app && q.id == id));
            Ok(())
        })
    }

    /// Moves every app whose enabled consent covers `bundle` (the digest folder `digest`) and that is known to
    /// run it onto it, after checking revocations against the origins recorded for that digest.
    fn bind_apps(&self, store: &mut Store, bundle: &Bundle, digest: &str) -> Result<Vec<String>, BundleError> {
        let manifest = &bundle.manifest;
        let id = &manifest.id;
        self.refuse_revoked(manifest, &store.origins(id, digest), Severity::BlockNew).map_err(|r| BundleError::Refused(id.clone(), r))?;
        let runs: BTreeSet<String> = store.apps.keys().filter(|app| self.fits(store, app, manifest) == Ok(true)).cloned().collect();
        let Store { apps, quarantined, .. } = store;
        let mut moved = Vec::new();
        for (app, consents) in apps.iter_mut() {
            let Some(consent) = consents.get_mut(id) else { continue };
            let Some(from) = consent.approved.as_ref().map(|approved| approved.digest.clone()) else { continue };
            let stopped = quarantined.iter().any(|q| &q.app == app && &q.id == id && q.digest == from);
            if from == digest || !consent.enabled || stopped || !consent.covers(manifest) || !runs.contains(app) {
                continue;
            }
            let full = needs_native(manifest) || (consent.unsandboxed.is_some() && manifest.can_choose_unsandboxed());
            consent.unsandboxed = full.then(|| manifest.version.clone());
            consent.approved = Some(Approved { version: manifest.version.clone(), digest: digest.to_string() });
            moved.push(app.clone());
        }
        Ok(moved)
    }

    /// Moves every app whose enabled consent covers the current version of `id` onto it, checked against
    /// that version's own files, in one change. Apps it does not cover keep the version they approved; for
    /// them it is [`Registry::pending`]. Returns the apps that moved.
    pub fn rebind(&mut self, id: &str) -> Result<Vec<String>, BundleError> {
        self.change(|this, store| {
            let current = store.plugins.get(id).map(|plugin| plugin.current.clone()).ok_or_else(|| BundleError::NotInstalled(id.to_string()))?;
            let (bundle, digest) = this.verified(&this.folder(id, &current))?;
            this.bind_apps(store, &bundle, &digest)
        })
    }

    /// A rollback: makes the recorded version with `digest` the current one of `id` and moves every app
    /// whose consent covers it onto it, in one change. Returns the apps that moved.
    pub fn roll_back(&mut self, id: &str, digest: &str) -> Result<Vec<String>, BundleError> {
        self.change(|this, store| {
            let recorded = store.plugins.get(id).is_some_and(|plugin| plugin.versions.contains_key(digest));
            if !is_digest(digest) || !recorded {
                return Err(BundleError::NotInstalled(id.to_string()));
            }
            let (bundle, found) = this.verified(&this.folder(id, digest))?;
            this.refuse_unrunnable(&bundle.manifest).map_err(|r| BundleError::Refused(id.to_string(), r))?;
            if let Some(plugin) = store.plugins.get_mut(id) {
                plugin.current = found.clone();
            }
            this.bind_apps(store, &bundle, &found)
        })
    }

    pub fn set_unsandboxed(&mut self, manifest: &Manifest, unsandboxed: bool) -> Result<(), BundleError> {
        if unsandboxed && !manifest.can_choose_unsandboxed() {
            return Err(BundleError::NoNativeBuild(manifest.id.clone()));
        }
        if !manifest.has_wasm() {
            return Ok(());
        }
        self.change(|this, store| {
            let consent = store.apps.entry(this.paths.app.clone()).or_default().entry(manifest.id.clone()).or_default();
            if let Some(approved) = &consent.approved
                && Bundle::open(&this.folder(&manifest.id, &approved.digest)).ok().map(|bundle| bundle.manifest).as_ref() != Some(manifest)
            {
                let why = format!("the approved version is {} {:.12}", approved.version, approved.digest);
                return Err(BundleError::Refused(manifest.id.clone(), Refusal::Changed(why)));
            }
            consent.unsandboxed = unsandboxed.then(|| manifest.version.clone());
            Ok(())
        })
    }

    pub fn disable(&mut self, id: &str) -> Result<(), BundleError> {
        self.change(|this, store| {
            if !store.plugins.contains_key(id) {
                return Err(BundleError::NotInstalled(id.to_string()));
            }
            store.apps.entry(this.paths.app.clone()).or_default().entry(id.to_string()).or_default().enabled = false;
            Ok(())
        })
    }

    /// Quarantines, for this app, every unsandboxed digest a run that ended without a clean quit recorded,
    /// when the app still approves that exact digest. Whether a marker was already consumed is decided in the
    /// same store change that records its quarantines, so two recoveries never count one marker twice.
    /// Returns the plugin ids quarantined.
    pub fn recover(&mut self) -> Result<Vec<String>, BundleError> {
        let Ok(entries) = std::fs::read_dir(&self.paths.runs) else { return Ok(Vec::new()) };
        let mut markers = Vec::new();
        for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
            let Ok(file) = File::open(&path) else { continue };
            if file.try_lock().is_err() {
                continue;
            }
            let ended: Vec<(String, Option<String>)> = match serde_json::from_reader(&file).unwrap_or(Run::Ids(Vec::new())) {
                Run::Digests(digests) => digests.into_iter().map(|(id, digest)| (id, Some(digest))).collect(),
                Run::Ids(ids) => ids.into_iter().map(|id| (id, None)).collect(),
            };
            let key = format!("{}/{}", self.paths.app, path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default());
            markers.push((key, path, file, ended));
        }
        if markers.is_empty() {
            return Ok(Vec::new());
        }
        let prefix = format!("{}/", self.paths.app);
        let quarantined = self.change(|this, store| {
            let app = &this.paths.app;
            let runs = &this.paths.runs;
            store.consumed.retain(|kept| kept.strip_prefix(&prefix).is_none_or(|name| runs.join(name).exists()));
            let mut quarantined = Vec::new();
            for (key, _, _, ended) in &markers {
                if !store.consumed.insert(key.clone()) {
                    continue;
                }
                for (id, digest) in ended {
                    let approved = store.apps.get(app).and_then(|consents| consents.get(id)).and_then(|consent| consent.approved.clone());
                    let Some(approved) = approved.filter(|approved| digest.as_ref().is_none_or(|digest| *digest == approved.digest)) else {
                        continue;
                    };
                    store.quarantined.retain(|q| !(&q.app == app && &q.id == id && q.digest == approved.digest));
                    store.quarantined.push(Quarantined { app: app.clone(), id: id.clone(), digest: approved.digest, reason: UNCLEAN_EXIT.into() });
                    quarantined.push(id.clone());
                }
            }
            Ok(quarantined)
        })?;
        for (_, path, file, _) in markers {
            drop(file);
            std::fs::remove_file(&path).map_err(|e| BundleError::Io(path, e))?;
        }
        Ok(quarantined)
    }

    /// Records the unsandboxed plugins this run loaded, each with the digest of the bundle it runs (plugin id to
    /// digest), so a crash quarantines only that digest.
    pub fn mark_running(&mut self, unsandboxed: &BTreeMap<String, String>) -> Result<(), BundleError> {
        static RUNS: AtomicU64 = AtomicU64::new(0);
        if self.run.is_none() {
            let dir = &self.paths.runs;
            let path = dir.join(format!("{}-{}.json", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed)));
            let file = std::fs::create_dir_all(dir).and_then(|()| File::create(&path)).map_err(|e| BundleError::Io(path.clone(), e))?;
            file.try_lock().map_err(|e| BundleError::Io(path.clone(), e.into()))?;
            self.run = Some((path, file));
        }
        let text = serde_json::to_vec(unsandboxed).unwrap_or_default();
        let Some((path, file)) = &mut self.run else { return Ok(()) };
        file.set_len(0)
            .and_then(|()| file.rewind())
            .and_then(|()| file.write_all(&text))
            .and_then(|()| file.sync_all())
            .map_err(|e| BundleError::Io(path.clone(), e))
    }

    pub fn end_run(&mut self) -> Result<(), BundleError> {
        let Some((path, file)) = self.run.take() else { return Ok(()) };
        drop(file);
        std::fs::remove_file(&path).map_err(|e| BundleError::Io(path, e))
    }
}

/// Takes a lease on the digest folder `dir`; the caller holds the store lock.
fn lease(dir: &Path) -> Result<Lease, BundleError> {
    let leases = dir.join(LEASES_DIR);
    let path = leases.join(unique());
    let io = |e| BundleError::Io(path.clone(), e);
    if !dir.join(MANIFEST_FILE).is_file() {
        return Err(io(std::io::ErrorKind::NotFound.into()));
    }
    match std::fs::create_dir(&leases) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(io(e)),
        _ => {}
    }
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(io)?;
    file.try_lock().map_err(|e| io(e.into()))?;
    Ok(Lease { path, _file: file })
}

/// Whether a running app holds a lease on this digest folder; nothing when a lease entry cannot be read.
/// Lease files nobody holds a lock on are stale and removed.
fn leased(folder: &Path) -> Option<bool> {
    let entries = match std::fs::read_dir(folder.join(LEASES_DIR)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(false),
        Err(_) => return None,
    };
    let mut held = false;
    for entry in entries {
        let path = entry.ok()?.path();
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        match file.try_lock() {
            Ok(()) => {
                drop(file);
                let _ = std::fs::remove_file(&path);
            }
            Err(std::fs::TryLockError::WouldBlock) => held = true,
            Err(_) => return None,
        }
    }
    Some(held)
}

fn digest_folders(dir: &Path) -> Vec<String> {
    try_digest_folders(dir).unwrap_or_default()
}

fn try_digest_folders(dir: &Path) -> Result<Vec<String>, BundleError> {
    Ok(listing(dir)?.into_iter().filter(|(name, path)| is_digest(name) && path.is_dir()).map(|(name, _)| name).collect())
}

/// The entries of `dir`, sorted: none when it does not exist, an error when it or any entry cannot be read.
fn listing(dir: &Path) -> Result<Vec<(String, PathBuf)>, BundleError> {
    let io = |e| BundleError::Io(dir.to_path_buf(), e);
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io(e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().into_string().map_err(|_| io(std::io::ErrorKind::InvalidData.into()))?;
        found.push((name, entry.path()));
    }
    found.sort();
    Ok(found)
}

/// Copies a legacy bundle's files: everything but its lease folder, its origin record and any digest folder
/// published inside it.
fn copy_bundle_files(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        if name == LEASES_DIR || name == OLD_ORIGIN_FILE || (kind.is_dir() && is_digest(&name)) {
            continue;
        }
        if kind.is_dir() {
            copy_dir(&entry.path(), &to.join(&name))?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

/// The origins an older layout kept inside a digest or bundle folder: a list or a single record. A folder
/// without one came from a file.
fn old_origins(dir: &Path) -> Result<Vec<Origin>, BundleError> {
    let file = dir.join(OLD_ORIGIN_FILE);
    if !file.exists() {
        return Ok(vec![Origin::file()]);
    }
    old_origins_file(&file)
}

fn old_origins_file(file: &Path) -> Result<Vec<Origin>, BundleError> {
    let text = std::fs::read_to_string(file).map_err(|e| BundleError::Io(file.to_path_buf(), e))?;
    let origins = serde_json::from_str::<Vec<Origin>>(&text)
        .or_else(|_| serde_json::from_str::<Origin>(&text).map(|one| vec![one]))
        .map_err(|e| BundleError::Io(file.to_path_buf(), std::io::Error::new(std::io::ErrorKind::InvalidData, e)))?;
    Ok(if origins.is_empty() { vec![Origin::file()] } else { origins })
}

/// A new installation id: different for every install after an uninstall, on this machine.
fn new_installation() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_nanos()).unwrap_or(0);
    let seed = format!("{}-{nanos}-{:?}", unique(), std::thread::current().id());
    Sha256::digest(seed.as_bytes()).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

fn read_number(path: &Path) -> u64 {
    std::fs::read_to_string(path).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0)
}

fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH)
}

fn is_digest(name: &str) -> bool {
    name.len() == DIGEST_LEN && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.subsec_nanos()).unwrap_or(0);
    format!("{}-{}-{nanos}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Syncs every file and folder under `dir`, so a rename that publishes it never exposes unwritten bytes.
fn sync_tree(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            File::open(entry.path())?.sync_all()?;
        }
    }
    sync_dir(dir)
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    if path.symlink_metadata()?.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
}

fn read_files(dir: &Path, kept: Option<&str>) -> Result<(String, Option<Vec<u8>>), BundleError> {
    let mut files = Vec::new();
    list_files(dir, "", &mut files).map_err(|e| BundleError::Io(dir.to_path_buf(), e))?;
    files.sort();
    let (mut hasher, mut found) = (Sha256::new(), None);
    for relative in files {
        let path = dir.join(&relative);
        let bytes = std::fs::read(&path).map_err(|e| BundleError::Io(path, e))?;
        hasher.update(relative.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        if kept == Some(relative.as_str()) {
            found = Some(bytes);
        }
    }
    Ok((hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect(), found))
}

fn list_files(dir: &Path, prefix: &str, files: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let relative = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if relative == OLD_ORIGIN_FILE || relative == LEASES_DIR {
            continue;
        }
        if kind.is_dir() {
            list_files(&entry.path(), &format!("{relative}/"), files)?;
        } else if kind.is_file() {
            files.push(relative);
        }
    }
    Ok(())
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
