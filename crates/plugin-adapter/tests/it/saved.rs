use craft_plugin::{PluginRef, Saved};
use craft_plugin_adapter::{Kept, Missing, PluginUse, SavedRefs};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Document {
    plugins: SavedRefs,
    effects: Vec<Kept>,
}

fn glow(version: &str, digest: &str) -> PluginUse {
    PluginUse { id: "acme.glow".into(), version: version.into(), digest: Some(digest.into()), name: Some("Glow".into()) }
}

fn in_use(document: &Document, installed: &[&str]) -> Vec<PluginRef> {
    let read = |kept: &Kept| match document.plugins.item(&kept.reference, installed.iter().copied()) {
        Saved::Ref(found) => Some(found),
        Saved::Raw(_) => None,
    };
    document.effects.iter().filter_map(read).collect()
}

#[test]
fn a_missing_plugin_reference_keeps_its_params_and_name_through_save_and_load() {
    let bloom = PluginRef::new("acme.glow", "bloom", "1.2.0");
    let effect =
        Kept::new(&bloom, json!({"radius": 0.1 + 0.2, "mode": "soft", "tint": [1.0, 0.5, 0.25]}), json!({"radius": [[0.0, 1.5], [2.0, 3.25]]}));
    let with_plugin = |id: &str| (id == "acme.glow").then(|| glow("1.2.0", "aa11"));
    let saved = SavedRefs { refs: vec!["a ref from a newer app@@".into()], ..Default::default() };
    let first = Document { plugins: saved.record([bloom.clone()], with_plugin), effects: vec![effect.clone()] };
    assert_eq!(first.plugins.plugins, [glow("1.2.0", "aa11")]);
    assert!(first.plugins.refs.contains(&"acme.glow/bloom@1.2.0".to_string()));

    let written = serde_json::to_string(&first).unwrap();
    let opened: Document = serde_json::from_str(&written).unwrap();
    let without_plugin = |_: &str| None;
    assert_eq!(opened.plugins.missing(without_plugin), [Missing { saved: glow("1.2.0", "aa11"), installed: None }]);
    assert_eq!(opened.plugins.name("acme.glow"), "Glow");
    assert_eq!(in_use(&opened, &[]), [bloom.clone()]);

    let again = Document { plugins: opened.plugins.record(in_use(&opened, &[]), without_plugin), effects: opened.effects };
    assert_eq!(again, first, "a save without the plugin keeps its name, version, digest, references and values");
    assert_eq!(serde_json::to_string(&again).unwrap(), written);
    assert!(again.plugins.refs.contains(&"a ref from a newer app@@".to_string()), "a reference this version cannot read is kept");
    assert_eq!(again.effects, [effect]);
}

#[test]
fn an_older_item_id_is_read_through_the_saved_plugins_and_references() {
    let refs = SavedRefs { plugins: vec![glow("1.2.0", "aa11")], refs: vec!["acme.tools.extra/warp.fast@2.0.0".into()] };
    assert_eq!(refs.item("acme.glow.bloom", []), Saved::Ref(PluginRef::new("acme.glow", "bloom", "1.2.0")));
    assert_eq!(refs.item("acme.tools.extra.warp.fast", ["acme.tools"]), Saved::Ref(PluginRef::new("acme.tools.extra", "warp.fast", "2.0.0")));
    assert_eq!(refs.item("blur.gaussian", []), Saved::Raw("blur.gaussian".into()), "an id no plugin claims is not a plugin's");
    assert_eq!(refs.item("other.fx.spin", ["other.fx"]), Saved::Ref(PluginRef::new("other.fx", "spin", "")));
    assert_eq!(refs.name("other.fx"), "other.fx");
}

#[test]
fn a_plugin_installed_as_another_version_or_build_is_named_with_what_is_installed() {
    let refs = SavedRefs { plugins: vec![glow("1.2.0", "aa11")], refs: vec![] };
    let installed = |use_: PluginUse| move |_: &str| Some(use_.clone());
    assert_eq!(refs.missing(installed(glow("1.2.0", "aa11"))), []);
    assert_eq!(refs.missing(installed(PluginUse { digest: None, ..glow("1.2.0", "") })), [], "no digest to compare");
    for other in [glow("1.3.0", "aa11"), glow("1.2.0", "bb22")] {
        assert_eq!(refs.missing(installed(other.clone())), [Missing { saved: glow("1.2.0", "aa11"), installed: Some(other) }]);
    }
}
