//! A `Backend` over the real suite store and the signed catalogue.

use crate::backend::*;
use craft_ext_core::catalogue::{Asset, CatalogueError as IndexError, Index, PackageFile, PackageSummary, Release, Severity};
use craft_ext_core::id::ExtensionId;
use craft_ext_core::signature::PublicKey;
use craft_ext_core::tier::Tier as CoreTier;
use craft_ext_core::version::Version;
use craft_ext_market::{Catalogue, Curl, MarketError, Offer, checked_manifest, index_url, keys, none_runs, offer, sha256_reader};
use craft_ext_store::{App, Bundle, CATALOGUE_DIR, DOWNLOADS_DIR, Incompatible, Origin, Refusal, Registry, Source as OriginSource, location};
use craft_plugin::{Manifest, native_target};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const DOWNLOADS: &str = DOWNLOADS_DIR;
const ARCHIVE: &str = "craftplugin";
const REFRESH_EVERY: Duration = Duration::from_secs(30);
const MAX_TEXT_BYTES: u64 = 256 * 1024;
const UNREADABLE: &str = "the plugin's files could not be read, so it cannot be turned on; reinstall it";
const DAMAGED_CACHE: &str = "the plugin catalogue cache is damaged; refresh it";

/// The suite store as the manager sees it: one `Registry` per app over the shared plugin folder, and the signed
/// catalogue cached under `<suite>/catalogue/`. Every release downloaded is kept at
/// `<suite>/downloads/<id>/<version>.craftplugin` so a rollback needs no network.
pub struct StoreBackend {
    suite: PathBuf,
    apps: Vec<App>,
    registries: Vec<(String, Registry)>,
    catalogue: Catalogue<Curl>,
    revocations: Vec<craft_ext_core::catalogue::Revocation>,
    index: Option<(Instant, Index)>,
    packages: BTreeMap<String, (String, Result<PackageFile, String>)>,
}

impl From<&crate::AppInfo> for App {
    fn from(info: &crate::AppInfo) -> App {
        App::new(&info.id, &info.name, &info.version)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn eid(id: &str) -> Result<ExtensionId, String> {
    ExtensionId::new(id).map_err(|e| format!("{id} is not a plugin id: {e}"))
}

fn tier(tier: CoreTier) -> Tier {
    match tier {
        CoreTier::Official => Tier::Official,
        CoreTier::Verified => Tier::Verified,
        CoreTier::Community => Tier::Community,
        CoreTier::Local | CoreTier::Dev => Tier::Local,
    }
}

fn revocation(r: &craft_ext_core::catalogue::Revocation) -> Revocation {
    let kind = match r.severity {
        Severity::Advisory => RevocationKind::Warn,
        Severity::BlockNew => RevocationKind::Block,
        Severity::Disable => RevocationKind::Disable,
    };
    Revocation { kind, reason: r.reason.clone() }
}

fn permissions(manifest: &Manifest) -> Vec<Permission> {
    manifest
        .permissions
        .iter()
        .map(|p| Permission { id: p.name().to_string(), reason: manifest.reasons.get(p).cloned().unwrap_or_default() })
        .collect()
}

fn needs_full_access(manifest: &Manifest) -> bool {
    !manifest.has_wasm() && !manifest.is_data_only()
}

fn catalogue_error(e: MarketError) -> CatalogueError {
    match e {
        MarketError::NoCache => CatalogueError::Offline,
        other => CatalogueError::Failed(other.to_string()),
    }
}

impl StoreBackend {
    /// The store under `suite_root` for these apps at their versions, with the published catalogue and the pinned
    /// keys. It offers, installs, updates and turns on only releases an app can run.
    pub fn open(suite_root: PathBuf, apps: Vec<App>) -> Result<Self, String> {
        Self::open_with(suite_root, apps, &index_url(), keys())
    }

    /// The store in this machine's default suite folder.
    pub fn open_default(apps: Vec<App>) -> Result<Self, String> {
        let root = location::default_root().map_err(|e| e.to_string())?;
        Self::open(root, apps)
    }

    /// Like [`StoreBackend::open`] with another catalogue address and keys, for tests and local catalogues.
    pub fn open_with(suite_root: PathBuf, apps: Vec<App>, index_url: &str, keys: Vec<PublicKey>) -> Result<Self, String> {
        if apps.is_empty() {
            return Err("the store needs at least one app".to_string());
        }
        std::fs::create_dir_all(&suite_root).map_err(|e| format!("could not open the plugin store: {e}"))?;
        let catalogue = Catalogue::new(Curl::default(), index_url, keys, suite_root.join(CATALOGUE_DIR));
        let revocations = catalogue.cached().map(|index| index.revocations).unwrap_or_default();
        let mut backend = Self { suite: suite_root, apps, registries: Vec::new(), catalogue, revocations, index: None, packages: BTreeMap::new() };
        backend.reload();
        Ok(backend)
    }

    /// Grows whenever any app or the launcher installs, removes or changes consent; poll it and reload on change.
    pub fn generation(&self) -> u64 {
        self.registries.first().and_then(|(_, r)| r.generation().ok()).unwrap_or(0)
    }

    fn reload(&mut self) {
        self.registries = self
            .apps
            .iter()
            .map(|app| {
                let mut registry = Registry::for_app(&self.suite, app);
                registry.know_apps(&self.apps);
                registry.set_revocations(self.revocations.clone());
                (app.id.clone(), registry)
            })
            .collect();
    }

    /// The index and whether it was fetched recently rather than read from the saved copy.
    fn index(&mut self) -> Result<(Index, bool), MarketError> {
        if let Some((at, index)) = &self.index
            && at.elapsed() < REFRESH_EVERY
        {
            return Ok((index.clone(), true));
        }
        let snapshot = self.catalogue.snapshot(now())?;
        self.revocations = snapshot.index.revocations.clone();
        for (_, registry) in &mut self.registries {
            registry.set_revocations(self.revocations.clone());
        }
        if snapshot.fresh {
            self.index = Some((Instant::now(), snapshot.index.clone()));
        }
        Ok((snapshot.index, snapshot.fresh))
    }

    /// The index an install relies on: fetched just now, or a cached copy that has not expired.
    fn install_index(&mut self) -> Result<Index, String> {
        let (index, _) = self.index().map_err(|e| e.to_string())?;
        if index.is_expired(now()) {
            return Err(IndexError::Expired.to_string());
        }
        Ok(index)
    }

    /// Reads the revocations of the verified catalogue cache again, so a mutation sees what any app last
    /// cached. No cache means no revocations are known; a damaged cache refuses the mutation.
    fn load_revocations(&mut self) -> Result<(), String> {
        self.revocations = match self.catalogue.cached() {
            Ok(index) => index.revocations,
            Err(MarketError::NoCache) => Vec::new(),
            Err(_) => return Err(DAMAGED_CACHE.to_string()),
        };
        for (_, registry) in &mut self.registries {
            registry.set_revocations(self.revocations.clone());
        }
        Ok(())
    }

    fn registry(&mut self, app: &str) -> Result<&mut Registry, String> {
        self.registries.iter_mut().find(|(id, _)| id == app).map(|(_, r)| r).ok_or_else(|| format!("{app} does not use this plugin store"))
    }

    fn shared(&mut self) -> &mut Registry {
        &mut self.registries[0].1
    }

    /// The version the store offers: the one installed last, or the one a rollback chose.
    fn bundle(&self, id: &str) -> Result<Bundle, String> {
        self.registries[0].1.current(id).map_err(|e| e.to_string())?.ok_or_else(|| format!("{id} is not installed"))
    }

    /// The bundle digest of `bundle`'s folder, only when its files still hash to it.
    fn digest_of(bundle: &Bundle) -> Option<String> {
        let named = bundle.folder_digest()?;
        (bundle.digest().ok()? == named).then_some(named)
    }

    fn package_file(&mut self, row: &PackageSummary) -> Result<PackageFile, String> {
        let key = row.id.as_str().to_string();
        if let Some((sha, read)) = self.packages.get(&key)
            && sha == &row.file_sha256
        {
            return read.clone();
        }
        let read = self.catalogue.package_file(row).map_err(|why| format!("could not read the catalogue entry for {key}: {why}"));
        self.packages.insert(key, (row.file_sha256.clone(), read.clone()));
        read
    }

    fn retried_package_file(&mut self, row: &PackageSummary) -> Result<PackageFile, String> {
        self.packages.retain(|id, (_, read)| read.is_ok() || id != row.id.as_str());
        self.package_file(row)
    }

    /// The manifest the catalogue recorded for the newest release of `row`, from a package file already in memory.
    fn listed_manifest(&self, row: &PackageSummary, index: &Index) -> Option<Manifest> {
        let (sha, read) = self.packages.get(row.id.as_str())?;
        if sha != &row.file_sha256 {
            return None;
        }
        let offer = self.offer(read.as_ref().ok()?, index);
        let value = offer.best.or(offer.held.map(|(r, _)| r))?.manifest.as_ref()?;
        Manifest::parse(&value.to_string()).ok()
    }

    fn offer<'a>(&self, file: &'a PackageFile, index: &Index) -> Offer<'a> {
        offer(index, file, &self.apps, &native_target())
    }

    fn archive_path(&self, id: &str, version: &str) -> PathBuf {
        self.suite.join(DOWNLOADS).join(id).join(format!("{version}.{ARCHIVE}"))
    }

    fn cached_versions(&self, id: &str) -> Vec<(Version, PathBuf)> {
        let Ok(entries) = std::fs::read_dir(self.suite.join(DOWNLOADS).join(id)) else { return Vec::new() };
        let mut found: Vec<(Version, PathBuf)> = entries
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|e| e == ARCHIVE))
            .filter_map(|p| Some((Version::parse(p.file_stem()?.to_str()?).ok()?, p)))
            .collect();
        found.sort();
        found
    }

    fn keep(&self, id: &str, version: &str, from: &Path) -> Result<PathBuf, String> {
        let dest = self.archive_path(id, version);
        let dir = dest.parent().ok_or("no downloads folder")?;
        let failed = |e: std::io::Error| format!("could not keep the download: {e}");
        std::fs::create_dir_all(dir).map_err(failed)?;
        let mut staging = tempfile::NamedTempFile::new_in(dir).map_err(failed)?;
        std::fs::File::open(from).and_then(|mut from| std::io::copy(&mut from, staging.as_file_mut())).map_err(failed)?;
        staging.persist(&dest).map_err(|e| failed(e.error))?;
        Ok(dest)
    }

    /// Downloads the newest release an app in scope can run into a private file, checks it, installs exactly that
    /// file (for an update, as one change that moves covered apps that can run it, and only while the installed
    /// one it updates is still current), and keeps a copy for rollback. An update is refused with the reason when
    /// the only newer releases are ones no app in scope can run.
    fn fetch_release(&mut self, id: &str, update: Option<&Bundle>) -> Result<(), String> {
        let above = update.map(|bundle| Version::parse(&bundle.manifest.version).map_err(|e| e.to_string())).transpose()?;
        let eid = eid(id)?;
        let index = self.install_index()?;
        self.load_revocations()?;
        let row = index.package(&eid).cloned().ok_or_else(|| format!("{id} is not in the catalogue"))?;
        let file = self.retried_package_file(&row)?;
        let offer = self.offer(&file, &index);
        let release = match (offer.best.filter(|r| above.is_none_or(|have| r.version > have)), offer.held) {
            (Some(release), _) => release.clone(),
            (None, Some((held, why))) => return Err(format!("{id} {}: {why}", held.version)),
            (None, None) if above.is_some() => return Ok(()),
            (None, None) => return Err(format!("{id} has no release for these apps on this computer")),
        };
        let asset = release.asset_for(&native_target()).ok_or_else(|| format!("{id} has no file for this computer"))?;
        let download = self.catalogue.download(asset, &row.repo, &self.suite.join(DOWNLOADS)).map_err(|e| e.to_string())?;
        let manifest = checked_manifest(download.path(), id, &release.version)?;
        let origin = Origin::store(&download.archive_sha256, &row.vendor);
        match update.and_then(Bundle::installation) {
            Some(installation) => self.shared().update_from_store(download.path(), origin, installation).map(|_| ()),
            None if update.is_some() => return Err(format!("{id} is not installed")),
            None => self.shared().install_from_store(download.path(), origin).map(|_| ()),
        }
        .map_err(|e| e.to_string())?;
        self.keep(id, &manifest.version, download.path())?;
        self.reload();
        Ok(())
    }

    /// A copy of a kept download in a file only this process opens, so what is checked is what is unpacked.
    fn private_copy(&self, archive: &Path) -> Result<tempfile::NamedTempFile, String> {
        let mut copy = tempfile::NamedTempFile::new_in(self.suite.join(DOWNLOADS)).map_err(|e| format!("could not read the kept download: {e}"))?;
        std::fs::File::open(archive)
            .and_then(|mut from| std::io::copy(&mut from, copy.as_file_mut()))
            .and_then(|_| copy.as_file().sync_all())
            .map_err(|e| format!("could not read the kept download: {e}"))?;
        Ok(copy)
    }

    /// The archive sha256 of a kept download, after checking its size and sha256 against `asset` and its
    /// manifest against `id` and `version`.
    fn check_kept(archive: &Path, asset: &Asset, id: &str, version: &Version) -> Result<String, String> {
        let size = std::fs::metadata(archive).map_err(|e| e.to_string())?.len();
        if size != asset.size {
            return Err(format!("the kept download is {size} bytes but the catalogue says {}", asset.size));
        }
        let sha = std::fs::File::open(archive).and_then(|mut f| sha256_reader(&mut f)).map_err(|e| e.to_string())?;
        if !sha.eq_ignore_ascii_case(&asset.sha256) {
            return Err("the kept download does not match the catalogue".to_string());
        }
        checked_manifest(archive, id, version)?;
        Ok(sha)
    }

    fn card(&self, bundle: &Bundle, index: Option<&Index>, origin: &Origin) -> Card {
        let manifest = &bundle.manifest;
        let id = ExtensionId::new(&manifest.id).ok();
        let listed = id.as_ref().zip(index);
        let tier_of = match origin.source {
            OriginSource::File => Tier::Local,
            OriginSource::Store => listed.map_or(Tier::Community, |(id, index)| tier(index.tier_of(id))),
        };
        Card {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            author: manifest.author.clone(),
            tier: tier_of,
            summary: manifest.description.clone(),
            permissions: permissions(manifest),
            permissions_known: true,
            full_access: needs_full_access(manifest),
            apps: manifest.apps.keys().cloned().collect(),
            revocation: self.registries[0].1.revocation_of(bundle).ok().flatten().map(revocation),
            incompatible: none_runs(&self.apps, |app| app.runs(manifest)).map(|why| why.to_string()),
            held: None,
            fetch_problem: None,
        }
    }

    fn plugin(&mut self, bundle: &Bundle, digest: Option<String>, index: Option<&Index>) -> Result<Plugin, String> {
        let manifest = &bundle.manifest;
        let origin = self.registries[0].1.origin(&manifest.id).map_err(|e| e.to_string())?.unwrap_or_else(Origin::file);
        let mut card = self.card(bundle, index, &origin);
        let installed = Version::parse(&manifest.version).ok();
        let versions = self.registries[0].1.versions(&manifest.id).map_err(|e| e.to_string())?;
        let present = versions.into_iter().filter_map(|b| Version::parse(&b.manifest.version).ok());
        let previous_version = installed
            .and_then(|have| self.cached_versions(&manifest.id).into_iter().map(|(v, _)| v).chain(present).filter(|v| *v < have).max())
            .map(|v| v.to_string());
        let (update, held) = match (index, installed, ExtensionId::new(&manifest.id)) {
            (Some(index), Some(have), Ok(id)) if origin.source == OriginSource::Store => {
                let read = index.package(&id).cloned().map(|row| self.package_file(&row)).transpose();
                card.fetch_problem = read.as_ref().err().cloned();
                let file = read.ok().flatten();
                let offer = file.as_ref().map(|file| self.offer(file, index));
                let update = offer.as_ref().and_then(|o| o.best).map(|r| r.version).filter(|v| *v > have);
                let held = offer.and_then(|o| o.held).filter(|(r, _)| r.version > have);
                (update, held.map(|(r, why)| Held { version: r.version.to_string(), reason: why.to_string() }))
            }
            _ => (None, None),
        };
        let update = update.map(|v| v.to_string());
        card.held = held;
        let cannot_run = self.apps.iter().filter_map(|app| app.runs(manifest).err().map(|why| (app.id.clone(), why.to_string()))).collect();
        let mut enabled = Vec::new();
        let mut problems = Vec::new();
        for (app, registry) in &self.registries {
            let Some(consent) = registry.consent(&manifest.id) else { continue };
            if !consent.enabled {
                continue;
            }
            let Some(approved) = &consent.approved else { continue };
            enabled.push(AppEnable {
                app: app.clone(),
                version: approved.version.clone(),
                granted: consent.granted.iter().map(|p| p.name().to_string()).collect(),
                full_access: consent.unsandboxed.is_some(),
            });
            let Some(loaded) = registry.bundle(&manifest.id).map_err(|e| e.to_string())? else { continue };
            let message = match registry.approved(&loaded) {
                Err(Refusal::Changed(why)) => Some((format!("Its files changed since you approved them ({why})"), Fix::Reinstall)),
                Err(Refusal::Quarantined(why)) => Some((format!("Turned off because {why}"), Fix::Disable)),
                _ => None,
            };
            if let Some((message, fix)) = message {
                problems.push(PluginProblem { app: Some(app.clone()), message, fix });
            }
        }
        let installation = bundle.installation().map(str::to_string);
        Ok(Plugin { card, previous_version, update, settings_panel: manifest.settings.clone(), digest, installation, enabled, problems, cannot_run })
    }
}

impl Backend for StoreBackend {
    fn generation(&self) -> u64 {
        StoreBackend::generation(self)
    }

    fn installed(&mut self) -> Result<Vec<Plugin>, String> {
        self.reload();
        let index = self.index().ok().map(|(index, _)| index);
        let shared = &self.registries[0].1;
        let mut bundles = Vec::new();
        for loaded in shared.bundles().map_err(|e| e.to_string())?.into_iter().flatten() {
            if let Some(current) = shared.current(&loaded.manifest.id).map_err(|e| e.to_string())? {
                let digest = Self::digest_of(&current);
                bundles.push((current, digest));
            }
        }
        bundles.into_iter().map(|(bundle, digest)| self.plugin(&bundle, digest, index.as_ref())).collect()
    }

    fn catalogue(&mut self) -> Result<Listing, CatalogueError> {
        let (index, fresh) = self.index().map_err(catalogue_error)?;
        let saved_age = (!fresh).then(|| now().saturating_sub(index.issued));
        let cards = index
            .packages
            .iter()
            .map(|row| {
                let file = self.package_file(row);
                let offer = file.as_ref().ok().map(|file| self.offer(file, &index));
                let best = offer.as_ref().and_then(|o| o.best);
                let held = offer.as_ref().and_then(|o| o.held.as_ref());
                let version = best.or(held.map(|(r, _)| *r)).map_or(row.latest, |r| r.version);
                let reason = |(_, why): &(&Release, Incompatible)| why.to_string();
                let known = self.listed_manifest(row, &index);
                Card {
                    id: row.id.as_str().to_string(),
                    name: row.name.clone(),
                    version: version.to_string(),
                    author: index.vendor(&row.vendor).map_or_else(|| row.vendor.clone(), |v| v.name.clone()),
                    tier: tier(index.tier_of(&row.id)),
                    summary: row.summary.clone(),
                    permissions: known.as_ref().map(permissions).unwrap_or_default(),
                    permissions_known: known.is_some(),
                    full_access: row.native,
                    apps: row.apps.iter().map(|a| a.as_str().to_string()).collect(),
                    revocation: index.revocation(&row.id, version, None).map(revocation),
                    incompatible: held.filter(|_| best.is_none()).map(reason),
                    held: held.filter(|_| best.is_some()).map(|h| Held { version: h.0.version.to_string(), reason: reason(h) }),
                    fetch_problem: file.as_ref().err().cloned(),
                }
            })
            .collect();
        Ok(Listing { cards, saved_age })
    }

    fn install(&mut self, source: Source) -> Result<String, String> {
        self.reload();
        match source {
            Source::Catalogue(id) => {
                self.fetch_release(&id, None)?;
                Ok(id)
            }
            Source::File(path) => {
                self.load_revocations()?;
                self.shared().install(&path).map(|b| b.manifest.id).map_err(|e| e.to_string())
            }
        }
    }

    fn uninstall(&mut self, id: &str) -> Result<(), String> {
        self.reload();
        eid(id)?;
        self.bundle(id)?;
        self.shared().uninstall(id).map_err(|e| e.to_string())?;
        self.reload();
        for (_, kept) in self.cached_versions(id) {
            let _ = std::fs::remove_file(kept);
        }
        let _ = std::fs::remove_dir(self.suite.join(DOWNLOADS).join(id));
        Ok(())
    }

    fn enable(&mut self, id: &str, app: &str, grants: &[String], full_access: bool) -> Result<(), String> {
        let digest = self.bundle(id)?.folder_digest();
        self.enable_seen(id, app, grants, full_access, digest.as_deref())
    }

    /// Approves exactly the version with `digest` for `app`, the one the consent sheet showed; the store refuses
    /// it unless that folder's files still hash to it.
    fn enable_seen(&mut self, id: &str, app: &str, grants: &[String], full_access: bool, digest: Option<&str>) -> Result<(), String> {
        self.enable_shown(id, app, grants, full_access, digest, None)
    }

    /// Approves exactly the version with `digest` in the `installation` the sheet showed (the current one when the
    /// caller has none); the store refuses it unless that folder's files still hash to it and the plugin was not
    /// removed and installed again since.
    fn enable_shown(
        &mut self,
        id: &str,
        app: &str,
        grants: &[String],
        full_access: bool,
        digest: Option<&str>,
        installation: Option<&str>,
    ) -> Result<(), String> {
        let digest = digest.ok_or(UNREADABLE)?;
        self.reload();
        self.load_revocations()?;
        let bundle = self.shared().version(id, digest).map_err(|e| e.to_string())?;
        let bundle = match installation {
            Some(shown) => bundle.shown_in(shown),
            None => bundle,
        };
        let manifest = &bundle.manifest;
        if !manifest.permissions.iter().all(|p| grants.iter().any(|g| g == p.name())) {
            return Err("A plugin is turned on with every permission it asks for, or not at all".to_string());
        }
        if needs_full_access(manifest) && !full_access {
            return Err("This plugin needs full access to run".to_string());
        }
        let native = manifest.has_wasm() && full_access && manifest.can_choose_unsandboxed();
        self.registry(app)?.approve_choosing(&bundle, digest, native).map_err(|e| e.to_string())
    }

    fn disable(&mut self, id: &str, app: &str) -> Result<(), String> {
        self.reload();
        self.registry(app)?.disable(id).map_err(|e| e.to_string())
    }

    fn update(&mut self, id: &str) -> Result<(), String> {
        self.reload();
        let installed = self.bundle(id)?;
        self.fetch_release(id, Some(&installed))
    }

    /// Points the store back at the newest version older than the current one: a version still installed (an app
    /// may still run it), otherwise the verified kept download. Apps whose consent covers it move back to it.
    fn rollback(&mut self, id: &str) -> Result<(), String> {
        self.reload();
        let eid = eid(id)?;
        let bundle = self.bundle(id)?;
        let have = Version::parse(&bundle.manifest.version).map_err(|e| e.to_string())?;
        self.load_revocations()?;
        let versions = self.shared().versions(id).map_err(|e| e.to_string())?;
        let present = versions.into_iter().rfind(|b| Version::parse(&b.manifest.version).is_ok_and(|v| v < have));
        if let Some(older) = present
            && let Some(digest) = Self::digest_of(&older)
        {
            let revoked = self.registries[0].1.revocation_of(&older).map_err(|e| e.to_string())?;
            if let Some(r) = revoked.filter(|r| r.severity >= Severity::BlockNew) {
                return Err(format!("{id} {}: {}", older.manifest.version, r.reason));
            }
            self.shared().roll_back(id, &digest).map_err(|e| e.to_string())?;
            self.reload();
            return Ok(());
        }
        let (version, archive) =
            self.cached_versions(id).into_iter().rfind(|(v, _)| *v < have).ok_or_else(|| "No earlier version downloaded".to_string())?;
        let index = self.install_index()?;
        self.load_revocations()?;
        let row = index.package(&eid).cloned().ok_or_else(|| format!("{id} is not in the catalogue"))?;
        let file = self.retried_package_file(&row)?;
        let release = file.releases.iter().find(|r| r.version == version).ok_or_else(|| format!("{id} {version} is no longer in the catalogue"))?;
        let asset = release.asset_for(&native_target()).ok_or_else(|| format!("{id} {version} has no file for this computer"))?;
        let private = self.private_copy(&archive)?;
        let sha = Self::check_kept(private.path(), asset, id, &version).inspect_err(|_| {
            let _ = std::fs::remove_file(&archive);
        })?;
        self.shared().install_and_rebind(private.path(), Origin::store(&sha, &row.vendor)).map_err(|e| e.to_string())?;
        self.reload();
        Ok(())
    }

    fn text(&mut self, id: &str, kind: TextKind) -> Option<String> {
        let bundle = self.bundle(id).ok()?;
        let path = match kind {
            TextKind::Help => bundle.manifest.help.as_ref()?,
            TextKind::Changes => bundle.manifest.changes.as_ref()?,
        };
        let file = bundle.dir.join(path);
        if std::fs::metadata(&file).ok()?.len() > MAX_TEXT_BYTES {
            return None;
        }
        std::fs::read_to_string(file).ok()
    }
}
