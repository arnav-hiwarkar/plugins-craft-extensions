use craft_plugin::Invoke;
use craft_plugin::doc::{self, DocEdit, DocInfo, DocOp, DocRead, DocValue, Key, LayerKind, Marker, PropPath, PropRef, Ref};
use craft_plugin::doc_core::{CatalogueItem, CatalogueKind};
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

fn catalogue() -> craft_plugin::Plugin {
    craft_plugin::Plugin::new().command_on("list", "List", |invoke: &Invoke| {
        let kinds: std::collections::BTreeSet<CatalogueKind> = serde_json::from_value(invoke.args.clone())?;
        Ok(serde_json::to_value(craft_plugin::doc_core::read(vec![craft_plugin::doc_core::DocRead::Catalogue { kinds }])?)?)
    })
}

#[test]
fn catalogue_lists_built_in_and_plugin_effects_once() {
    let manifest =
        craft_plugin::Manifest::parse(r#"{"id": "test.catalogue", "name": "Catalogue", "version": "1.0.0", "api": 3, "entry": {"wasm": "c.wasm"}}"#)
            .unwrap();
    let plugin = TestPlugin::with_manifest(manifest, catalogue()).unwrap();
    let item = |id: &str, kind, owner: Option<&str>| CatalogueItem {
        id: id.into(),
        name: id.into(),
        category: "Blur".into(),
        kind,
        owner: owner.map(str::to_string),
        apply_prop: None,
    };
    let mut fake = FakeDoc::new();
    fake.catalogue = vec![
        item("app.blur", CatalogueKind::Effect, None),
        item("acme.glow", CatalogueKind::Effect, Some("acme.glow")),
        item("acme.glow", CatalogueKind::Effect, Some("acme.glow")),
        item("layer.precompose", CatalogueKind::Command, None),
        item("warm", CatalogueKind::Preset, Some("acme.looks")),
    ];
    plugin.set_doc(fake);
    let list = |kinds: Value| -> Vec<CatalogueItem> {
        let answered = plugin.run("list", Invoke { args: kinds, ..Invoke::default() }).unwrap();
        let [craft_plugin::doc_core::DocInfo::Catalogue(items)]: [craft_plugin::doc_core::DocInfo; 1] = serde_json::from_value(answered).unwrap()
        else {
            panic!("a catalogue")
        };
        items
    };
    let effects = list(json!(["effect"]));
    assert_eq!(
        effects.iter().map(|item| (item.id.as_str(), item.owner.as_deref())).collect::<Vec<_>>(),
        [("app.blur", None), ("acme.glow", Some("acme.glow"))]
    );
    assert_eq!(list(json!(["command", "preset"])).len(), 2, "a plugin with no permission reads what the app can run");
}

struct Lut;

impl craft_plugin::Effect for Lut {
    fn spec(&self) -> craft_plugin::EffectSpec {
        use craft_plugin::{FileKind, Param, ParamRef, Read};
        craft_plugin::EffectSpec::new("lut", "LUT", "Colour")
            .param(Param::file("table", "Table", FileKind::Lut, &["cube"]))
            .reads([Read::File(ParamRef("table".into()))])
    }

    fn layout(&self, _cx: &craft_plugin::Cx) -> craft_plugin::Layout {
        craft_plugin::Layout::pointwise()
    }

    fn render(&self, cx: &craft_plugin::Cx, frame: &mut craft_plugin::Frame) -> craft_plugin::Result<()> {
        let table = cx.file("table")?;
        let first = f32::from(table.first().copied().unwrap_or(0));
        frame.pixels.iter_mut().for_each(|pixel| *pixel = [table.len() as f32, first, 0.0, 1.0]);
        Ok(())
    }
}

fn lut() -> craft_plugin::Plugin {
    craft_plugin::Plugin::new().effect(Lut)
}

#[test]
fn a_file_param_is_read_at_render_and_keyed_by_its_digest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("warm.cube");
    std::fs::write(&path, b"LUT_1D_SIZE 2").unwrap();
    let saved = craft_plugin_host::file_ref(&path).unwrap();
    let manifest =
        craft_plugin::Manifest::parse(r#"{"id": "test.lut", "name": "LUT", "version": "1.0.0", "api": 3, "entry": {"wasm": "lut.wasm"}}"#).unwrap();
    let plugin = TestPlugin::with_manifest(manifest, lut()).unwrap();
    let render = |file: &craft_plugin::FileRef| plugin.render("lut").size(2, 1).float().set("table", craft_plugin::Value::File(file.clone())).run();
    let drawn = render(&saved).unwrap();
    assert_eq!(drawn.at(0, 0), [13.0, f32::from(b'L'), 0.0, 1.0], "the effect read the file with no files.read permission");

    std::fs::write(&path, b"LUT_1D_SIZE 3").unwrap();
    let changed = render(&saved).unwrap_err();
    assert!(changed.contains("changed since it was saved"), "{changed}");
    let resaved = craft_plugin_host::file_ref(&path).unwrap();
    assert_ne!(resaved.digest, saved.digest);

    let spec = craft_plugin::Effect::spec(&Lut);
    let key = |file: &craft_plugin::FileRef| {
        let params = std::collections::BTreeMap::from([("table".to_string(), craft_plugin::Value::File(file.clone()))]);
        let cx = craft_plugin::RasterCx { params, size: [2, 1], scale: 1.0, ..Default::default() };
        craft_plugin_host::cache_key(&spec, &cx, &mut crate::Recorder::default())
    };
    assert_ne!(key(&saved), key(&resaved), "a changed file is a new cache key");
    assert_eq!(key(&resaved), key(&resaved));
}

#[test]
fn the_fake_document_says_which_keys_are_on_a_path_how_long_it_is_and_what_an_automatic_ease_comes_to() {
    use craft_plugin::doc_core::{self as core, NodeRef};

    let mut fake = FakeDoc::new();
    let layer = NodeRef(fake.add_layer("Solid", LayerKind::Null).0);
    let key = |time: f64, value: DocValue| Key { time, value, auto_bezier: true, ..Key::default() };
    let point = |x: f64, y: f64| DocValue::List(vec![x, y]);
    let mut leaving_sideways = key(0.0, point(0.0, 0.0));
    leaving_sideways.spatial = Some([[0.0; 3], [0.0, 60.0, 0.0]]);
    let positions = [leaving_sideways, key(1.0, point(30.0, 40.0)), key(3.0, point(90.0, 120.0))];
    let opacities = [key(0.0, DocValue::Number(0.0)), key(1.0, DocValue::Number(10.0)), key(4.0, DocValue::Number(40.0))];
    let write = |fake: &mut FakeDoc, prop: &str, keys: Vec<core::Key>| {
        let op = core::DocOp::SetKeys { node: layer.into(), prop: prop.into(), keys, replace: true };
        fake.apply_edit(&core::DocEdit { label: "Key".into(), ops: vec![op] }, |_, _| Ok(Value::Null)).unwrap();
    };
    let read = |fake: &FakeDoc, prop: &str| {
        let mut answers = fake.read(&[core::DocRead::Keys { node: layer, prop: prop.into() }]).unwrap();
        let core::DocInfo::Keys(keys) = answers.remove(0) else { panic!("keys") };
        keys
    };
    write(&mut fake, "transform/position", positions.iter().map(motion::key).collect());
    write(&mut fake, "transform/opacity", opacities.iter().map(motion::key).collect());

    let position = read(&fake, "transform/position");
    let path: Vec<motion::KeyInfo> = position.iter().map(motion::key_info).collect();
    assert!(path.iter().all(|info| info.spatial), "{path:?}");
    assert!(path[0].path_length > Some(51.0), "a curved segment is longer than its chord of 50: {path:?}");
    assert!((path[1].path_length.unwrap() - 100.0).abs() < 1e-6 && path[2].path_length.is_none(), "{path:?}");
    let auto = path[1].auto_ease.as_deref().unwrap();
    assert!(auto.len() == 1 && (auto[0][1].speed - 50.0).abs() < 1e-9, "one ease along the path, from key 0 to key 2: {auto:?}");
    assert!(path[0].auto_ease.is_none() && path[2].auto_ease.is_none(), "an end key plays its stored ease");

    let opacity: Vec<motion::KeyInfo> = read(&fake, "transform/opacity").iter().map(motion::key_info).collect();
    assert!(opacity.iter().all(|info| !info.spatial && info.path_length.is_none()), "{opacity:?}");
    assert!((opacity[1].auto_ease.as_deref().unwrap()[0][0].speed - 10.0).abs() < 1e-9, "{opacity:?}");

    write(&mut fake, "transform/position", position.clone());
    assert_eq!(read(&fake, "transform/position"), position, "keys written back with their info read the same");
}
