use std::collections::BTreeMap;

use craft_plugin::doc_core::{
    Children, DocEdit, DocOp, DocRead, DocValue, Key, KindSpec, NodeRef, OpKind, PropSpec, PropType, Ref, Schema, Time, TimeBase, Unit,
};
use craft_plugin_host::doc_check::{check_edit, data_key};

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

/// The edit the app sees once the kit has checked `edit` from `plugin` on its way through the wire.
fn wire_edit(plugin: &str, schema: Schema, edit: DocEdit) -> Result<DocEdit, String> {
    let (answered, app) = super::doc::through_the_wire(plugin, schema, kind_of, super::doc::Ask::Edit(edit));
    match answered {
        Ok(()) => Ok(app.edits.first().cloned().unwrap_or_default()),
        Err(why) => {
            assert!(app.edits.is_empty(), "the app saw an edit the kit refused: {why}");
            Err(why)
        }
    }
}

/// The read the app sees once the kit has checked `read` from `plugin` on its way through the wire.
fn wire_read(plugin: &str, schema: Schema, read: DocRead) -> Result<DocRead, String> {
    let (answered, app) = super::doc::through_the_wire(plugin, schema, kind_of, super::doc::Ask::Read(read));
    match answered {
        Ok(()) => app.seen.first().cloned().ok_or_else(|| "the app saw no read".into()),
        Err(why) => {
            assert!(app.seen.is_empty(), "the app saw a read the kit refused: {why}");
            Err(why)
        }
    }
}

fn checked(time: Option<TimeBase>, ops: Vec<DocOp>) -> Result<DocEdit, String> {
    wire_edit("acme.glow", schema(time), edit(ops))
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
        let ops = vec![set(PATH, "name", text("Outline")), op.clone()];
        let error = checked(None, ops.clone()).unwrap_err();
        if error.starts_with("malformed host call") {
            let direct = check_edit(&schema(None), "acme.glow", &edit(ops), kind_of).unwrap_err();
            assert!(direct.starts_with("step 1:"), "{op:?} cannot travel as JSON, and the kit refuses it too: {direct}");
        } else {
            assert!(error.starts_with("step 1:"), "{op:?}: {error}");
        }
    }
    assert!(wire_edit("acme.glow", schema(None), DocEdit { label: " ".into(), ops: vec![] }).is_err());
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

    let read = |time, read: DocRead| wire_read("acme.glow", schema(time), read);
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
    assert_eq!(wire_edit("acme.glow", page_holds_styles(schema(None)), edit(good.clone())), Ok(edit(good)));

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
        wire_edit(plugin, schema.clone(), edit(vec![op])).map(|edit| edit.ops)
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
    assert_eq!(wire_read("acme.blur", schema.clone(), read), Ok(DocRead::Data { node: Some(PATH), key: blur }));
    assert!(wire_read("acme.blur", schema.clone(), DocRead::Data { node: Some(NodeRef(99)), key: "look".into() }).is_err());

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

mod lowering {
    use craft_plugin::doc::{self, CompId, LayerId, LayerKind, Marker, PropRef, PropSeg};
    use craft_plugin::doc_core::motion::{self, Lowered, Makes};
    use craft_plugin::doc_core::{DocMade, DocOp, DocValue, NodeRef, Ref};
    use craft_plugin_host::doc_check::check_edit;

    const COMP: NodeRef = NodeRef(100);
    const LAYER: NodeRef = NodeRef(205);
    const EFFECT: NodeRef = NodeRef(377);
    const MASK: NodeRef = NodeRef(400);
    const EXPRESSION: NodeRef = NodeRef(500);

    struct Open;

    impl motion::Nodes for Open {
        fn comp(&self, comp: Option<CompId>) -> Option<NodeRef> {
            comp.is_none_or(|comp| comp == CompId(1)).then_some(COMP)
        }

        fn layer(&self, layer: LayerId) -> Option<NodeRef> {
            (layer == LayerId(5)).then_some(LAYER)
        }

        fn effect(&self, layer: LayerId, uid: u64) -> Option<NodeRef> {
            (layer == LayerId(5) && uid == 77).then_some(EFFECT)
        }

        fn mask(&self, layer: LayerId, index: u32) -> Option<NodeRef> {
            (layer == LayerId(5) && index == 0).then_some(MASK)
        }

        fn expression(&self, layer: LayerId, path: &doc::PropPath) -> Option<NodeRef> {
            (layer == LayerId(5) && *path == doc::PropPath::from("transform/opacity")).then_some(EXPRESSION)
        }
    }

    fn kind_of(node: NodeRef) -> Option<String> {
        let kind = match node {
            COMP => motion::COMP,
            LAYER => motion::LAYER,
            EFFECT => motion::EFFECT,
            MASK => motion::MASK,
            EXPRESSION => motion::EXPRESSION,
            _ => return None,
        };
        Some(kind.into())
    }

    fn lower(ops: Vec<doc::DocOp>) -> Result<Lowered, String> {
        motion::lower(&doc::DocEdit { label: "Test".into(), ops }, &Open)
    }

    fn lowered(ops: Vec<doc::DocOp>) -> Lowered {
        let lowered = lower(ops).unwrap();
        let checked = check_edit(&motion::schema("testcraft"), "acme.glow", &lowered.edit, kind_of);
        assert_eq!(checked.as_ref(), Ok(&lowered.edit), "the lowered edit is one the app's schema allows");
        lowered
    }

    fn on(path: &str) -> PropRef {
        PropRef { layer: doc::Ref::Id(LayerId(5)), path: path.into() }
    }

    #[test]
    fn an_effect_named_by_its_number_lowers_to_that_effects_own_node() {
        let inside = |uid: u64| {
            let path = doc::PropPath(vec![PropSeg::Id("effects".into()), PropSeg::Uid(uid), PropSeg::Id("effect".into())]);
            doc::DocOp::SetValue { prop: PropRef { layer: doc::Ref::Id(LayerId(5)), path }, value: "acme.glow.bloom".into() }
        };
        let set = lowered(vec![inside(77)]);
        assert_eq!(set.edit.ops, [DocOp::Set { node: EFFECT.into(), prop: "effect".into(), value: DocValue::Text("acme.glow.bloom".into()) }]);

        let applied = lowered(vec![
            doc::DocOp::ApplyEffect { layer: doc::Ref::Id(LayerId(5)), effect: "acme.glow.bloom".into() },
            doc::DocOp::SetValue { prop: PropRef { layer: doc::Ref::Made { made: 0 }, path: "effect".into() }, value: "acme.glow.halo".into() },
        ]);
        assert!(matches!(&applied.edit.ops[1], DocOp::Set { node: Ref::Made { made: 0 }, .. }), "an effect of this edit is reached by its step");

        assert!(lower(vec![inside(78)]).unwrap_err().starts_with("step 0:"));
        let twice = doc::PropPath(vec![PropSeg::Uid(77), PropSeg::Uid(77)]);
        assert!(lower(vec![doc::DocOp::SetValue { prop: PropRef { layer: doc::Ref::Id(LayerId(5)), path: twice }, value: 1.0.into() }]).is_err());
    }

    #[test]
    fn an_expression_lowers_to_an_expression_node_made_changed_or_deleted() {
        let expression = |path: &str, text: Option<&str>| doc::DocOp::SetExpression { prop: on(path), text: text.map(str::to_string) };
        let made = lowered(vec![expression("transform/points/2", Some("wiggle(2, 10)"))]);
        let [DocOp::Create { kind, parent, props, .. }] = made.edit.ops.as_slice() else { panic!("{:?}", made.edit.ops) };
        assert_eq!((kind.as_str(), *parent), (motion::EXPRESSION, Ref::Node(LAYER)));
        let driven = props.iter().find_map(|(name, value)| (*name == "prop".into()).then_some(value));
        let Some(DocValue::Text(driven)) = driven else { panic!("{props:?}") };
        assert_eq!(motion::prop_text(&motion::prop_from_text(driven)).as_ref(), Ok(driven), "the property it drives reads back");

        let changed = lowered(vec![expression("transform/opacity", Some("time * 10"))]);
        assert_eq!(changed.edit.ops, [DocOp::Set { node: EXPRESSION.into(), prop: "text".into(), value: DocValue::Text("time * 10".into()) }]);
        assert_eq!(lowered(vec![expression("transform/opacity", None)]).edit.ops, [DocOp::Delete { node: EXPRESSION.into() }]);

        let nothing = lowered(vec![
            expression("name", None),
            doc::DocOp::NewLayer { comp: None, kind: LayerKind::Null, name: "Control".into() },
            doc::DocOp::Rename { layer: doc::Ref::Made { made: 1 }, name: "Rig".into() },
        ]);
        assert_eq!((nothing.edit.ops.len(), nothing.from.as_slice()), (2, &[1, 2][..]), "an expression that is not there takes no step to clear");
        assert_eq!(nothing.makes, [Makes::Nothing, Makes::Layer(0), Makes::Nothing]);
        assert!(matches!(&nothing.edit.ops[1], DocOp::Set { node: Ref::Made { made: 0 }, .. }), "a later step still finds what an earlier one made");
    }

    #[test]
    fn replacing_a_mask_by_its_place_lowers_to_sets_on_that_masks_node() {
        let mask = craft_plugin::MaskPath {
            name: "Matte".into(),
            points: vec![[0.0, 0.0], [8.0, 0.0], [8.0, 8.0]],
            closed: true,
            feather: [2.0, 2.0],
            ..Default::default()
        };
        let set = |index| doc::DocOp::SetMask { layer: doc::Ref::Id(LayerId(5)), index, mask: mask.clone() };
        let replaced = lowered(vec![set(Some(0))]);
        assert!(replaced.edit.ops.len() > 1);
        assert!(replaced.edit.ops.iter().all(|op| matches!(op, DocOp::Set { node: Ref::Node(MASK), .. })), "{:?}", replaced.edit.ops);
        let mut written = craft_plugin::MaskPath::default();
        for op in &replaced.edit.ops {
            let DocOp::Set { prop, value, .. } = op else { continue };
            motion::write_mask(&mut written, &motion::prop_text(prop).unwrap(), value).unwrap();
        }
        assert_eq!(written, mask, "the sets carry the whole mask");

        assert!(matches!(lowered(vec![set(None)]).edit.ops.as_slice(), [DocOp::Create { parent: Ref::Node(LAYER), .. }]));
        assert_eq!(lower(vec![set(Some(3))]).unwrap_err(), "step 0: no mask 3");
    }

    #[test]
    fn a_step_that_names_no_comp_lowers_into_the_active_comp() {
        let layer =
            |comp| doc::DocOp::NewLayer { comp, kind: LayerKind::Solid { colour: [0.0, 0.0, 0.0, 1.0], size: [64, 64] }, name: "Back".into() };
        let marker = |comp| doc::DocOp::SetMarker { comp, layer: None, marker: Marker { time: 1.0, duration: 0.5, comment: "Hit".into() } };
        let active = lowered(vec![layer(None), marker(None), layer(Some(CompId(1)))]);
        for op in &active.edit.ops {
            assert!(matches!(op, DocOp::Create { parent: Ref::Node(COMP), .. }), "{op:?}");
        }
        assert!(lower(vec![layer(Some(CompId(9)))]).is_err());
        assert!(lower(vec![marker(Some(CompId(9)))]).is_err());

        let made = [DocMade::Node(LAYER), DocMade::Node(NodeRef(900)), DocMade::Node(NodeRef(901))];
        let layer_of = |node: NodeRef| (node == LAYER).then_some(LayerId(5));
        let raised = active.raise(&made[..1], layer_of, |_| None);
        assert!(raised.is_err(), "the app answered fewer steps than the edit has");
        let layer_of = |node: NodeRef| Some(LayerId(node.0));
        assert_eq!(
            active.raise(&made, layer_of, |_| None),
            Ok(vec![doc::DocMade::Layer(LayerId(205)), doc::DocMade::Nothing, doc::DocMade::Layer(LayerId(901))])
        );
    }
}

mod project {
    use craft_plugin::doc::BezierPath;
    use craft_plugin::doc::{LayerId, LayerKind};
    use craft_plugin::doc_core::{DocEdit, DocInfo, DocMade, DocOp, DocRead, DocValue, NodeRef, PropPath, PropSpec, PropType, Ref, Unit, motion};
    use craft_plugin_host::doc_check::check_edit;
    use craft_plugin_host::testing::FakeDoc;

    /// Checks `edit` against the fake document's motion schema, then applies it, as the kit and an app would.
    fn applied(fake: &mut FakeDoc, edit: &DocEdit) -> Result<Vec<DocMade>, String> {
        let checked = check_edit(&fake.schema, "test.project", edit, |node| fake.kind_of(node))?;
        fake.apply_edit(&checked, |_, _| Ok(serde_json::Value::Null))
    }

    fn create(kind: &str, parent: impl Into<Ref>, props: Vec<(&str, DocValue)>) -> DocOp {
        DocOp::Create {
            kind: kind.into(),
            parent: parent.into(),
            index: None,
            props: props.into_iter().map(|(name, value)| (name.into(), value)).collect(),
        }
    }

    fn text(text: &str) -> DocValue {
        DocValue::Text(text.into())
    }

    fn one(fake: &FakeDoc, read: DocRead) -> DocInfo {
        fake.read(&[read]).unwrap().remove(0)
    }

    fn root(fake: &FakeDoc) -> NodeRef {
        let DocInfo::Node(Some(root)) = one(fake, DocRead::Root) else { panic!("a project") };
        root.node
    }

    fn children(fake: &FakeDoc, node: NodeRef) -> Vec<(NodeRef, String)> {
        let DocInfo::Nodes(nodes) = one(fake, DocRead::Children { node }) else { panic!("nodes") };
        nodes.into_iter().map(|info| (info.node, info.kind)).collect()
    }

    fn value(fake: &FakeDoc, node: NodeRef, prop: &str) -> Option<DocValue> {
        let DocInfo::Values(mut values) = one(fake, DocRead::Get { node, props: vec![PropPath::from(prop)], at: None }) else { panic!("values") };
        values.remove(0)
    }

    fn made(made: &[DocMade], step: usize) -> NodeRef {
        let Some(DocMade::Node(node)) = made.get(step) else { panic!("step {step} made {made:?}") };
        *node
    }

    #[test]
    fn a_deep_duplicate_and_source_swap_is_one_undo_step() {
        let mut fake = FakeDoc::new();
        let (project, main) = (root(&fake), NodeRef(fake.comp.id.0));
        let layer = |name: &str, parent: Ref, source: Option<Ref>| {
            let mut props = vec![("name", text(name)), ("kind", DocValue::Enum("footage".into()))];
            props.extend(source.map(|source| ("source", DocValue::Node(Some(source)))));
            create(motion::LAYER, parent, props)
        };
        let mut setup = DocEdit::new("Set Up");
        let inner = setup.step(create(motion::COMP, project, vec![("name", text("Inner"))]));
        setup.step(layer("Plate", inner, None));
        setup.step(layer("Nested", main.into(), Some(inner)));
        let set_up = applied(&mut fake, &setup).unwrap();
        let (inner, nested) = (made(&set_up, 0), made(&set_up, 2));

        let mut swap = DocEdit::new("Swap Source");
        let copy = swap.step(DocOp::Duplicate { node: inner.into(), deep: true });
        swap.step(DocOp::Set { node: nested.into(), prop: "source".into(), value: DocValue::Node(Some(copy)) });
        let swapped = applied(&mut fake, &swap).unwrap();
        let copy = made(&swapped, 0);

        assert_eq!(fake.undo_steps(), ["Set Up", "Swap Source"], "the duplicate and the swap are one undo step");
        assert_eq!(value(&fake, nested, "source"), Some(DocValue::Node(Some(Ref::Node(copy)))));
        assert_eq!(value(&fake, copy, "name"), Some(text("Inner copy")));
        let (inside, copied) = (fake.layers_in(inner), fake.layers_in(copy));
        assert_eq!((inside.len(), copied.len(), copied[0].name.as_str()), (1, 1, "Plate"));
        assert_ne!(inside[0].id, copied[0].id, "a deep duplicate makes new layers");
    }

    #[test]
    fn precompose_moves_the_layers_and_returns_the_new_comp() {
        let mut fake = FakeDoc::new();
        let (project, main) = (root(&fake), NodeRef(fake.comp.id.0));
        let (a, b) = (fake.add_layer("A", LayerKind::Null), fake.add_layer("B", LayerKind::Null));
        let mut edit = DocEdit::new("Precompose");
        let pre = edit.step(create(motion::COMP, project, vec![("name", text("Pre-comp 1"))]));
        for layer in [a, b] {
            edit.step(DocOp::Move { node: NodeRef(layer.0).into(), parent: pre, index: None });
        }
        edit.step(create(
            motion::LAYER,
            main,
            vec![("name", text("Pre-comp 1")), ("kind", DocValue::Enum("footage".into())), ("source", DocValue::Node(Some(pre)))],
        ));
        let done = applied(&mut fake, &edit).unwrap();
        let (pre, standing) = (made(&done, 0), made(&done, 3));
        assert_eq!(children(&fake, pre), [(NodeRef(a.0), motion::LAYER.to_string()), (NodeRef(b.0), motion::LAYER.to_string())]);
        assert_eq!(children(&fake, main), [(standing, motion::LAYER.to_string())]);
        assert_eq!(value(&fake, standing, "source"), Some(DocValue::Node(Some(Ref::Node(pre)))));
        assert!(children(&fake, project).contains(&(pre, motion::COMP.to_string())));
        assert_eq!(fake.undo_steps(), ["Precompose"]);

        let mut into_a_folder = DocEdit::new("File It");
        let folder = into_a_folder.step(create(motion::FOLDER, project, vec![("name", text("Shots"))]));
        into_a_folder.step(DocOp::Move { node: pre.into(), parent: folder, index: None });
        let filed = applied(&mut fake, &into_a_folder).unwrap();
        assert_eq!(children(&fake, made(&filed, 0)), [(pre, motion::COMP.to_string())]);
        let wrong =
            DocEdit { label: "Wrong".into(), ops: vec![DocOp::Move { node: NodeRef(a.0).into(), parent: made(&filed, 0).into(), index: None }] };
        assert!(applied(&mut fake, &wrong).is_err(), "a layer moves into a comp, not a folder");
    }

    #[test]
    fn set_shapes_round_trips_a_shape_tree_read() {
        let mut fake = FakeDoc::new();
        let shape = NodeRef(fake.add_layer("Shape", LayerKind::Shape).0);
        let outline = BezierPath { vertices: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], closed: true, ..BezierPath::default() };
        let mut edit = DocEdit::new("Draw");
        let group = edit.step(create(motion::SHAPE_GROUP, shape, vec![("name", text("Group 1"))]));
        edit.step(create(motion::SHAPE_PATH, group, vec![("name", text("Path 1")), ("path", DocValue::Path(outline.clone()))]));
        edit.step(create(motion::SHAPE_FILL, group, vec![("name", text("Fill 1")), ("color", DocValue::Color([1.0, 0.5, 0.0, 1.0]))]));
        let drawn = applied(&mut fake, &edit).unwrap();
        let group = made(&drawn, 0);
        assert_eq!(children(&fake, shape), [(group, motion::SHAPE_GROUP.to_string())]);
        let inside = children(&fake, group);
        assert_eq!(inside.iter().map(|(_, kind)| kind.as_str()).collect::<Vec<_>>(), [motion::SHAPE_PATH, motion::SHAPE_FILL]);
        assert_eq!(value(&fake, inside[0].0, "path"), Some(DocValue::Path(outline)));
        assert_eq!(value(&fake, inside[1].0, "color"), Some(DocValue::Color([1.0, 0.5, 0.0, 1.0])));

        let mut recolour = DocEdit::new("Recolour");
        recolour.step(DocOp::Set { node: inside[1].0.into(), prop: "color".into(), value: DocValue::Color([0.0, 0.0, 1.0, 1.0]) });
        applied(&mut fake, &recolour).unwrap();
        assert_eq!(value(&fake, inside[1].0, "color"), Some(DocValue::Color([0.0, 0.0, 1.0, 1.0])));
        let refused = DocEdit { label: "Odd".into(), ops: vec![create(motion::SHAPE_FILL, inside[0].0, vec![])] };
        assert!(applied(&mut fake, &refused).unwrap_err().contains("cannot hold"), "a path holds no fill");
    }

    #[test]
    fn a_test_sets_a_layers_in_point() {
        let mut fake = FakeDoc::new();
        let late = fake.add_layer("Late", LayerKind::Null);
        let early = fake.add_layer("Early", LayerKind::Null);
        fake.set_span(late, [2.0, 9.0]).unwrap();
        let read = |layer: u64| motion::layer_info(NodeRef(layer), &one(&fake, motion::layer_read(NodeRef(layer)))).unwrap().span;
        assert_eq!(read(late.0), [2.0, 9.0]);
        assert_eq!(read(early.0)[0], 0.0, "another layer keeps its in-point");
        assert!(fake.set_span(LayerId(99), [0.0, 1.0]).is_err());
    }

    #[test]
    fn the_comp_a_fake_document_starts_with_moves_into_a_folder() {
        let mut fake = FakeDoc::new();
        let (project, main) = (root(&fake), NodeRef(fake.comp.id.0));
        let mut filing = DocEdit::new("File");
        let folder = filing.step(create(motion::FOLDER, project, vec![("name", text("Comps"))]));
        filing.step(DocOp::Move { node: main.into(), parent: folder, index: None });
        let filed = applied(&mut fake, &filing).unwrap();
        let folder = made(&filed, 0);

        assert_eq!(children(&fake, project), [(folder, motion::FOLDER.to_string())]);
        assert_eq!(children(&fake, folder), [(main, motion::COMP.to_string())]);
        let DocInfo::Node(Some(parent)) = one(&fake, DocRead::Parent { node: main }) else { panic!("a parent") };
        assert_eq!(parent.node, folder);

        let before = fake.clone();
        let layer = NodeRef(fake.add_layer("Plate", LayerKind::Null).0);
        for target in [layer, main] {
            let wrong = DocEdit { label: "Wrong".into(), ops: vec![DocOp::Move { node: main.into(), parent: target.into(), index: None }] };
            assert!(fake.apply_edit(&wrong, |_, _| Ok(serde_json::Value::Null)).unwrap_err().contains("a folder"));
        }
        assert_eq!(children(&fake, folder), children(&before, folder));
    }

    #[test]
    fn effect_params_added_to_a_schema_pass_the_document_check() {
        let mut fake = FakeDoc::new();
        let layer = fake.add_layer("Plate", LayerKind::Null);
        let mut edit = DocEdit::new("Blur");
        let effect = edit.step(create(motion::EFFECT, NodeRef(layer.0), vec![("effect", text("acme.blur"))]));
        edit.step(DocOp::Set { node: effect, prop: "radius".into(), value: DocValue::Number(4.0) });
        assert!(applied(&mut fake, &edit).unwrap_err().contains("radius"));

        let radius = || PropSpec::new("radius", PropType::Number { unit: Unit::Pixels }).writable();
        let clash = PropSpec::new("effect", PropType::Bool);
        let mut schema = motion::schema("effectcraft");
        schema.add_props(motion::EFFECT, [radius(), clash]).unwrap();
        assert_eq!(schema.covers(&motion::family()), Ok(()), "a prop the family has keeps its type");
        assert!(check_edit(&schema, "test.project", &edit, |node| fake.kind_of(node)).is_ok());
        assert!(schema.add_props("planet", [radius()]).unwrap_err().contains("planet"));

        fake.schema.add_props(motion::EFFECT, [radius()]).unwrap();
        let done = applied(&mut fake, &edit).unwrap();
        assert_eq!(value(&fake, made(&done, 0), "radius"), Some(DocValue::Number(4.0)));
    }
}
