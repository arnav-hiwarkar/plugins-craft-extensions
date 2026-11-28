use super::*;
use craft_ext_core::signature::{SecretKey, SignatureError};
use craft_ext_store::App;
use std::path::Path;
use tempfile::TempDir;

const NOW: u64 = 1_800_000_000;
const PAYLOAD: &[u8] = b"a craftplugin zip";

struct Offline;

impl Fetch for Offline {
    fn fetch(&self, _: &str, _: u64, _: &Path) -> Result<(), FetchError> {
        Err(FetchError::Failed("no network in tests".into()))
    }
}

const HTTPS: &str = "https://catalogue.test/dist/index.json";

/// Serves `https://catalogue.test/dist/<file>` from a folder, running `during` once before the first fetch.
struct Served<'a> {
    dist: &'a Path,
    during: std::cell::RefCell<Option<Box<dyn FnOnce() + 'a>>>,
}

impl<'a> Served<'a> {
    fn new(dist: &'a Path) -> Self {
        Served { dist, during: std::cell::RefCell::new(None) }
    }
}

impl Fetch for Served<'_> {
    fn fetch(&self, url: &str, _: u64, dest: &Path) -> Result<(), FetchError> {
        if let Some(during) = self.during.borrow_mut().take() {
            during();
        }
        let name = url.strip_prefix("https://catalogue.test/dist/").ok_or_else(|| FetchError::Failed(url.into()))?;
        std::fs::copy(self.dist.join(name), dest).map(|_| ()).map_err(FetchError::Io)
    }
}

struct World {
    dist: TempDir,
    cache: TempDir,
    key: SecretKey,
}

impl World {
    fn new() -> Self {
        Self { dist: TempDir::new().unwrap(), cache: TempDir::new().unwrap(), key: SecretKey::from_seed([5; 32]) }
    }

    fn url(&self) -> String {
        format!("file://{}/index.json", self.dist.path().display())
    }

    fn catalogue(&self) -> Catalogue<Offline> {
        Catalogue::new(Offline, self.url(), vec![self.key.public()], self.cache.path())
    }

    fn publish(&self, serial: u64, expires: u64) {
        let package = package_json();
        std::fs::create_dir_all(self.dist.path().join("packages")).unwrap();
        std::fs::write(self.dist.path().join("packages/io.github.alice.glow.json"), &package).unwrap();
        let bytes = index_json(serial, expires, &package);
        std::fs::write(self.dist.path().join("index.json"), &bytes).unwrap();
        std::fs::write(self.dist.path().join("index.json.sig"), self.key.sign(&bytes)).unwrap();
    }

    fn sign_into(&self, dir: &Path, serial: u64, revocations: &str) {
        let package = package_json();
        std::fs::create_dir_all(dir.join("packages")).unwrap();
        std::fs::write(dir.join("packages/io.github.alice.glow.json"), &package).unwrap();
        let text = String::from_utf8(index_json(serial, NOW + 100, &package)).unwrap();
        let bytes = text.replace(r#""revocations":[]"#, &format!(r#""revocations":{revocations}"#)).into_bytes();
        std::fs::write(dir.join("index.json"), &bytes).unwrap();
        std::fs::write(dir.join("index.json.sig"), self.key.sign(&bytes)).unwrap();
    }

    fn serve_payload(&self, bytes: &[u8]) {
        std::fs::create_dir_all(self.dist.path().join("assets")).unwrap();
        std::fs::write(self.dist.path().join("assets/glow.craftplugin"), bytes).unwrap();
    }
}

fn package_json() -> Vec<u8> {
    format!(
        r#"{{"schema":1,"id":"io.github.alice.glow","vendor":"alice","releases":[
 {{"version":"1.2.0","tag":"v1.2.0","commit":"0","published":"2026-11-20","api":2,"apps":{{"effectcraft":">=0.9"}},
   "assets":[{{"platform":null,"url":"assets/glow.craftplugin","sha256":"{sha}","size":{size}}}]}}]}}"#,
        sha = sha256_hex(PAYLOAD),
        size = PAYLOAD.len()
    )
    .into_bytes()
}

fn index_json(serial: u64, expires: u64, package: &[u8]) -> Vec<u8> {
    format!(
        r#"{{"schema":1,"serial":{serial},"issued":{issued},"expires":{expires},
"vendors":[{{"login":"alice","github_id":42,"name":"Alice","tier":"community"}}],
"packages":[{{"id":"io.github.alice.glow","name":"Glow","summary":"Soft glow","vendor":"alice","repo":"https://github.com/alice/glow",
 "kinds":["effect"],"apps":["effectcraft"],"native":false,"license":"MIT","latest":"1.2.0","updated":"2026-11-20",
 "file_sha256":"{sha}","file_size":{size}}}],
"revocations":[]}}"#,
        issued = NOW - 10,
        sha = sha256_hex(package),
        size = package.len(),
    )
    .into_bytes()
}

fn glow() -> ExtensionId {
    ExtensionId::new("io.github.alice.glow").unwrap()
}

#[test]
fn refresh_verifies_and_caches_the_index() {
    let w = World::new();
    w.publish(3, NOW + 100);
    let c = w.catalogue();
    assert!(matches!(c.cached(), Err(MarketError::NoCache)));
    assert_eq!(c.refresh(NOW).unwrap().serial, 3);
    assert_eq!(c.cached().unwrap().serial, 3);
    assert_eq!(MarketError::NoCache.to_string(), "Can't reach the plugin catalogue");
}

#[test]
fn a_tampered_index_is_refused_and_the_cache_kept() {
    let w = World::new();
    w.publish(3, NOW + 100);
    let c = w.catalogue();
    c.refresh(NOW).unwrap();
    w.publish(4, NOW + 100);
    let path = w.dist.path().join("index.json");
    let mut bytes = std::fs::read(&path).unwrap();
    let at = bytes.iter().position(|&b| b == b'A').unwrap();
    bytes[at] = b'B';
    std::fs::write(&path, bytes).unwrap();
    assert!(matches!(c.refresh(NOW), Err(MarketError::Index(SignedIndexError::Signature(SignatureError::Mismatch)))));
    assert!(matches!(c.snapshot(NOW), Err(MarketError::Index(_))), "a forged index is not hidden by the cache");
    assert_eq!(c.cached().unwrap().serial, 3);
}

#[test]
fn a_lower_serial_than_the_cache_is_refused() {
    let w = World::new();
    w.publish(5, NOW + 100);
    let c = w.catalogue();
    c.refresh(NOW).unwrap();
    w.publish(4, NOW + 100);
    assert!(matches!(c.refresh(NOW), Err(MarketError::Index(SignedIndexError::Index(CatalogueError::Rollback { serial: 4, accepted: 5 })))));
    assert_eq!(c.cached().unwrap().serial, 5);
}

#[test]
fn an_expired_index_is_refused() {
    let w = World::new();
    w.publish(1, NOW);
    assert!(matches!(w.catalogue().refresh(NOW), Err(MarketError::Index(SignedIndexError::Index(CatalogueError::Expired)))));
    assert!(matches!(w.catalogue().cached(), Err(MarketError::NoCache)));
}

#[test]
fn offline_uses_the_last_good_index_even_after_it_expires() {
    let w = World::new();
    w.publish(2, NOW + 100);
    let online = Catalogue::new(Served::new(w.dist.path()), HTTPS, vec![w.key.public()], w.cache.path());
    assert!(online.snapshot(NOW).unwrap().fresh);
    let https = Catalogue::new(Offline, HTTPS, vec![w.key.public()], w.cache.path());
    let offline = https.snapshot(NOW + 1000).unwrap();
    assert!(!offline.fresh);
    assert_eq!(offline.index.serial, 2);
    let empty = TempDir::new().unwrap();
    let nothing = Catalogue::new(Offline, "https://catalogue.test/dist/index.json", vec![w.key.public()], empty.path());
    assert!(matches!(nothing.snapshot(NOW), Err(MarketError::NoCache)));
}

#[test]
fn package_files_are_pinned_by_the_index() {
    let w = World::new();
    w.publish(1, NOW + 100);
    let c = w.catalogue();
    let index = c.refresh(NOW).unwrap();
    let row = index.package(&glow()).unwrap();
    let file = c.package_file(row).unwrap();
    assert_eq!(file.releases[0].api, 2);
    let mut changed = package_json();
    changed.extend_from_slice(b" ");
    std::fs::write(w.dist.path().join("packages/io.github.alice.glow.json"), changed).unwrap();
    assert!(c.package_file(row).is_err());
}

#[test]
fn download_checks_size_and_archive_sha256() {
    let w = World::new();
    w.publish(1, NOW + 100);
    let c = w.catalogue();
    let index = c.refresh(NOW).unwrap();
    let row = index.package(&glow()).unwrap();
    let file = c.package_file(row).unwrap();
    let asset = file.releases[0].asset_for("linux-x86_64").unwrap();
    let dl_dir = TempDir::new().unwrap();

    w.serve_payload(PAYLOAD);
    let ok = c.download(asset, &row.repo, dl_dir.path()).unwrap();
    assert_eq!(std::fs::read(ok.path()).unwrap(), PAYLOAD);
    assert_eq!(ok.archive_sha256, sha256_hex(PAYLOAD));
    let kept = ok.path().to_path_buf();
    drop(ok);
    assert!(!kept.exists());

    let mut wrong = PAYLOAD.to_vec();
    wrong[0] ^= 1;
    w.serve_payload(&wrong);
    assert!(matches!(c.download(asset, &row.repo, dl_dir.path()), Err(MarketError::WrongDigest)));
    w.serve_payload(b"short");
    assert!(matches!(c.download(asset, &row.repo, dl_dir.path()), Err(MarketError::WrongSize { .. })));
    assert_eq!(std::fs::read_dir(dl_dir.path()).unwrap().count(), 0, "failed downloads leave nothing behind");
    let https = Catalogue::new(Offline, "https://catalogue.test/dist/index.json", vec![w.key.public()], w.cache.path());
    let refused = https.download(asset, &row.repo, dl_dir.path()).unwrap_err();
    assert_eq!(refused.to_string(), "a relative asset URL needs a file catalogue");
}

#[test]
fn updates_offer_newer_unblocked_versions_for_the_app() {
    let w = World::new();
    w.publish(1, NOW + 100);
    let index = w.catalogue().refresh(NOW).unwrap();
    let ec = AppId::new("effectcraft").unwrap();
    let ups = updates(&index, &ec, &[(glow(), Version::new(1, 0, 0))]);
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0].row.latest, Version::new(1, 2, 0));
    assert!(updates(&index, &AppId::new("photocraft").unwrap(), &[(glow(), Version::new(1, 0, 0))]).is_empty());
    assert!(updates(&index, &ec, &[(glow(), Version::new(1, 2, 0))]).is_empty());
}

#[test]
fn asset_urls_stay_in_the_package_repository_or_the_catalogue() {
    let repo = "https://github.com/Alice/test";
    for ok in ["https://github.com/alice/test/releases/download/v1.2.0/a-b_c.craftplugin", "assets/a.craftplugin", "file:///home/me/a.craftplugin"] {
        assert!(check_asset_url(ok, repo).is_ok(), "{ok}");
    }
    for bad in [
        "http://github.com/alice/test/releases/download/v1/a.zip",
        "https://github.com/bob/test/releases/download/v1/a.zip",
        "https://github.com/alice/test/archive/v1.zip",
        "https://github.com/alice/test/releases/download/v1/../a.zip",
        "https://github.com/alice/test/releases/download/v1/a.zip?x=1",
        "https://github.com.evil.example/alice/test/releases/download/v1/a.zip",
        "file:////server/share/a.craftplugin",
        "../a.craftplugin",
    ] {
        assert!(check_asset_url(bad, repo).is_err(), "{bad}");
    }
}

#[test]
fn curl_is_asked_for_https_only_with_a_size_cap() {
    let args: Vec<String> = Curl::args("https://x.test/a", 99, Path::new("/tmp/out")).iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let joined = args.join(" ");
    for needed in ["--fail", "--location", "--proto =https", "--proto-redir =https", "--max-filesize 99", "--output /tmp/out"] {
        assert!(joined.contains(needed), "{needed} in {joined}");
    }
    assert_eq!(args.last().unwrap(), "https://x.test/a");
    assert_eq!(args.first().map(String::as_str), Some("-q"), "curl only skips .curlrc when -q is the first argument");
    let refused = Curl::default().fetch("file:///etc/passwd", 10, Path::new("/tmp/x")).unwrap_err();
    assert!(refused.to_string().contains("only https"));
}

#[test]
fn a_catalogue_with_another_address_or_trust_root_never_shares_the_cache() {
    let w = World::new();
    w.publish(7, NOW + 100);
    w.catalogue().refresh(NOW).unwrap();
    let elsewhere = Catalogue::new(Offline, HTTPS, vec![w.key.public()], w.cache.path());
    assert!(matches!(elsewhere.cached(), Err(MarketError::NoCache)));
    let other_key = SecretKey::from_seed([6; 32]).public();
    let other_root = Catalogue::new(Offline, w.url(), vec![w.key.public(), other_key], w.cache.path());
    assert!(matches!(other_root.cached(), Err(MarketError::NoCache)));
    assert_eq!(w.catalogue().cached().unwrap().serial, 7);
}

#[test]
fn two_refreshes_accepting_serial_4_then_3_leave_4() {
    let w = World::new();
    let (four, three) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    w.sign_into(four.path(), 4, "[]");
    w.sign_into(three.path(), 3, "[]");
    let fast = Catalogue::new(Served::new(four.path()), HTTPS, vec![w.key.public()], w.cache.path());
    let slow = Served::new(three.path());
    *slow.during.borrow_mut() = Some(Box::new(|| assert_eq!(fast.refresh(NOW).unwrap().serial, 4)));
    let late = Catalogue::new(slow, HTTPS, vec![w.key.public()], w.cache.path());
    assert!(matches!(late.refresh(NOW), Err(MarketError::Index(SignedIndexError::Index(CatalogueError::Rollback { serial: 3, accepted: 4 })))));
    assert_eq!(late.cached().unwrap().serial, 4);
}

#[test]
fn a_damaged_cache_never_reads_as_no_revocations_and_keeps_the_floor() {
    let w = World::new();
    let revoked = format!(r#"[{{"sha256":"{}","severity":"disable","reason":"Uploads documents","date":"2026-11-27"}}]"#, sha256_hex(PAYLOAD));
    let (five, four) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    w.sign_into(five.path(), 5, &revoked);
    w.sign_into(four.path(), 4, "[]");
    let c = Catalogue::new(Served::new(five.path()), HTTPS, vec![w.key.public()], w.cache.path());
    assert_eq!(c.refresh(NOW).unwrap().revocations.len(), 1);
    std::fs::write(c.cache_file(), b"damaged").unwrap();
    assert!(c.cached().is_err_and(|e| !matches!(e, MarketError::NoCache)));
    let replay = Catalogue::new(Served::new(four.path()), HTTPS, vec![w.key.public()], w.cache.path());
    assert!(matches!(replay.refresh(NOW), Err(MarketError::Index(SignedIndexError::Index(CatalogueError::Rollback { serial: 4, accepted: 5 })))));
    assert!(replay.cached().is_err(), "the unrevoked serial 4 never replaces the damaged cache");
}

#[test]
fn the_offer_skips_releases_without_a_file_here_or_that_no_app_runs_and_never_hides_an_older_good_one() {
    let release = |v: &str, platform: &str, extra: &str| {
        format!(
            r#"{{"version":"{v}","tag":"v{v}","commit":"0","published":"2026-11-20","assets":[{{"platform":{platform},"url":"assets/{v}.craftplugin","sha256":"{}","size":1}}]{extra}}}"#,
            "0".repeat(64)
        )
    };
    let releases =
        [release("1.0.0", "null", ""), release("2.0.0", r#""plan9-mips""#, ""), release("3.0.0", "null", r#","apps":{"effectcraft":">=0.10"}"#)];
    let text = format!(r#"{{"schema":1,"id":"io.github.alice.glow","vendor":"alice","releases":[{}]}}"#, releases.join(","));
    let file = PackageFile::parse(text.as_bytes(), &glow()).unwrap();
    let index = Index::parse_cached(&index_json(1, NOW + 100, &package_json())).unwrap();
    let ec = |version: &str| App::new("effectcraft", "EffectCraft", version);
    let chosen = offer(&index, &file, &[ec("0.9.0")], "macos-aarch64");
    assert_eq!(chosen.best.map(|r| r.version.to_string()).as_deref(), Some("1.0.0"));
    let (held, why) = chosen.held.unwrap();
    assert_eq!((held.version.to_string(), why.to_string()), ("3.0.0".to_string(), "Needs EffectCraft 0.10 or later".to_string()));
    assert_eq!(offer(&index, &file, &[ec("0.10.0")], "macos-aarch64").best.map(|r| r.version.to_string()).as_deref(), Some("3.0.0"));
    assert_eq!(offer(&index, &file, &[ec("0.9.0")], "plan9-mips").best.map(|r| r.version.to_string()).as_deref(), Some("2.0.0"));
}

#[test]
fn a_download_whose_manifest_names_another_plugin_or_version_is_refused() {
    let dir = TempDir::new().unwrap();
    let archive = dir.path().join("glow.craftplugin");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
    zip.start_file("plugin.json", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(br#"{"id":"io.github.mallory.glow","name":"Glow","version":"1.0.0","api":3,"entry":{"wasm":"glow.wasm"}}"#).unwrap();
    zip.finish().unwrap();
    let wrong_id = checked_manifest(&archive, "io.github.alice.glow", &Version::parse("1.0.0").unwrap()).unwrap_err();
    assert_eq!(wrong_id, "the download is io.github.mallory.glow 1.0.0, not io.github.alice.glow 1.0.0");
    assert!(checked_manifest(&archive, "io.github.mallory.glow", &Version::parse("1.0.1").unwrap()).is_err());
    assert!(checked_manifest(&archive, "io.github.mallory.glow", &Version::parse("1.0.0").unwrap()).is_ok());
}
