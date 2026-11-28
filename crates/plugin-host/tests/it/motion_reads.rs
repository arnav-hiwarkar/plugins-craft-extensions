use craft_plugin::Invoke;
use craft_plugin::doc::{self, DocEdit, DocInfo, DocOp, DocRead, DocValue, Key, LayerKind, Marker, PropPath, PropRef, Ref};
use craft_plugin::doc_core::{PropSpec, PropType, Unit, motion};
use craft_plugin_host::testing::{FakeDoc, TestPlugin};
use serde_json::{Value, json};

fn reads() -> craft_plugin::Plugin {
    craft_plugin::Plugin::new().command_on("read", "Read", |invoke: &Invoke| {
        let reads: Vec<DocRead> = serde_json::from_value(invoke.args.clone())?;
        Ok(serde_json::to_value(doc::read(reads)?)?)
    })
}

/// A fake document with one layer that has an effect with a keyed radius, a layer marker, and the layer selected.
fn document() -> (FakeDoc, PropRef) {
    let mut fake = FakeDoc::new();
    for kind in fake.schema.kinds.iter_mut().filter(|kind| kind.name == motion::EFFECT) {
        kind.props.push(PropSpec::new("radius", PropType::Number { unit: Unit::Pixels }).writable().animatable());
    }
    let solid = fake.add_layer("Solid", LayerKind::Null);
    let (_, glow) = fake.add_effect(solid, "acme.glow").unwrap();
    let radius = PropRef { layer: Ref::Id(solid), path: glow.join(&PropPath::from("radius")) };
    let key = |time: f64| Key { time, value: DocValue::Number(time * 10.0), ..Key::default() };
    let edit = DocEdit {
        label: "Set Up".into(),
        ops: vec![
            DocOp::SetValue { prop: radius.clone(), value: DocValue::Number(4.0) },
            DocOp::SetKeys { prop: radius.clone(), keys: vec![key(0.0), key(1.0)], replace: true },
            DocOp::SetMarker { comp: None, layer: Some(Ref::Id(solid)), marker: Marker { time: 2.0, duration: 0.5, comment: "Hit".into() } },
        ],
    };
    fake.edit(&edit, |_, _| Ok(Value::Null)).unwrap();
    fake.selection.layers = vec![solid];
    fake.selection.time = 1.5;
    (fake, radius)
}

fn read(read: DocRead) -> DocInfo {
    let manifest = craft_plugin::Manifest::parse(
        r#"{"id": "test.reads", "name": "Reads", "version": "1.0.0", "api": 3, "entry": {"wasm": "reads.wasm"}, "permissions": ["document.read"]}"#,
    )
    .unwrap();
    let plugin = TestPlugin::with_manifest(manifest, reads()).unwrap();
    plugin.set_doc(document().0);
    let answered = plugin.run("read", Invoke { args: json!([read]), ..Invoke::default() }).unwrap();
    let mut answers: Vec<DocInfo> = serde_json::from_value(answered).unwrap();
    answers.remove(0)
}

#[test]
fn a_comp_reads_back_through_the_motion_family() {
    let DocInfo::Comp(comp) = read(DocRead::Comp { comp: None }) else { panic!("a comp") };
    let fake = FakeDoc::new();
    assert_eq!(comp, fake.comp, "the active comp, read as protocol values and raised back");
    let DocInfo::Project { comps, .. } = read(DocRead::Project) else { panic!("a project") };
    assert_eq!(comps, [fake.comp]);
}

#[test]
fn props_read_back_as_paths_with_the_effect_as_a_group() {
    let (_, radius) = document();
    let DocInfo::Props(props) = read(DocRead::Props {
        layer: match radius.layer {
            Ref::Id(layer) => layer,
            Ref::Made { .. } => panic!("an existing layer"),
        },
        under: None,
        depth: 0,
        time: None,
    }) else {
        panic!("props")
    };
    let group = props.iter().find(|prop| prop.group && prop.uid > 0).expect("the effect is a group with its number");
    assert!(group.uid > 0 && radius.path.0.starts_with(&group.path.0), "{props:?}");
    let found = props.iter().find(|prop| prop.path == radius.path).expect("the radius under its effect");
    assert_eq!((found.value.clone(), found.group), (Some(DocValue::Number(4.0)), false));
}

#[test]
fn keys_read_back_on_an_effect_property() {
    let (_, radius) = document();
    let DocInfo::Keys(keys) = read(DocRead::Keys { props: vec![radius.clone()] }) else { panic!("keys") };
    assert_eq!(keys[0].prop, radius);
    assert_eq!(
        keys[0].keys.iter().map(|key| (key.time, key.value.clone())).collect::<Vec<_>>(),
        [(0.0, DocValue::Number(0.0)), (1.0, DocValue::Number(10.0))]
    );
}

#[test]
fn the_selection_names_the_active_comp_its_layers_and_the_time() {
    let (fake, _) = document();
    let DocInfo::Selection(selected) = read(DocRead::Selection) else { panic!("a selection") };
    assert_eq!((selected.comp, selected.layers, selected.time), (Some(fake.comp.id), fake.selection.layers, 1.5));
}

#[test]
fn a_layers_markers_read_back() {
    let (fake, _) = document();
    let layer = fake.layers()[0].id;
    let DocInfo::Markers(markers) = read(DocRead::Markers { comp: None, layer: Some(layer) }) else { panic!("markers") };
    assert_eq!(markers, [Marker { time: 2.0, duration: 0.5, comment: "Hit".into() }]);
    let DocInfo::Markers(comp) = read(DocRead::Markers { comp: None, layer: None }) else { panic!("markers") };
    assert!(comp.is_empty());
}

#[test]
fn own_effect_is_none_outside_an_effect_call() {
    assert_eq!(read(DocRead::Effect { instance: 1 }), DocInfo::Effect(None));
}
