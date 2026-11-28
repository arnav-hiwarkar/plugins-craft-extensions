//! Catalogue client: fetches the signed `craft-plugins` index with the system `curl`, verifies it
//! against pinned keys, keeps the last good copy for offline use, fetches package files pinned by the
//! index, and downloads release archives into checked temp files.
//!
//! Invariants: no HTTP crate; nothing from the network is used before its signature or pinned digest
//! passes; a lower serial than the cached one and an expired index are refused; a download is handed
//! on only when its size and archive sha256 match the signed record. `file://` catalogues are read
//! from disk (tests, local catalogues), everything else goes through [`Fetch`].

use craft_ext_core::catalogue::Revocation;
use craft_ext_core::catalogue::{Asset, CatalogueError, Index, MAX_INDEX_BYTES, MAX_PACKAGE_FILE_BYTES, PackageFile, PackageSummary, Severity};
use craft_ext_core::id::{AppId, ExtensionId};
use craft_ext_core::signature::{PublicKey, SignedIndexError, open_index, trusted_keys, verify};
use craft_ext_core::version::Version;
use craft_ext_store::CATALOGUE_DIR;
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::NamedTempFile;

mod release;
pub use release::{Offer, checked_manifest, none_runs, offer, unrunnable};

pub const DEFAULT_INDEX: &str = "https://raw.githubusercontent.com/arnav-hiwarkar/craft-plugins/main/dist/index.json";
/// The catalogue address apps use. In debug builds `CRAFT_PLUGIN_INDEX` replaces [`DEFAULT_INDEX`]; release builds ignore it.
pub fn index_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("CRAFT_PLUGIN_INDEX")
        && !url.is_empty()
    {
        return url;
    }
    DEFAULT_INDEX.to_string()
}

/// The catalogue keys apps use. In debug builds `CRAFT_PLUGIN_KEYS` (comma-separated hex public keys) replaces the pinned keys; release builds ignore it.
pub fn keys() -> Vec<PublicKey> {
    #[cfg(debug_assertions)]
    if let Ok(list) = std::env::var("CRAFT_PLUGIN_KEYS")
        && !list.trim().is_empty()
    {
        return list.split(',').filter_map(|k| PublicKey::from_hex(k.trim()).ok()).collect();
    }
    trusted_keys()
}

/// The catalogue apps use for the suite at `suite_root`: [`index_url`], [`keys`] and the cache under `<suite>/catalogue/`.
pub fn suite_catalogue(suite_root: &Path) -> Catalogue<Curl> {
    Catalogue::new(Curl::default(), index_url(), keys(), suite_root.join(CATALOGUE_DIR))
}

/// The revocations of the cached signed index of the suite at `suite_root`, verified again with the clock ignored;
/// empty only when nothing was ever cached. A damaged cache is an error, never an empty list.
pub fn cached_revocations(suite_root: &Path) -> Result<Vec<Revocation>, MarketError> {
    match suite_catalogue(suite_root).cached() {
        Ok(index) => Ok(index.revocations),
        Err(MarketError::NoCache) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The cached catalogue: the signature line, a newline, then the exact signed index bytes, in one file
/// replaced atomically, so a reader never pairs one index with another's signature. It lives in a folder named
/// for the index address and keys, so a catalogue with another source or trust root never shares it.
pub const SNAPSHOT: &str = "index.signed";
/// The highest serial ever accepted in a cache folder, kept beside [`SNAPSHOT`] so a damaged snapshot never
/// lowers the floor.
const ACCEPTED: &str = "accepted";
/// Held while a refresh reads the floor and commits, so accepted serials only move forward.
const LOCK: &str = "index.lock";
const MAX_SIGNATURE_BYTES: u64 = 1024;

/// Copies what an `https://` `url` names into `dest`, refusing more than `max_bytes`.
pub trait Fetch {
    fn fetch(&self, url: &str, max_bytes: u64, dest: &Path) -> Result<(), FetchError>;
}

#[derive(Debug)]
pub enum FetchError {
    Io(io::Error),
    Failed(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FetchError::Io(e) => write!(f, "could not download: {e}"),
            FetchError::Failed(why) => write!(f, "the download failed: {why}"),
        }
    }
}

impl std::error::Error for FetchError {}

/// Fetches over https with the system `curl`: `/usr/bin/curl` when it exists, otherwise the one on `PATH`.
#[derive(Clone, Debug)]
pub struct Curl {
    pub program: PathBuf,
}

const SYSTEM_CURL: &str = "/usr/bin/curl";

impl Default for Curl {
    fn default() -> Self {
        let program = if Path::new(SYSTEM_CURL).is_file() { SYSTEM_CURL } else { "curl" };
        Self { program: PathBuf::from(program) }
    }
}

impl Curl {
    /// The arguments passed to `curl` for one fetch. `-q` comes first so no `.curlrc` is read.
    pub fn args(url: &str, max_bytes: u64, dest: &Path) -> Vec<std::ffi::OsString> {
        let max = max_bytes.to_string();
        let fixed = [
            "-q",
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "10",
            "--connect-timeout",
            "20",
            "--max-time",
            "600",
            "--max-filesize",
            &max,
            "--output",
        ];
        let mut args: Vec<std::ffi::OsString> = fixed.iter().map(Into::into).collect();
        args.push(dest.as_os_str().to_owned());
        args.push("--".into());
        args.push(url.into());
        args
    }
}

impl Fetch for Curl {
    fn fetch(&self, url: &str, max_bytes: u64, dest: &Path) -> Result<(), FetchError> {
        if !url.starts_with("https://") {
            return Err(FetchError::Failed("only https:// addresses are downloaded".into()));
        }
        let out = Command::new(&self.program).args(Self::args(url, max_bytes, dest)).output().map_err(FetchError::Io)?;
        if !out.status.success() {
            return Err(FetchError::Failed(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum MarketError {
    Fetch(FetchError),
    Io(io::Error),
    Index(SignedIndexError),
    Package(CatalogueError),
    NoCache,
    BadUrl(String),
    WrongSize { expected: u64, got: u64 },
    WrongDigest,
}

impl fmt::Display for MarketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MarketError::Fetch(e) => e.fmt(f),
            MarketError::Io(e) => write!(f, "could not use the catalogue cache: {e}"),
            MarketError::Index(e) => e.fmt(f),
            MarketError::Package(e) => e.fmt(f),
            MarketError::NoCache => f.write_str("Can't reach the plugin catalogue"),
            MarketError::BadUrl(why) => f.write_str(why),
            MarketError::WrongSize { expected, got } => write!(f, "the download is {got} bytes but the catalogue says {expected}"),
            MarketError::WrongDigest => f.write_str("the download does not match the catalogue"),
        }
    }
}

impl std::error::Error for MarketError {}

impl From<io::Error> for MarketError {
    fn from(e: io::Error) -> Self {
        MarketError::Io(e)
    }
}

impl From<FetchError> for MarketError {
    fn from(e: FetchError) -> Self {
        MarketError::Fetch(e)
    }
}

/// An index and whether it was fetched just now or read from the offline cache.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub index: Index,
    pub fresh: bool,
}

/// A release archive in a temp file whose size and archive sha256 match the signed record.
/// The file is removed when this is dropped.
#[derive(Debug)]
pub struct Download {
    file: NamedTempFile,
    pub archive_sha256: String,
}

impl Download {
    pub fn path(&self) -> &Path {
        self.file.path()
    }
}

/// The catalogue whose index is at `index_url`, verified with pinned `keys`, cached in `cache_dir`.
pub struct Catalogue<F: Fetch> {
    fetcher: F,
    index_url: String,
    keys: Vec<PublicKey>,
    cache_root: PathBuf,
    cache_dir: PathBuf,
}

/// The cache folder name for an index address and trust root.
fn namespace(index_url: &str, keys: &[PublicKey]) -> String {
    let mut keys: Vec<String> = keys.iter().map(PublicKey::to_hex).collect();
    keys.sort();
    let text = std::iter::once(index_url.to_string()).chain(keys).collect::<Vec<_>>().join("\n");
    sha256_hex(text.as_bytes())[..16].to_string()
}

/// A cached snapshot verified with `keys`, the clock ignored.
fn read_snapshot(path: &Path, keys: &[PublicKey]) -> Result<Index, MarketError> {
    let snapshot = read_capped(path, MAX_INDEX_BYTES as u64 + MAX_SIGNATURE_BYTES).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => MarketError::NoCache,
        _ => MarketError::Io(e),
    })?;
    let split = snapshot
        .iter()
        .position(|&c| c == b'\n')
        .ok_or_else(|| MarketError::Io(io::Error::new(io::ErrorKind::InvalidData, "the cached index has no signature line")))?;
    let (sig, rest) = snapshot.split_at(split);
    let bytes = rest.get(1..).unwrap_or_default();
    verify(bytes, sig, keys).map_err(|e| MarketError::Index(SignedIndexError::Signature(e)))?;
    Index::parse_cached(bytes).map_err(|e| MarketError::Index(SignedIndexError::Index(e)))
}

impl<F: Fetch> Catalogue<F> {
    /// Caches under a folder of `cache_dir` named for `index_url` and `keys`.
    pub fn new(fetcher: F, index_url: impl Into<String>, keys: Vec<PublicKey>, cache_dir: impl Into<PathBuf>) -> Self {
        let index_url = index_url.into();
        let cache_root = cache_dir.into();
        let cache_dir = cache_root.join(namespace(&index_url, &keys));
        Self { fetcher, index_url, keys, cache_root, cache_dir }
    }

    /// The file the last accepted index is cached in.
    pub fn cache_file(&self) -> PathBuf {
        self.cache_dir.join(SNAPSHOT)
    }

    /// The folder the index sits in, without the trailing separator.
    pub fn base(&self) -> &str {
        self.index_url.rsplit_once(['/', '\\']).map_or("", |(base, _)| base)
    }

    fn get(&self, url: &str, max: u64, dest: &Path) -> Result<(), MarketError> {
        match url.strip_prefix("file://") {
            Some(path) => {
                let bytes = read_capped(Path::new(path), max)?;
                std::fs::write(dest, bytes).map_err(MarketError::Io)
            }
            None => self.fetcher.fetch(url, max, dest).map_err(MarketError::Fetch),
        }
    }

    fn get_bytes(&self, url: &str, max: u64) -> Result<Vec<u8>, MarketError> {
        std::fs::create_dir_all(&self.cache_dir)?;
        let tmp = NamedTempFile::new_in(&self.cache_dir)?;
        self.get(url, max, tmp.path())?;
        Ok(read_capped(tmp.path(), max)?)
    }

    /// Fetches, verifies and caches the index. Refuses an expired index and one with a lower serial than the
    /// highest one accepted; the cache is left untouched on any failure. Reading the floor and committing happen
    /// under one lock, so two refreshes never leave the lower serial cached.
    pub fn refresh(&self, now: u64) -> Result<Index, MarketError> {
        let bytes = self.get_bytes(&self.index_url, MAX_INDEX_BYTES as u64)?;
        let sig = self.get_bytes(&format!("{}.sig", self.index_url), MAX_SIGNATURE_BYTES)?;
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.cache_dir.join(LOCK))?;
        lock.lock()?;
        let index = open_index(&bytes, &sig, &self.keys, now, self.floor()?).map_err(MarketError::Index)?;
        let mut accepted = NamedTempFile::new_in(&self.cache_dir)?;
        accepted.write_all(index.serial.to_string().as_bytes())?;
        accepted.as_file().sync_all()?;
        let mut snapshot = NamedTempFile::new_in(&self.cache_dir)?;
        snapshot.write_all(sig.trim_ascii())?;
        snapshot.write_all(b"\n")?;
        snapshot.write_all(&bytes)?;
        snapshot.as_file().sync_all()?;
        accepted.persist(self.cache_dir.join(ACCEPTED)).map_err(|e| e.error)?;
        snapshot.persist(self.cache_file()).map_err(|e| e.error)?;
        #[cfg(unix)]
        std::fs::File::open(&self.cache_dir)?.sync_all()?;
        Ok(index)
    }

    /// The lowest serial a refresh may accept: the highest of the cached index and the recorded floor. Refused
    /// when a cache exists but neither can be read.
    fn floor(&self) -> Result<u64, MarketError> {
        let recorded = read_capped(&self.cache_dir.join(ACCEPTED), 32).ok().and_then(|b| String::from_utf8(b).ok()?.trim().parse::<u64>().ok());
        match (self.cached(), recorded) {
            (Ok(index), recorded) => Ok(index.serial.max(recorded.unwrap_or(0))),
            (Err(_), Some(recorded)) => Ok(recorded),
            (Err(MarketError::NoCache), None) => Ok(0),
            (Err(e), None) => Err(e),
        }
    }

    /// The last good index, verified again, with the clock ignored: the offline view. A suite cached before
    /// caches were kept per address and keys is read from its old place until the first refresh.
    /// [`MarketError::NoCache`] only when nothing was ever cached; a damaged or deleted cache is another error.
    pub fn cached(&self) -> Result<Index, MarketError> {
        match read_snapshot(&self.cache_file(), &self.keys) {
            Err(MarketError::NoCache) if self.cache_dir.join(ACCEPTED).exists() => {
                Err(MarketError::Io(io::Error::new(io::ErrorKind::NotFound, "the cached index is missing")))
            }
            Err(MarketError::NoCache) => read_snapshot(&self.cache_root.join(SNAPSHOT), &self.keys),
            found => found,
        }
    }

    /// A fresh index when the catalogue can be reached, otherwise the cached one marked not fresh.
    /// A refused index (bad signature, replay, expired) is an error, never hidden by the cache.
    pub fn snapshot(&self, now: u64) -> Result<Snapshot, MarketError> {
        match self.refresh(now) {
            Ok(index) => Ok(Snapshot { index, fresh: true }),
            Err(MarketError::Fetch(_) | MarketError::Io(_)) => self.cached().map(|index| Snapshot { index, fresh: false }),
            Err(e) => Err(e),
        }
    }

    /// The package file a row of the signed index pins by size and sha256.
    pub fn package_file(&self, row: &PackageSummary) -> Result<PackageFile, MarketError> {
        let url = format!("{}/packages/{}.json", self.base(), row.id);
        let bytes = self.get_bytes(&url, row.file_size.min(MAX_PACKAGE_FILE_BYTES as u64))?;
        if bytes.len() as u64 != row.file_size || sha256_hex(&bytes) != row.file_sha256 {
            return Err(MarketError::WrongDigest);
        }
        PackageFile::parse(&bytes, &row.id).map_err(MarketError::Package)
    }

    /// Downloads `asset` of the package whose repository is `repo` into a temp file in `dir`, and
    /// checks its size and archive sha256.
    pub fn download(&self, asset: &Asset, repo: &str, dir: &Path) -> Result<Download, MarketError> {
        check_asset_url(&asset.url, repo)?;
        let file_index = self.index_url.starts_with("file://");
        if !asset.url.contains("://") && !file_index {
            return Err(MarketError::BadUrl("a relative asset URL needs a file catalogue".into()));
        }
        let url = resolve_asset_url(&asset.url, self.base())?;
        if url.starts_with("file://") && !file_index {
            return Err(MarketError::BadUrl("a file asset needs a file catalogue".into()));
        }
        std::fs::create_dir_all(dir)?;
        let mut file = NamedTempFile::new_in(dir)?;
        self.get(&url, asset.size, file.path())?;
        let got = file.as_file().metadata()?.len();
        if got != asset.size {
            return Err(MarketError::WrongSize { expected: asset.size, got });
        }
        let archive_sha256 = sha256_reader(file.as_file_mut())?;
        if !archive_sha256.eq_ignore_ascii_case(&asset.sha256) {
            return Err(MarketError::WrongDigest);
        }
        Ok(Download { file, archive_sha256 })
    }
}

/// Lowercase hex sha256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Lowercase hex sha256 of everything `reader` yields.
pub fn sha256_reader(reader: &mut impl Read) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_capped(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the file is larger than allowed"));
    }
    Ok(bytes)
}

/// Resolves a relative asset URL (plain path segments, no `..`) against the catalogue folder.
pub fn resolve_asset_url(url: &str, base: &str) -> Result<String, MarketError> {
    if url.contains("://") {
        return Ok(url.to_string());
    }
    let valid = !url.is_empty() && !url.contains(['\\', '?', '#', ':']) && url.split('/').all(|s| !s.is_empty() && s != "." && s != "..");
    if !valid {
        return Err(MarketError::BadUrl("a relative asset URL must be plain path segments".into()));
    }
    Ok(format!("{}/{}", base.trim_end_matches('/'), url))
}

fn plain_segment(segment: &str) -> bool {
    !segment.is_empty() && segment != "." && segment != ".." && segment.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn github_slug(repo: &str) -> Option<(&str, &str)> {
    let slug = repo.strip_prefix("https://github.com/")?;
    let mut parts = slug.strip_suffix('/').unwrap_or(slug).split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    (parts.next().is_none() && plain_segment(owner) && plain_segment(name)).then_some((owner, name))
}

/// Checks an asset URL before anything is fetched: a relative path under the catalogue, a local
/// absolute `file://` path, or `https://github.com/<owner>/<name>/releases/download/<tag>/<file>` of the
/// package's own `repo`, with plain segments only.
pub fn check_asset_url(url: &str, repo: &str) -> Result<(), MarketError> {
    let bad = |why: &str| Err(MarketError::BadUrl(why.into()));
    if let Some(path) = url.strip_prefix("file://") {
        let lower = path.to_ascii_lowercase();
        let local = path.starts_with('/')
            && !path.starts_with("//")
            && !path.contains(['\\', '?', '#'])
            && !["%2f", "%5c", "%2e"].iter().any(|e| lower.contains(e))
            && path.split('/').skip(1).all(|s| !s.is_empty() && s != "." && s != "..");
        return if local { Ok(()) } else { bad("a file asset must name an absolute local path") };
    }
    if !url.contains("://") {
        return resolve_asset_url(url, "file:///").map(|_| ());
    }
    let Some((owner, name)) = github_slug(repo) else {
        return bad("the package repository is not a GitHub repository, so its remote assets are refused");
    };
    let Some(rest) = url.strip_prefix("https://github.com/") else {
        return bad("a remote asset must be a GitHub release asset over https");
    };
    let mut parts = rest.split('/');
    let same_repo = parts.next().is_some_and(|o| o.eq_ignore_ascii_case(owner)) && parts.next().is_some_and(|n| n.eq_ignore_ascii_case(name));
    if !same_repo {
        return bad("a remote asset must be a release asset of the package's own repository");
    }
    let tail: Vec<&str> = parts.collect();
    if tail.len() < 4 || tail[0] != "releases" || tail[1] != "download" || !tail[2..].iter().all(|s| plain_segment(s)) {
        return bad("a remote asset URL must name one release file: releases/download/<tag>/<file>");
    }
    Ok(())
}

/// An installed package whose catalogue row lists a newer version for `app`.
#[derive(Clone, Debug, PartialEq)]
pub struct Update<'a> {
    pub id: ExtensionId,
    pub installed: Version,
    pub row: &'a PackageSummary,
}

/// Installed packages with a newer listed version for `app` that is not blocked or disabled.
pub fn updates<'a>(index: &'a Index, app: &AppId, installed: &[(ExtensionId, Version)]) -> Vec<Update<'a>> {
    installed
        .iter()
        .filter_map(|(id, have)| {
            let row = index.package(id).filter(|row| row.apps.contains(app))?;
            let blocked = index.revocation(id, row.latest, None).is_some_and(|r| r.severity >= Severity::BlockNew);
            (row.latest > *have && !blocked).then(|| Update { id: id.clone(), installed: *have, row })
        })
        .collect()
}

#[cfg(test)]
mod tests;
