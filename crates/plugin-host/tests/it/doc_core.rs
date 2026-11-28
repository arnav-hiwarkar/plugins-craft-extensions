use std::collections::BTreeMap;

use craft_plugin::doc_core::{
    Children, DocEdit, DocOp, DocRead, DocValue, Key, KindSpec, NodeRef, OpKind, PropSpec, PropType, Ref, Schema, Time, TimeBase, Unit,
};
use craft_plugin_host::doc_check::{check_edit, check_read, data_key};

const PAGE: NodeRef = NodeRef(1);
const GROUP: NodeRef = NodeRef(2);
const PATH: NodeRef = NodeRef(3);
const ARTBOARD: NodeRef = NodeRef(4);
const STYLE: NodeRef = NodeRef(5);

fn kind(name: &str, props: Vec<PropSpec>, children: Children, ops: &[OpKind]) -> KindSpec {
    KindSpec { name: name.into(), props, children, ops: ops.iter().copied().collect() }
}

fn schema(time: Option<TimeBase>) -> Schema {
    use OpKind::*;
    let holds = |kinds: &[&str]| Children::Of(kinds.iter().map(|kind| kind.to_string()).collect());
    let fill = PropType::Struct(vec![PropSpec::new("color", PropType::Color).writable(), PropSpec::new("blend", PropType::Text)]);
    let path = vec![
        PropSpec::new("name", PropType::Text).writable(),
        PropSpec::new("id", PropType::Int),
        PropSpec::new("opacity", PropType::Number { unit: Unit::Percent }).animatable(),
        PropSpec::new("origin", PropType::Point(2)).writable(),
        PropSpec::new("cap", PropType::Enum(vec!["butt".into(), "round".into()])).writable(),
        PropSpec::new("style", PropType::Ref("style".into())).writable(),
        PropSpec::new("fills", PropType::List(Box::new(fill))).writable(),
    ];
    let name = || vec![PropSpec::new("name", PropType::Text).writable()];
    Schema {
        app: "testcraft".into(),
        version: 1,
        kinds: vec![
            kind("page", name(), holds(&["group", "path", "artboard"]), &[Set, SetData]),
            kind("group", name(), holds(&["group", "path"]), &[Create, Delete, Move, Duplicate, Set, Select, SetData]),
            kind("path", path, Children::None, &[Create, Delete, Move, Duplicate, Set, SetKeys, Select, SetData]),
            kind("artboard", name(), Children::None, &[Create, Set]),
            kind("style", name(), Children::None, &[Create, Set]),
        ],
        time,
        families: vec![],
        reserved_data: vec!["testcraft.widget".into()],
    }
}

fn kind_of(node: NodeRef) -> Option<String> {
    let kind = match node {
        PAGE => "page",
        GROUP => "group",
        PATH => "path",
        ARTBOARD => "artboard",
        STYLE => "style",
        _ => return None,
    };
    Some(kind.into())
}

fn edit(ops: Vec<DocOp>) -> DocEdit {
    DocEdit { label: "Test".into(), ops }
}

fn checked(time: Option<TimeBase>, ops: Vec<DocOp>) -> Result<DocEdit, String> {
    check_edit(&schema(time), "acme.glow", &edit(ops), kind_of)
}

fn set(node: impl Into<Ref>, prop: &str, value: DocValue) -> DocOp {
    DocOp::Set { node: node.into(), prop: prop.into(), value }
}

fn create(kind: &str, parent: impl Into<Ref>) -> DocOp {
    DocOp::Create { kind: kind.into(), parent: parent.into(), index: None, props: vec![] }
}

fn made(step: u32) -> Ref {
    Ref::Made { made: step }
}

#[test]
fn an_edit_that_sets_an_unknown_prop_is_refused_before_the_app() {
    let text = |text: &str| DocValue::Text(text.into());
    let good = vec![
        set(PATH, "name", text("Outline")),
        set(PATH, "origin", DocValue::Point(vec![1.0, 2.0])),
        set(PATH, "cap", DocValue::Enum("round".into())),
        set(PATH, "style", DocValue::Node(Some(STYLE.into()))),
        set(PATH, "fills/0/color", DocValue::Color([1.0, 0.0, 0.0, 1.0])),
        set(PATH, "fills", DocValue::List(vec![DocValue::Struct(BTreeMap::from([("color".into(), DocValue::Color([0.0; 4]))]))])),
        DocOp::Command { id: "path.simplify".into(), params: serde_json::json!({"tolerance": 0.5}) },
    ];
    assert_eq!(checked(None, good.clone()), Ok(edit(good)), "a well-formed edit reaches the app as it was written");

    let refused = [
        set(PATH, "colour", text("red")),
        set(PATH, "id", DocValue::Int(9)),
        set(PATH, "name", DocValue::Number(1.0)),
        set(PATH, "opacity", DocValue::Number(f64::NAN)),
        set(PATH, "origin", DocValue::Point(vec![1.0, 2.0, 3.0])),
        set(PATH, "cap", DocValue::Enum("square".into())),
        set(PATH, "style", DocValue::Node(Some(GROUP.into()))),
        set(PATH, "fills/0/blend", text("multiply")),
        set(PATH, "fills/0/colour", DocValue::Color([0.0; 4])),
        set(PATH, "fills/color", DocValue::Color([0.0; 4])),
        set(PATH, "name/0", text("O")),
        set(PATH, "fills", DocValue::List(vec![DocValue::Struct(BTreeMap::from([("width".into(), DocValue::Number(1.0))]))])),
        set(NodeRef(99), "name", text("Ghost")),
        DocOp::Delete { node: PAGE.into() },
        create("path", ARTBOARD),
        create("symbol", PAGE),
        create("page", PAGE),
        DocOp::Create { kind: "path".into(), parent: GROUP.into(), index: None, props: vec![("id".into(), DocValue::Int(1))] },
        DocOp::Move { node: GROUP.into(), parent: ARTBOARD.into(), index: None },
        DocOp::Select { nodes: vec![PATH.into(), ARTBOARD.into()] },
    ];
    for op in refused {
        let error = checked(None, vec![set(PATH, "name", text("Outline")), op.clone()]).unwrap_err();
        assert!(error.starts_with("step 1:"), "{op:?}: {error}");
    }
    assert!(check_edit(&schema(None), "acme.glow", &DocEdit { label: " ".into(), ops: vec![] }, kind_of).is_err());
}

#[test]
fn keys_are_refused_on_a_schema_without_time() {
    let key = |time: Time, value: DocValue| Key { time, value, more: BTreeMap::new() };
    let keys = |prop: &str, keys: Vec<Key>| DocOp::SetKeys { node: PATH.into(), prop: prop.into(), keys, replace: false };
    let fade = || keys("opacity", vec![key(Time::Count(0), DocValue::Number(0.0)), key(Time::Count(24), DocValue::Number(100.0))]);
    let remove = |times: Vec<Time>| DocOp::RemoveKeys { node: PATH.into(), prop: "opacity".into(), times };
    let frames = Some(TimeBase::Frames { rate: 24.0 });

    assert!(checked(None, vec![fade()]).is_err());
    assert!(checked(None, vec![remove(vec![Time::Count(0)])]).is_err());
    assert_eq!(checked(frames, vec![fade(), remove(vec![Time::Count(24)])]).map(|edit| edit.ops.len()), Ok(2));

    assert!(checked(frames, vec![keys("opacity", vec![key(Time::Seconds(0.5), DocValue::Number(0.0))])]).is_err(), "a time in another base");
    assert!(checked(Some(TimeBase::Seconds), vec![fade()]).is_err());
    assert!(checked(frames, vec![remove(vec![Time::Seconds(1.0)])]).is_err());
    assert!(checked(frames, vec![keys("name", vec![key(Time::Count(0), DocValue::Text("A".into()))])]).is_err(), "a property that takes no keys");
    assert!(checked(frames, vec![keys("opacity", vec![key(Time::Count(0), DocValue::Bool(true))])]).is_err());
    assert!(checked(frames, vec![DocOp::SetKeys { node: GROUP.into(), prop: "name".into(), keys: vec![], replace: true }]).is_err());

    let read = |time, read: DocRead| check_read(&schema(time), "acme.glow", &read, kind_of);
    let at = |at| DocRead::Get { node: PATH, props: vec!["opacity".into()], at };
    assert!(read(None, DocRead::Keys { node: PATH, prop: "opacity".into() }).is_err());
    assert!(read(None, at(Some(Time::Count(3)))).is_err());
    assert_eq!(read(None, at(None)), Ok(at(None)));
    assert!(read(frames, DocRead::Keys { node: PATH, prop: "opacity".into() }).is_ok());
    assert!(read(frames, at(Some(Time::Count(3)))).is_ok());
    assert!(read(frames, DocRead::Get { node: PATH, props: vec!["colour".into()], at: None }).is_err());
}

#[test]
fn a_made_ref_resolves_in_step_order() {
    let named = |node: Ref| set(node, "name", DocValue::Text("New".into()));
    let good = vec![
        create("group", PAGE),
        create("path", made(0)),
        named(made(1)),
        DocOp::Duplicate { node: made(1), deep: true },
        set(made(3), "opacity", DocValue::Number(50.0)),
        create("style", PAGE),
        set(made(1), "style", DocValue::Node(Some(made(5)))),
        DocOp::Select { nodes: vec![made(1), made(3)] },
    ];
    let page_holds_styles = |mut schema: Schema| {
        schema.kinds[0].children = Children::Any;
        schema
    };
    assert_eq!(check_edit(&page_holds_styles(schema(None)), "acme.glow", &edit(good.clone()), kind_of), Ok(edit(good)));

    let refused: [(Vec<DocOp>, usize); 7] = [
        (vec![create("path", made(1)), create("group", PAGE)], 0),
        (vec![named(made(0))], 0),
        (vec![named(PATH.into()), named(made(0))], 1),
        (vec![create("artboard", PAGE), create("path", made(0))], 1),
        (vec![create("group", PAGE), set(made(0), "opacity", DocValue::Number(1.0))], 1),
        (vec![create("group", PAGE), set(PATH, "style", DocValue::Node(Some(made(0))))], 1),
        (vec![create("path", GROUP), DocOp::Move { node: GROUP.into(), parent: made(0), index: None }], 1),
    ];
    for (ops, step) in refused {
        let error = checked(None, ops.clone()).unwrap_err();
        assert!(error.starts_with(&format!("step {step}:")), "{ops:?}: {error}");
    }
}

#[test]
fn data_is_namespaced_by_plugin() {
    let schema = schema(None);
    let write = |plugin: &str, node: Option<NodeRef>| {
        let op = DocOp::SetData { node: node.map(Ref::from), key: "look".into(), value: Some(vec![1, 2, 3]) };
        check_edit(&schema, plugin, &edit(vec![op]), kind_of).map(|edit| edit.ops)
    };
    let kept = |ops: Vec<DocOp>| match ops.as_slice() {
        [DocOp::SetData { key, value: Some(_), .. }] => key.clone(),
        other => panic!("{other:?}"),
    };
    let (glow, blur) = (kept(write("acme.glow", None).unwrap()), kept(write("acme.blur", Some(PATH)).unwrap()));
    assert_ne!(glow, blur, "two plugins' `look` are two keys");
    assert_eq!(glow, data_key(&schema, "acme.glow", "look").unwrap());
    assert!(glow.starts_with("acme.glow") && glow.ends_with("look"));

    let read = DocRead::Data { node: Some(PATH), key: "look".into() };
    assert_eq!(check_read(&schema, "acme.blur", &read, kind_of), Ok(DocRead::Data { node: Some(PATH), key: blur }));
    assert!(check_read(&schema, "acme.blur", &DocRead::Data { node: Some(NodeRef(99)), key: "look".into() }, kind_of).is_err());

    assert!(write("testcraft.widget", None).is_err(), "the app's own keys");
    assert!(write("testcraft.widgets.extra", Some(PATH)).is_err());
    assert!(write("penpot.importer", None).is_ok(), "another tool's keys are not the app's");
    assert!(data_key(&schema, "acme.glow", "").is_err());
    assert!(write("acme.glow", Some(ARTBOARD)).is_err(), "a kind that holds no data");
}

#[test]
fn the_motion_wrappers_edits_pass_the_check_on_a_motion_schema() {
    use craft_plugin::doc::{Key as MotionKey, LayerKind, Marker};
    use craft_plugin::doc_core::motion;

    let schema = motion::schema("testcraft");
    let comp = NodeRef(1);
    let kind_of = |node: NodeRef| (node == comp).then(|| motion::COMP.to_string());
    let mask =
        craft_plugin::MaskPath { name: "Matte".into(), points: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], closed: true, ..Default::default() };
    let keys = [MotionKey { time: 0.0, value: 0.0.into(), ..Default::default() }, MotionKey { time: 1.0, value: 100.0.into(), ..Default::default() }];

    let mut edit = DocEdit::new("Build Title");
    let solid = edit.step(motion::new_layer(comp.into(), &LayerKind::Solid { colour: [1.0, 0.0, 0.0, 1.0], size: [1920, 1080] }, "Back"));
    let null = edit.step(motion::new_layer(comp.into(), &LayerKind::Null, "Control"));
    let glow = edit.step(motion::apply_effect(solid, "acme.glow.bloom"));
    edit.step(motion::add_mask(solid, &mask));
    edit.step(motion::add_marker(comp.into(), &Marker { time: 1.0, duration: 0.0, comment: "Hit".into() }));
    edit.step(motion::add_marker(solid, &Marker::default()));
    edit.step(motion::rename(null, "Rig"));
    edit.step(motion::parent(solid, Some(null)));
    edit.step(motion::parent(solid, None));
    edit.step(motion::remove(null));
    assert_eq!(check_edit(&schema, "acme.glow", &edit, kind_of), Ok(edit.clone()));

    let animate = |node, prop: &str| {
        let mut edit = edit.clone();
        edit.step(motion::set_keys(node, prop.into(), &keys, true));
        check_edit(&schema, "acme.glow", &edit, kind_of).map(|_| ())
    };
    assert!(animate(glow, "effect").is_err(), "the family names no animatable property; an app's schema adds its own");
    let mut app = schema.clone();
    app.kinds[2].props.push(PropSpec::new("radius", PropType::Number { unit: Unit::Pixels }).animatable());
    let mut keyed = edit.clone();
    keyed.step(motion::set_keys(glow, "radius".into(), &keys, true));
    assert_eq!(check_edit(&app, "acme.glow", &keyed, kind_of).map(|edit| edit.ops.len()), Ok(11));
    assert!(check_edit(&app, "acme.glow", &DocEdit { label: "Loop".into(), ops: vec![motion::parent(comp.into(), None)] }, kind_of).is_err());
}

#[test]
fn two_plugins_whose_ids_share_a_prefix_never_share_a_data_key() {
    let schema = schema(None);
    let key = |plugin: &str, key: &str| data_key(&schema, plugin, key).unwrap();
    assert_ne!(key("acme", "glow.look"), key("acme.glow", "look"));
    assert_ne!(key("acme", "glow/look"), key("acme.glow", "look"));
    assert_ne!(key("acme.glow", "look"), key("acme.glow.look", "look"));
    let (plugin, kept) = key("acme.glow", "presets/warm").split_once('/').map(|(plugin, kept)| (plugin.to_string(), kept.to_string())).unwrap();
    assert_eq!((plugin.as_str(), kept.as_str()), ("acme.glow", "presets/warm"), "the plugin's id is what comes before the first `/`");
}
