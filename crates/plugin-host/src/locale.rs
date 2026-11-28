use std::collections::BTreeMap;
use std::path::Path;
use std::sync::RwLock;

use craft_plugin::{Contributions, Manifest, Words};

static LOCALE: RwLock<String> = RwLock::new(String::new());

/// Sets the app's locale, such as `de` or `pt-BR`, for plugins loaded from now on. The default is `en`.
pub fn set_locale(locale: &str) {
    if let Ok(mut current) = LOCALE.write() {
        *current = locale.to_string();
    }
}

pub(crate) fn locale() -> String {
    LOCALE.read().ok().filter(|locale| !locale.is_empty()).map_or_else(|| "en".to_string(), |locale| locale.clone())
}

/// Replaces `"@key"` labels with the text from the plugin's string table for the app's locale, then its language,
/// then `en`, then the key itself. Returns the tables, kept to translate the plugin's replies, and a warning for each table
/// that could not be read.
pub(crate) fn localise(manifest: &Manifest, dir: &Path, contributions: &mut Contributions) -> (Words, Vec<String>) {
    if manifest.strings.is_empty() {
        return (Words::default(), Vec::new());
    }
    let locale = locale();
    let language = locale.split(['-', '_']).next().unwrap_or_default().to_string();
    let mut wanted: Vec<&str> = vec![&locale, &language, "en"];
    wanted.dedup();
    let mut warnings = Vec::new();
    let tables: Vec<BTreeMap<String, String>> = wanted
        .into_iter()
        .filter_map(|locale| manifest.strings.get(locale))
        .filter_map(|path| match read_table(&dir.join(path)) {
            Ok(table) => Some(table),
            Err(error) => {
                warnings.push(format!("string table `{path}` was not read: {error}; its labels show their keys"));
                None
            }
        })
        .collect();
    let words = Words::new(tables);
    contributions.localise(|key| words.get(key));
    (words, warnings)
}

fn read_table(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}
