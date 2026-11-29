use std::collections::BTreeMap;
use std::sync::Arc;

use craft_plugin_host::data::{self, Data};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The data plugins keep in one place of a document (the document itself, or one of its nodes), by plugin and
/// key. It is saved as `{plugin: {key: base64}}`, and equal bags hash the same, however they were filled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct DataBag(BTreeMap<String, Data>);

impl DataBag {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each plugin that holds data here with its keys and values, plugins and keys in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Data)> {
        self.0.iter().map(|(plugin, held)| (plugin.as_str(), held))
    }

    pub fn get(&self, plugin: &str, key: &str) -> Option<&Arc<[u8]>> {
        self.0.get(plugin)?.get(key)
    }

    pub fn keys(&self, plugin: &str) -> impl Iterator<Item = &str> {
        self.0.get(plugin).into_iter().flat_map(|held| held.keys().map(String::as_str))
    }

    /// The bytes `plugin` holds here, to pass as `elsewhere` when it writes in another place of the document.
    pub fn size(&self, plugin: &str) -> usize {
        self.0.get(plugin).map_or(0, data::size)
    }

    /// Writes or, with `None`, removes `plugin`'s `key`, within the kit's limits on a key, a value, the keys in
    /// one place and one plugin's data in a document; `elsewhere` is what the plugin holds in the document's
    /// other places.
    pub fn set(&mut self, plugin: &str, key: &str, value: Option<Arc<[u8]>>, elsewhere: usize) -> Result<(), String> {
        let place = self.0.entry(plugin.to_string()).or_default();
        let written = data::write(place, elsewhere, key, value);
        if place.is_empty() {
            self.0.remove(plugin);
        }
        written
    }
}

fn letter(six: u32) -> char {
    let six = (six & 63) as u8;
    char::from(match six {
        0..=25 => b'A' + six,
        26..=51 => b'a' + six - 26,
        52..=61 => b'0' + six - 52,
        62 => b'+',
        _ => b'/',
    })
}

fn six(letter: u8) -> Option<u32> {
    Some(u32::from(match letter {
        b'A'..=b'Z' => letter - b'A',
        b'a'..=b'z' => letter - b'a' + 26,
        b'0'..=b'9' => letter - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    }))
}

fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().fold(0u32, |group, byte| group << 8 | u32::from(*byte)) << (8 * (3 - chunk.len()));
        for place in 0..4 {
            text.push(if place <= chunk.len() { letter(group >> (18 - 6 * place)) } else { '=' });
        }
    }
    text
}

fn decode(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if !text.len().is_multiple_of(4) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    for (index, chunk) in text.chunks(4).enumerate() {
        let padding = chunk.iter().rev().take_while(|letter| **letter == b'=').count();
        if padding > 2 || (padding > 0 && (index + 1) * 4 != text.len()) {
            return None;
        }
        let mut group = 0u32;
        for letter in chunk.iter().take(4 - padding) {
            group = group << 6 | six(*letter)?;
        }
        group <<= 6 * padding;
        bytes.extend(group.to_be_bytes().iter().skip(1).take(3 - padding));
    }
    Some(bytes)
}

impl Serialize for DataBag {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let text: BTreeMap<&str, BTreeMap<&str, String>> =
            self.0.iter().map(|(plugin, held)| (plugin.as_str(), held.iter().map(|(key, value)| (key.as_str(), encode(value))).collect())).collect();
        text.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DataBag {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = BTreeMap::<String, BTreeMap<String, String>>::deserialize(deserializer)?;
        let read = |(plugin, held): (String, BTreeMap<String, String>)| {
            let held: Option<Data> = held.into_iter().map(|(key, value)| Some((key, decode(&value)?.into()))).collect();
            held.map(|held| (plugin.clone(), held)).ok_or_else(|| serde::de::Error::custom(format!("plug-in data of `{plugin}` is not base64")))
        };
        text.into_iter().filter(|(_, held)| !held.is_empty()).map(read).collect::<Result<_, _>>().map(DataBag)
    }
}
