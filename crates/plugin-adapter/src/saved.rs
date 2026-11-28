use std::collections::{BTreeMap, BTreeSet};

use craft_plugin::{PluginRef, Saved};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A plugin a document uses, as the document saves it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginUse {
    pub id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A plugin a document was saved with that this app does not have as saved: not installed (`installed` is `None`),
/// or installed as another version or another build of the same version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub saved: PluginUse,
    pub installed: Option<PluginUse>,
}

/// An item of a plugin as a document holds it while the plugin is missing: its reference and its values exactly
/// as they were written, so a save without the plugin loses nothing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Kept {
    pub reference: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub keys: Value,
}

impl Kept {
    pub fn new(reference: &PluginRef, params: Value, keys: Value) -> Kept {
        Kept { reference: reference.to_saved(), params, keys }
    }
}

/// The plugins a document uses and the references to their items, as saved with the document.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedRefs {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginUse>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
}

fn differs(saved: &PluginUse, installed: &PluginUse) -> bool {
    saved.version != installed.version || saved.digest.as_ref().zip(installed.digest.as_ref()).is_some_and(|(saved, installed)| saved != installed)
}

impl SavedRefs {
    pub fn plugin(&self, id: &str) -> Option<&PluginUse> {
        self.plugins.iter().find(|used| used.id == id)
    }

    /// The name to show for plugin `id` while it is not installed: the one saved, else the id.
    pub fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.plugin(id).and_then(|used| used.name.as_deref()).unwrap_or(id)
    }

    /// Reads an item id of the document: the saved form `plugin/item`, or an older `{plugin}.{item}` that a saved
    /// reference names or that starts with an installed or saved plugin id. Anything else stays [`Saved::Raw`].
    pub fn item<'a>(&'a self, text: &str, installed: impl IntoIterator<Item = &'a str>) -> Saved {
        let named = self.refs.iter().find_map(|saved| match PluginRef::parse_saved(saved, []) {
            Saved::Ref(found) if text.strip_prefix(found.plugin.as_str()).and_then(|rest| rest.strip_prefix('.')) == Some(found.item.as_str()) => {
                Some(found)
            }
            _ => None,
        });
        if let Some(found) = named {
            return Saved::Ref(found);
        }
        match PluginRef::parse_saved(text, installed.into_iter().chain(self.plugins.iter().map(|used| used.id.as_str()))) {
            Saved::Ref(mut found) if found.version.is_empty() => {
                found.version = self.plugin(&found.plugin).map(|used| used.version.clone()).unwrap_or_default();
                Saved::Ref(found)
            }
            read => read,
        }
    }

    /// What a save writes: one reference per item in use, each plugin as `installed` has it or else as it was
    /// saved before, and every saved reference this version could not read, unchanged.
    pub fn record(&self, in_use: impl IntoIterator<Item = PluginRef>, installed: impl Fn(&str) -> Option<PluginUse>) -> SavedRefs {
        let mut plugins = BTreeMap::new();
        let mut refs = BTreeSet::new();
        for mut item in in_use {
            if let Some(used) = installed(&item.plugin).or_else(|| self.plugin(&item.plugin).cloned()) {
                item.version = used.version.clone();
                plugins.entry(used.id.clone()).or_insert(used);
            }
            refs.insert(item.to_saved());
        }
        refs.extend(self.refs.iter().filter(|saved| matches!(PluginRef::parse_saved(saved, []), Saved::Raw(_))).cloned());
        SavedRefs { plugins: plugins.into_values().collect(), refs: refs.into_iter().collect() }
    }

    /// The saved plugins this app does not have as they were saved, for the notice shown when the document opens.
    pub fn missing(&self, installed: impl Fn(&str) -> Option<PluginUse>) -> Vec<Missing> {
        let found = self.plugins.iter().map(|saved| (saved, installed(&saved.id)));
        found
            .filter(|(saved, installed)| installed.as_ref().is_none_or(|installed| differs(saved, installed)))
            .map(|(saved, installed)| Missing { saved: saved.clone(), installed })
            .collect()
    }
}
