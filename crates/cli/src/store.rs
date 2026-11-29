use craft_ext_core::catalogue::{Index, PackageFile, Release};
use craft_ext_core::id::{AppId, ExtensionId};
use craft_ext_core::signature::{PublicKey, SecretKey, verify};
use craft_ext_market::{Catalogue, Curl, MarketError, Offer, checked_manifest, index_url, keys, offer, sha256_hex};
use craft_ext_store::location::{Os, root_for};
use craft_ext_store::{App, Origin, Registry, Source};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const USAGE: &str = "craft-ext store index keygen --out <file>
craft-ext store index build --bundles <dir> --out <dir> --key <seed-file> --vendor <login> [--github-id N] [--tier official|verified|community]
craft-ext store index sign --key <seed-file> [--dir <dist>]
craft-ext store index verify --pub <hex> [--dir <dist>]
craft-ext store install <file|id> --app <app> --app-version <version> [--suite <dir>] [--index <url>]
craft-ext store list --app <app> --app-version <version> [--suite <dir>]
craft-ext store enable <id> --digest <hex> --app <app> --app-version <version> [--full-access] [--suite <dir>]
craft-ext store disable <id> --app <app> --app-version <version> [--suite <dir>]";

type Outcome = Result<String, String>;

const FLAGS: [&str; 1] = ["full-access"];

pub(crate) fn run(args: &[OsString]) -> crate::Result<()> {
    if matches!(args, []) || matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let args = args.iter().map(|arg| arg.to_str().ok_or("store arguments must be valid UTF-8")).collect::<Result<Vec<_>, _>>()?;
    println!("{}", dispatch(&args)?);
    Ok(())
}

struct Args<'a> {
    words: Vec<&'a str>,
    options: Vec<(&'a str, &'a str)>,
}

impl<'a> Args<'a> {
    fn parse(args: &[&'a str]) -> Result<Args<'a>, String> {
        let mut words = Vec::new();
        let mut options = Vec::new();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            match arg.strip_prefix("--") {
                Some(name) if FLAGS.contains(&name) => options.push((name, "")),
                Some(name) => options.push((name, iter.next().copied().ok_or_else(|| format!("--{name} needs a value"))?)),
                None => words.push(*arg),
            }
        }
        Ok(Args { words, options })
    }

    fn opt(&self, name: &str) -> Option<&'a str> {
        self.options.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    }

    fn need(&self, name: &str) -> Result<&'a str, String> {
        self.opt(name).ok_or_else(|| format!("--{name} is required\n{USAGE}"))
    }

    fn suite(&self) -> Result<PathBuf, String> {
        match self.opt("suite") {
            Some(dir) => Ok(PathBuf::from(dir)),
            None => root_for(Os::current(), |name| std::env::var(name).ok()).map_err(|e| e.to_string()),
        }
    }

    fn app(&self) -> Result<App, String> {
        let app = self.need("app")?;
        AppId::new(app).map_err(|e| format!("{app}: {e}"))?;
        let version = self.need("app-version")?;
        craft_ext_core::version::Version::parse(version).map_err(|e| format!("--app-version {version}: {e}"))?;
        Ok(App::new(app, app, version))
    }

    fn registry(&self) -> Result<Registry, String> {
        let app = self.app()?;
        let suite = self.suite()?;
        let mut registry = Registry::for_app(&suite, &app);
        match catalogue(self, &suite).cached() {
            Ok(index) => registry.set_revocations(index.revocations),
            Err(MarketError::NoCache) => {}
            Err(e) => return Err(format!("the plugin catalogue cache is damaged, so its revocations are unknown; refresh it ({e})")),
        }
        Ok(registry)
    }
}

fn dispatch(args: &[&str]) -> Outcome {
    let a = Args::parse(args)?;
    match a.words.as_slice() {
        ["index", "keygen"] => keygen(Path::new(a.need("out")?)),
        ["index", "build"] => build_index(&a),
        ["index", "sign"] => sign(&dist(&a), Path::new(a.need("key")?)),
        ["index", "verify"] => verify_dist(&dist(&a), a.need("pub")?),
        ["install", what] => install(&a, what),
        ["list"] => list(&a),
        ["enable", id] => enable(&a, id),
        ["disable", id] => {
            a.registry()?.disable(id).map_err(|e| e.to_string())?;
            Ok(format!("{id} disabled in {}", registry_app(&a)))
        }
        _ => Err(USAGE.to_string()),
    }
}

/// Approves the build the person saw, named by its digest, and full access only when they ask for it.
fn enable(a: &Args<'_>, id: &str) -> Outcome {
    let digest = a.need("digest")?;
    let mut registry = a.registry()?;
    let bundle = find(&registry, id)?;
    let manifest = &bundle.manifest;
    let full = a.opt("full-access").is_some();
    if !full && !manifest.has_wasm() && !manifest.is_data_only() {
        return Err(format!("{id} {} has only a native build, which runs with full access; add --full-access to enable it", manifest.version));
    }
    let approved = if full { registry.approve_choosing(&bundle, digest, true) } else { registry.approve_digest(&bundle, digest) };
    approved.map_err(|e| e.to_string())?;
    Ok(format!("{id} {} enabled in {}", manifest.version, registry_app(a)))
}

fn registry_app<'a>(a: &Args<'a>) -> &'a str {
    a.opt("app").unwrap_or_default()
}

fn dist(a: &Args<'_>) -> PathBuf {
    PathBuf::from(a.opt("dir").unwrap_or("dist"))
}

fn keygen(out: &Path) -> Outcome {
    let seed = random_seed()?;
    let key = SecretKey::from_seed(seed);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(out).map_err(|e| format!("{}: {e}", out.display()))?;
    std::io::Write::write_all(&mut file, hex_seed(&seed).as_bytes()).map_err(|e| e.to_string())?;
    Ok(format!("public key {}\nadd it to craft_ext_core::TRUSTED_KEYS", key.public().to_hex()))
}

#[cfg(not(target_family = "wasm"))]
fn random_seed() -> Result<[u8; 32], String> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| e.to_string())?;
    Ok(seed)
}

#[cfg(target_family = "wasm")]
fn random_seed() -> Result<[u8; 32], String> {
    Err("keys are made on a desktop".into())
}

fn hex_seed(seed: &[u8; 32]) -> String {
    seed.iter().map(|b| format!("{b:02x}")).collect()
}

fn sign(dist: &Path, key: &Path) -> Outcome {
    let seed = std::fs::read_to_string(key).map_err(|e| format!("{}: {e}", key.display()))?;
    let key = SecretKey::from_hex(&seed).map_err(|e| e.to_string())?;
    let index = std::fs::read(dist.join("index.json")).map_err(|e| format!("{}: {e}", dist.display()))?;
    let parsed = Index::parse_cached(&index).map_err(|e| e.to_string())?;
    std::fs::write(dist.join("index.json.sig"), key.sign(&index)).map_err(|e| e.to_string())?;
    Ok(format!("signed serial {} with {}", parsed.serial, key.public().to_hex()))
}

const THIRTY_DAYS: u64 = 30 * 24 * 60 * 60;

fn civil_date(unix: u64) -> String {
    let z = (unix / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn build_index(a: &Args<'_>) -> Outcome {
    let bundles = Path::new(a.need("bundles")?);
    let key = Path::new(a.need("key")?);
    let vendor = a.need("vendor")?;
    let github_id: u64 = a.opt("github-id").map_or(Ok(0), str::parse).map_err(|_| "--github-id must be a number".to_string())?;
    let tier = a.opt("tier").unwrap_or("community");
    let out = Path::new(a.need("out")?);
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let out = out.canonicalize().map_err(|e| e.to_string())?;
    let mut folders: Vec<PathBuf> = std::fs::read_dir(bundles)
        .map_err(|e| format!("{}: {e}", bundles.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.join(craft_plugin::MANIFEST_FILE).is_file())
        .collect();
    folders.sort();
    if folders.is_empty() {
        return Err(format!("{} has no plugin folders", bundles.display()));
    }
    let issued = now();
    let published = civil_date(issued);
    let mut packages: BTreeMap<String, (serde_json::Value, Vec<Release>)> = BTreeMap::new();
    for folder in folders {
        let (archive, manifest) = crate::pack::pack_to(&folder, |m| out.join("packages").join(&m.id).join(format!("{}.craftplugin", m.version)))
            .map_err(|e| format!("{}: {e}", folder.display()))?;
        let bytes = std::fs::read(&archive).map_err(|e| e.to_string())?;
        let sha256 = sha256_hex(&bytes);
        let url = format!("packages/{}/{}.craftplugin", manifest.id, manifest.version);
        let assets: Vec<serde_json::Value> = if manifest.entry.native.is_empty() {
            vec![serde_json::json!({ "platform": null, "url": url, "sha256": sha256, "size": bytes.len() })]
        } else {
            manifest.entry.native.keys().map(|p| serde_json::json!({ "platform": p, "url": url, "sha256": sha256, "size": bytes.len() })).collect()
        };
        let release: Release = serde_json::from_value(serde_json::json!({
            "version": manifest.version, "tag": format!("v{}", manifest.version), "commit": "0", "published": published,
            "assets": assets, "api": manifest.api, "apps": manifest.apps, "manifest": manifest,
        }))
        .map_err(|e| format!("{}: {e}", manifest.id))?;
        let apps: Vec<String> = if manifest.apps.is_empty() { vec!["effectcraft".into()] } else { manifest.apps.keys().cloned().collect() };
        let kinds: Vec<&str> =
            [(manifest.has_wasm(), "effect"), (!manifest.contributes.presets.is_empty(), "preset"), (!manifest.contributes.luts.is_empty(), "lut")]
                .into_iter()
                .filter_map(|(on, kind)| on.then_some(kind))
                .collect();
        let summary = serde_json::json!({
            "id": manifest.id, "name": manifest.name,
            "summary": if manifest.description.is_empty() { &manifest.name } else { &manifest.description },
            "vendor": vendor, "repo": format!("https://github.com/{vendor}/{}", manifest.id.rsplit('.').next().unwrap_or(&manifest.id)),
            "kinds": kinds, "apps": apps, "native": !manifest.entry.native.is_empty(),
            "license": if manifest.license.is_empty() { "MIT" } else { &manifest.license },
            "latest": manifest.version, "updated": published, "file_sha256": "", "file_size": 0,
        });
        packages.entry(manifest.id.clone()).or_insert((summary, Vec::new())).1.push(release);
    }
    let mut rows = Vec::new();
    for (id, (mut summary, releases)) in packages {
        let ext_id = ExtensionId::new(&id).map_err(|e| format!("{id}: {e}"))?;
        let latest = releases.iter().map(|r| r.version).max().ok_or("a package has no releases")?;
        let file = PackageFile { schema: 1, id: ext_id, vendor: vendor.to_string(), releases };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        std::fs::write(out.join("packages").join(format!("{id}.json")), &bytes).map_err(|e| e.to_string())?;
        summary["latest"] = serde_json::json!(latest);
        summary["file_sha256"] = serde_json::json!(sha256_hex(&bytes));
        summary["file_size"] = serde_json::json!(bytes.len());
        rows.push(summary);
    }
    let count = rows.len();
    let index = serde_json::json!({
        "schema": 1, "serial": issued, "issued": issued, "expires": issued + THIRTY_DAYS,
        "vendors": [{ "login": vendor, "github_id": github_id, "name": vendor, "tier": tier }],
        "packages": rows, "revocations": [],
    });
    let bytes = serde_json::to_vec_pretty(&index).map_err(|e| e.to_string())?;
    Index::parse_cached(&bytes).map_err(|e| e.to_string())?;
    std::fs::write(out.join("index.json"), &bytes).map_err(|e| e.to_string())?;
    sign(&out, key)?;
    Ok(format!("built {count} packages into {}\nuse CRAFT_PLUGIN_INDEX=file://{}/index.json", out.display(), out.display()))
}

fn verify_dist(dist: &Path, public: &str) -> Outcome {
    let key = PublicKey::from_hex(public).map_err(|e| e.to_string())?;
    let read = |name: &str| std::fs::read(dist.join(name)).map_err(|e| format!("{name}: {e}"));
    let (index, sig) = (read("index.json")?, read("index.json.sig")?);
    verify(&index, &sig, &[key]).map_err(|e| e.to_string())?;
    let parsed = Index::parse_cached(&index).map_err(|e| e.to_string())?;
    Ok(format!("signature ok, serial {}, expires {}", parsed.serial, parsed.expires))
}

fn catalogue(a: &Args<'_>, suite: &Path) -> Catalogue<Curl> {
    let keys = match a.opt("pub").map(PublicKey::from_hex) {
        Some(Ok(key)) => vec![key],
        _ => keys(),
    };
    Catalogue::new(Curl::default(), a.opt("index").map_or_else(index_url, str::to_string), keys, suite.join(craft_ext_store::CATALOGUE_DIR))
}

fn install(a: &Args<'_>, what: &str) -> Outcome {
    let mut registry = a.registry()?;
    let path = Path::new(what);
    if path.exists() {
        let bundle = registry.install(path).map_err(|e| e.to_string())?;
        return Ok(installed(&bundle, "a file"));
    }
    let id = ExtensionId::new(what).map_err(|e| format!("{what}: not a file and not a plugin id ({e})"))?;
    let app = a.app()?;
    let suite = a.suite()?;
    let market = catalogue(a, &suite);
    let snapshot = market.snapshot(now()).map_err(|e| e.to_string())?;
    if !snapshot.fresh {
        return Err("Can't reach the plugin catalogue; installs need a fresh catalogue".into());
    }
    let index = snapshot.index;
    registry.set_revocations(index.revocations.clone());
    let row = index.package(&id).ok_or_else(|| format!("{id} is not in the catalogue"))?;
    let file: PackageFile = market.package_file(row).map_err(|e| e.to_string())?;
    let platform = craft_plugin::native_target();
    let release = match offer(&index, &file, std::slice::from_ref(&app), &platform) {
        Offer { best: Some(release), .. } => release,
        Offer { held: Some((held, why)), .. } => return Err(format!("{id} {}: {why}", held.version)),
        Offer { .. } => return Err(format!("{id} has no release for {} on {platform}", app.id)),
    };
    let asset = release.asset_for(&platform).ok_or_else(|| format!("{id} {} has no file for {platform}", release.version))?;
    let download = market.download(asset, &row.repo, &suite.join("downloads")).map_err(|e| e.to_string())?;
    checked_manifest(download.path(), id.as_str(), &release.version)?;
    let bundle = registry.install_from_store(download.path(), Origin::store(&download.archive_sha256, &row.vendor)).map_err(|e| e.to_string())?;
    Ok(installed(&bundle, "the store"))
}

fn installed(bundle: &craft_ext_store::Bundle, from: &str) -> String {
    let (id, version) = (&bundle.manifest.id, &bundle.manifest.version);
    let digest = bundle.folder_digest().unwrap_or_default();
    format!("installed {id} {version} from {from}; enable it with `enable {id} --digest {digest}`")
}

fn list(a: &Args<'_>) -> Outcome {
    let registry = a.registry()?;
    let mut lines = Vec::new();
    for bundle in registry.bundles().map_err(|e| e.to_string())? {
        let bundle = bundle.map_err(|e| e.to_string())?;
        let id = &bundle.manifest.id;
        let state = match registry.grants(&bundle) {
            Ok(_) => "enabled".to_string(),
            Err(refusal) => format!("off: {refusal}"),
        };
        let origin = registry.origin(id).map_err(|e| e.to_string())?;
        let source = if origin.is_some_and(|o| o.source == Source::Store) { "store" } else { "file" };
        let pending = registry.pending(id).map_err(|e| e.to_string())?;
        let waiting = pending.map(|newer| format!(", {} waiting for approval", newer.manifest.version)).unwrap_or_default();
        let current = registry.current(id).map_err(|e| e.to_string())?;
        let digest = current.as_ref().and_then(craft_ext_store::Bundle::folder_digest).unwrap_or_default();
        let newer = current.filter(|current| current.manifest.version != bundle.manifest.version);
        let of = newer.map(|current| format!(" of {}", current.manifest.version)).unwrap_or_default();
        lines.push(format!("{id} {} ({source}) {state}{waiting}, digest{of} {digest}", bundle.manifest.version));
    }
    Ok(if lines.is_empty() { "no plugins installed".into() } else { lines.join("\n") })
}

fn find(registry: &Registry, id: &str) -> Result<craft_ext_store::Bundle, String> {
    registry.current(id).map_err(|e| e.to_string())?.ok_or_else(|| format!("{id} is not installed"))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn call(args: &[&str]) -> Outcome {
        dispatch(args)
    }

    #[test]
    fn keygen_sign_and_verify_round_trip_and_a_changed_index_fails() {
        let dir = TempDir::new().unwrap();
        let key = dir.path().join("catalogue.key");
        let dist = dir.path().join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../ext-core/tests/fixtures/index.json"), dist.join("index.json")).unwrap();
        let made = call(&["index", "keygen", "--out", key.to_str().unwrap()]).unwrap();
        let public = made.split_whitespace().nth(2).unwrap().to_string();
        assert!(call(&["index", "keygen", "--out", key.to_str().unwrap()]).is_err(), "an existing key is never overwritten");
        call(&["index", "sign", "--key", key.to_str().unwrap(), "--dir", dist.to_str().unwrap()]).unwrap();
        let ok = call(&["index", "verify", "--pub", &public, "--dir", dist.to_str().unwrap()]).unwrap();
        assert!(ok.starts_with("signature ok, serial 2"), "{ok}");
        let path = dist.join("index.json");
        let text = std::fs::read_to_string(&path).unwrap().replace("\"serial\": 2", "\"serial\": 3");
        std::fs::write(&path, text).unwrap();
        assert!(call(&["index", "verify", "--pub", &public, "--dir", dist.to_str().unwrap()]).is_err());
    }

    #[test]
    fn index_build_makes_a_signed_file_catalogue_that_downloads_and_installs() {
        let dir = TempDir::new().unwrap();
        let bundles = dir.path().join("bundles");
        let plugin = bundles.join("glow");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.json"),
            r#"{"id":"io.github.alice.glow","name":"Glow","version":"1.0.0","api":3,"entry":{"wasm":"glow.wasm"},"apps":{"effectcraft":">=0.1"}}"#,
        )
        .unwrap();
        std::fs::write(plugin.join("glow.wasm"), b"\0asm\x01\0\0\0").unwrap();
        let key = dir.path().join("dev.key");
        let made = call(&["index", "keygen", "--out", key.to_str().unwrap()]).unwrap();
        let public = made.split_whitespace().nth(2).unwrap().to_string();
        let out = dir.path().join("dist");
        call(&[
            "index",
            "build",
            "--bundles",
            bundles.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
            "--vendor",
            "alice",
        ])
        .unwrap();
        assert!(out.join("packages/io.github.alice.glow/1.0.0.craftplugin").is_file());
        let package: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("packages/io.github.alice.glow.json")).unwrap()).unwrap();
        assert_eq!(package["releases"][0]["assets"][0]["url"], "packages/io.github.alice.glow/1.0.0.craftplugin");
        assert!(call(&["index", "verify", "--pub", &public, "--dir", out.to_str().unwrap()]).unwrap().starts_with("signature ok"));
        let suite = dir.path().join("suite");
        let url = format!("file://{}/index.json", out.canonicalize().unwrap().display());
        let installed = call(&[
            "install",
            "io.github.alice.glow",
            "--app",
            "effectcraft",
            "--app-version",
            "0.10.0",
            "--suite",
            suite.to_str().unwrap(),
            "--index",
            &url,
            "--pub",
            &public,
        ])
        .unwrap();
        assert!(installed.starts_with("installed io.github.alice.glow 1.0.0 from the store"), "{installed}");
    }

    fn listed_digest(suite: &str) -> String {
        let listing = call(&["list", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", suite]).unwrap();
        listing.rsplit(' ').next().unwrap().to_string()
    }

    /// Installs a one-file plugin whose module is `module` under the entry `entry`.
    fn install_glow(suite: &str, version: &str, entry: serde_json::Value, module: &[u8]) {
        let source = TempDir::new().unwrap();
        let manifest = serde_json::json!({"id": "io.github.alice.glow", "name": "Glow", "version": version, "api": 3, "entry": entry});
        std::fs::write(source.path().join("plugin.json"), manifest.to_string()).unwrap();
        std::fs::write(source.path().join("glow.bin"), module).unwrap();
        call(&["install", source.path().to_str().unwrap(), "--app", "effectcraft", "--app-version", "0.10.0", "--suite", suite]).unwrap();
    }

    fn enable_glow(suite: &str, more: &[&str]) -> Outcome {
        let args = ["enable", "io.github.alice.glow", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", suite];
        call(&[&args[..], more].concat())
    }

    #[test]
    fn enable_refuses_a_bundle_whose_files_changed_since_listing() {
        let suite = TempDir::new().unwrap();
        let s = suite.path().to_str().unwrap();
        let wasm = serde_json::json!({"wasm": "glow.bin"});
        install_glow(s, "1.0.0", wasm.clone(), b"\0asm\x01\0\0\0");
        let seen = listed_digest(s);
        install_glow(s, "1.0.1", wasm, b"\0asm\x01\0\0\0changed");
        let refused = enable_glow(s, &["--digest", &seen]).unwrap_err();
        assert!(refused.contains(&seen[..12]), "{refused}");
        assert!(call(&["list", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap().contains("not been approved"));
        assert!(enable_glow(s, &[]).unwrap_err().contains("--digest is required"));
        enable_glow(s, &["--digest", &listed_digest(s)]).unwrap();
    }

    #[test]
    fn enable_refuses_a_native_only_bundle_without_full_access() {
        let suite = TempDir::new().unwrap();
        let s = suite.path().to_str().unwrap();
        let native = serde_json::json!({"native": {craft_plugin::native_target(): "glow.bin"}});
        install_glow(s, "1.0.0", native, b"a native library");
        let seen = listed_digest(s);
        let refused = enable_glow(s, &["--digest", &seen]).unwrap_err();
        assert!(refused.contains("--full-access"), "{refused}");
        assert!(call(&["list", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap().contains("not been approved"));
        enable_glow(s, &["--full-access", "--digest", &seen]).unwrap();
        assert!(call(&["list", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap().contains("(file) enabled"));
    }

    #[test]
    fn install_from_a_file_then_enable_per_app() {
        let suite = TempDir::new().unwrap();
        let source = TempDir::new().unwrap();
        let manifest = r#"{"id":"io.github.alice.glow","name":"Glow","version":"1.0.0","api":3,"entry":{"wasm":"glow.wasm"}}"#;
        std::fs::write(source.path().join("plugin.json"), manifest).unwrap();
        std::fs::write(source.path().join("glow.wasm"), b"\0asm\x01\0\0\0").unwrap();
        let s = suite.path().to_str().unwrap();
        let installed = call(&["install", source.path().to_str().unwrap(), "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap();
        assert!(installed.starts_with("installed io.github.alice.glow 1.0.0 from a file"), "{installed}");
        let seen = listed_digest(s);
        call(&["enable", "io.github.alice.glow", "--digest", &seen, "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap();
        let ec = call(&["list", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap();
        let pc = call(&["list", "--app", "photocraft", "--app-version", "0.1.0", "--suite", s]).unwrap();
        assert_eq!(ec, format!("io.github.alice.glow 1.0.0 (file) enabled, digest {seen}"));
        assert_eq!(pc, format!("io.github.alice.glow 1.0.0 (file) off: it has not been approved yet, digest {seen}"));
        call(&["disable", "io.github.alice.glow", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap();
        assert!(call(&["list", "--app", "effectcraft", "--app-version", "0.10.0", "--suite", s]).unwrap().contains("off: it is turned off, digest "));
        assert!(call(&["enable", "io.github.alice.glow", "--digest", &seen, "--app", "Bad App", "--app-version", "1.0.0", "--suite", s]).is_err());
    }
}
