use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use craft_plugin::{MAX_DATA_KEY, MAX_DATA_PER_PLUGIN, MAX_DATA_VALUE};
use craft_plugin_adapter::DataBag;

fn bytes(text: &str) -> Option<Arc<[u8]>> {
    Some(text.as_bytes().into())
}

#[test]
fn plugin_data_is_kept_apart_by_plugin_and_goes_through_a_saved_document_unchanged() {
    let mut bag = DataBag::default();
    bag.set("acme.glow", "look", bytes("fooba"), 0).unwrap();
    bag.set("acme.glow", "empty", bytes(""), 0).unwrap();
    bag.set("other.fx", "look", Some(Arc::from((0u8..=255).collect::<Vec<_>>())), 0).unwrap();
    assert_eq!(bag.get("acme.glow", "look").map(|value| &value[..]), Some(&b"fooba"[..]));
    assert_eq!(bag.get("other.fx", "look").map(|value| value.len()), Some(256));
    assert_eq!(bag.get("acme.glow", "missing"), None);
    assert_eq!(bag.keys("acme.glow").collect::<Vec<_>>(), ["empty", "look"]);
    assert_eq!(bag.size("acme.glow"), "look".len() + "fooba".len() + "empty".len());

    let saved = serde_json::to_value(&bag).unwrap();
    assert_eq!(saved["acme.glow"]["look"], "Zm9vYmE=", "the form EffectCraft projects already hold");
    assert_eq!(serde_json::from_value::<DataBag>(saved).unwrap(), bag);
    assert!(serde_json::from_str::<DataBag>(r#"{"acme.glow": {"look": "Zm9v=mE="}}"#).is_err());
    assert!(serde_json::from_str::<DataBag>(r#"{"acme.glow": {"look": "Zm9"}}"#).is_err());

    bag.set("other.fx", "look", None, 0).unwrap();
    assert_eq!(bag.keys("other.fx").count(), 0);
    bag.set("acme.glow", "look", None, 0).unwrap();
    bag.set("acme.glow", "empty", None, 0).unwrap();
    assert!(bag.is_empty(), "a plugin with nothing left is not saved");
}

#[test]
fn plugin_data_is_held_to_the_kits_limits() {
    let mut bag = DataBag::default();
    assert!(bag.set("acme.glow", &"k".repeat(MAX_DATA_KEY + 1), bytes("v"), 0).is_err());
    assert!(bag.set("acme.glow", "big", Some(vec![0u8; MAX_DATA_VALUE + 1].into()), 0).is_err());
    assert!(bag.set("acme.glow", "small", bytes("v"), MAX_DATA_PER_PLUGIN).is_err(), "what it holds elsewhere in the document counts");
    assert!(bag.is_empty(), "a refused write leaves nothing behind");
    assert!(bag.set("acme.glow", "small", bytes("v"), MAX_DATA_PER_PLUGIN - 16).is_ok());
}

fn hashed(bag: &DataBag) -> u64 {
    let mut hasher = DefaultHasher::new();
    bag.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn equal_plugin_data_hashes_the_same_in_any_order_and_a_changed_value_does_not() {
    let entries = [("other.fx", "size", "4"), ("acme.glow", "look", "soft"), ("acme.glow", "amount", "2")];
    let filled = |order: [usize; 3]| {
        let mut bag = DataBag::default();
        for at in order {
            let (plugin, key, value) = entries[at];
            bag.set(plugin, key, bytes(value), 0).unwrap();
        }
        bag
    };
    let (one, other) = (filled([0, 1, 2]), filled([2, 1, 0]));
    assert_eq!(hashed(&one), hashed(&other));
    let listed: Vec<_> = one.iter().map(|(plugin, held)| (plugin, held.keys().map(String::as_str).collect::<Vec<_>>())).collect();
    assert_eq!(listed, [("acme.glow", vec!["amount", "look"]), ("other.fx", vec!["size"])]);

    let mut changed = other.clone();
    changed.set("acme.glow", "look", bytes("hard"), 0).unwrap();
    assert_ne!(hashed(&changed), hashed(&one));
}
