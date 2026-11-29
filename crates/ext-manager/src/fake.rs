//! An in-memory `Backend` for tests and demos.

use crate::backend::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// In-memory store with a scripted catalogue.
#[derive(Debug, Default)]
pub struct FakeBackend {
    pub plugins: Vec<Plugin>,
    pub catalogue: Option<Vec<Card>>,
    pub releases: BTreeMap<String, Card>,
    pub history: BTreeMap<String, Card>,
    pub texts: BTreeMap<(String, TextKind), String>,
    /// The age the scripted catalogue reports, as if it were a saved copy.
    pub saved_age: Option<u64>,
    /// The store generation reported; shared, so a test can change the store while a runner owns it.
    pub generation: Arc<AtomicU64>,
}

impl FakeBackend {
    /// A card with no permissions, for building fixtures.
    pub fn card(id: &str, name: &str, version: &str) -> Card {
        Card {
            id: id.to_string(),
            name: name.to_string(),
            version: version.to_string(),
            author: "Author".to_string(),
            tier: Tier::Community,
            summary: format!("{name} summary"),
            permissions: Vec::new(),
            permissions_known: true,
            full_access: false,
            apps: Vec::new(),
            revocation: None,
            incompatible: None,
            held: None,
            fetch_problem: None,
        }
    }

    /// An installed plugin that is turned on nowhere.
    pub fn plugin(card: Card) -> Plugin {
        Plugin {
            card,
            previous_version: None,
            update: None,
            settings_panel: None,
            digest: None,
            installation: None,
            enabled: Vec::new(),
            problems: Vec::new(),
            cannot_run: BTreeMap::new(),
        }
    }

    fn find(&mut self, id: &str) -> Result<&mut Plugin, String> {
        self.plugins.iter_mut().find(|p| p.card.id == id).ok_or_else(|| format!("{id} is not installed"))
    }
}

impl Backend for FakeBackend {
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn installed(&mut self) -> Result<Vec<Plugin>, String> {
        let mut out = self.plugins.clone();
        for p in &mut out {
            p.update = self.releases.get(&p.card.id).filter(|r| r.version != p.card.version).map(|r| r.version.clone());
        }
        Ok(out)
    }

    fn catalogue(&mut self) -> Result<Listing, CatalogueError> {
        let cards = self.catalogue.clone().ok_or(CatalogueError::Offline)?;
        Ok(Listing { cards, saved_age: self.saved_age })
    }

    fn install(&mut self, source: Source) -> Result<String, String> {
        let card = match source {
            Source::Catalogue(id) => {
                self.catalogue.as_ref().and_then(|c| c.iter().find(|c| c.id == id).cloned()).ok_or_else(|| format!("{id} is not in the catalogue"))?
            }
            Source::File(path) => {
                let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("local").to_string();
                Card { tier: Tier::Local, ..Self::card(&id, &id, "1.0.0") }
            }
        };
        let id = card.id.clone();
        self.plugins.retain(|p| p.card.id != id);
        self.plugins.push(Self::plugin(card));
        Ok(id)
    }

    fn uninstall(&mut self, id: &str) -> Result<(), String> {
        self.find(id)?;
        self.plugins.retain(|p| p.card.id != id);
        Ok(())
    }

    fn enable(&mut self, id: &str, app: &str, grants: &[String], full_access: bool) -> Result<(), String> {
        let plugin = self.find(id)?;
        let entry = AppEnable { app: app.to_string(), version: plugin.card.version.clone(), granted: grants.to_vec(), full_access };
        plugin.enabled.retain(|e| e.app != app);
        plugin.enabled.push(entry);
        Ok(())
    }

    fn disable(&mut self, id: &str, app: &str) -> Result<(), String> {
        self.find(id)?.enabled.retain(|e| e.app != app);
        Ok(())
    }

    fn update(&mut self, id: &str) -> Result<(), String> {
        let release = self.releases.get(id).cloned().ok_or_else(|| format!("no newer release of {id}"))?;
        let plugin = self.find(id)?;
        let old = std::mem::replace(&mut plugin.card, release);
        plugin.previous_version = Some(old.version.clone());
        let plugin_snapshot = plugin.clone();
        for e in &mut plugin.enabled {
            if !crate::model::is_wider(&plugin_snapshot, e) {
                e.version = plugin_snapshot.card.version.clone();
            }
        }
        self.history.insert(id.to_string(), old);
        Ok(())
    }

    fn rollback(&mut self, id: &str) -> Result<(), String> {
        let previous = self.history.remove(id).ok_or_else(|| format!("{id} has no previous version"))?;
        let plugin = self.find(id)?;
        plugin.card = previous;
        plugin.previous_version = None;
        for e in &mut plugin.enabled {
            e.version = plugin.card.version.clone();
        }
        Ok(())
    }

    fn text(&mut self, id: &str, kind: TextKind) -> Option<String> {
        self.texts.get(&(id.to_string(), kind)).cloned()
    }
}
