//! The `motion` family: comps, layers, effects, masks, keys and markers, as typed reads and edits over the
//! document protocol. An app whose schema covers [`family`] answers everything here.
//!
//! A motion key's time is in composition seconds, in reads and in edits, wherever its layer starts. An app that keeps
//! layer time converts both ways.
//!
//! In this family every time and every speed is per composition second; on a stretched layer the app converts speeds as
//! well as times.

use std::collections::BTreeMap;

use super::{
    Children, DocInfo, DocOp, DocRead, DocValue, Key, KindSpec, NodeRef, OpKind, PropPath, PropSpec, PropType, Ref, Schema, Time, TimeBase, Unit,
};
use crate::doc::{self, CompId, CompInfo, Ease, Interp, LayerId, LayerInfo, LayerKind, Marker};
use crate::mask::{MaskMode, MaskPath};
use crate::{EffectSpec, ParamKind};

mod lower;

pub use lower::{Lowered, Makes, Nodes, lower, prop_from_text, prop_node, prop_text};

pub const FAMILY: &str = "motion";
pub const PROJECT: &str = "project";
pub const COMP: &str = "comp";
pub const LAYER: &str = "layer";
pub const EFFECT: &str = "effect";
pub const MASK: &str = "mask";
pub const MARKER: &str = "marker";
pub const EXPRESSION: &str = "expression";
pub const FOLDER: &str = "folder";
pub const FOOTAGE: &str = "footage";
pub const SHAPE_GROUP: &str = "shape-group";
pub const SHAPE_PATH: &str = "shape-path";
pub const SHAPE_FILL: &str = "shape-fill";
pub const SHAPE_STROKE: &str = "shape-stroke";
const SHAPES: [&str; 4] = [SHAPE_GROUP, SHAPE_PATH, SHAPE_FILL, SHAPE_STROKE];

const COMP_PROPS: [&str; 6] = ["name", "size", "pixel_aspect", "frame_rate", "duration", "work_area"];
const LAYER_PROPS: [&str; 7] = ["name", "index", "kind", "span", "parent", "selected", "three_d"];
const LAYER_KINDS: [&str; 8] = ["null", "solid", "shape", "text", "adjustment", "camera", "light", "footage"];
const MASK_MODES: [MaskMode; 7] =
    [MaskMode::None, MaskMode::Add, MaskMode::Subtract, MaskMode::Intersect, MaskMode::Lighten, MaskMode::Darken, MaskMode::Difference];
const INTERPS: [(Interp, &str); 3] = [(Interp::Linear, "linear"), (Interp::Bezier, "bezier"), (Interp::Hold, "hold")];

fn mode_name(mode: MaskMode) -> String {
    serde_json::to_value(mode).ok().and_then(|name| name.as_str().map(str::to_string)).unwrap_or_default()
}

/// The kinds, properties and ops this family reads and writes. An app claims the family by listing it in
/// [`Schema::families`]; [`Schema::covers`] checks the claim.
pub fn family() -> Vec<KindSpec> {
    use OpKind::{Create, Delete, Duplicate, Move, Set, SetKeys};
    let number = |unit| PropType::Number { unit };
    let spec = |name: &str, props: Vec<PropSpec>, holds: &[&str], ops: &[OpKind]| KindSpec {
        name: name.into(),
        props,
        children: if holds.is_empty() { Children::None } else { Children::Of(holds.iter().map(|kind| kind.to_string()).collect()) },
        ops: ops.iter().copied().collect(),
    };
    let comp = vec![
        PropSpec::new("name", PropType::Text).writable(),
        PropSpec::new("size", PropType::Point(2)).writable(),
        PropSpec::new("pixel_aspect", number(Unit::Plain)),
        PropSpec::new("frame_rate", number(Unit::Plain)).writable(),
        PropSpec::new("duration", number(Unit::Seconds)).writable(),
        PropSpec::new("work_area", PropType::Point(2)),
        PropSpec::new("time", number(Unit::Seconds)),
        PropSpec::new("background", PropType::Color).writable(),
    ];
    let file = PropType::Struct(vec![
        PropSpec::new("path", PropType::Text).writable(),
        PropSpec::new("digest", PropType::Bytes).writable(),
        PropSpec::new("size", PropType::Int).writable(),
    ]);
    let footage =
        vec![PropSpec::new("name", PropType::Text).writable(), PropSpec::new("file", file).writable(), PropSpec::new("missing", PropType::Bool)];
    let shape = |more: Vec<PropSpec>| [vec![PropSpec::new("name", PropType::Text).writable()], more].concat();
    let shape_ops = [Create, Move, Set, Delete];
    let layer = vec![
        PropSpec::new("name", PropType::Text).writable(),
        PropSpec::new("index", PropType::Int),
        PropSpec::new("kind", PropType::Enum(LAYER_KINDS.iter().map(|kind| kind.to_string()).collect())).writable(),
        PropSpec::new("span", PropType::Point(2)),
        PropSpec::new("parent", PropType::Ref(LAYER.into())).writable(),
        PropSpec::new("selected", PropType::Bool),
        PropSpec::new("three_d", PropType::Bool),
        PropSpec::new("solid_colour", PropType::Color).writable(),
        PropSpec::new("solid_size", PropType::Point(2)).writable(),
        PropSpec::new("footage", PropType::Int).writable(),
        PropSpec::new("source", PropType::Ref(format!("{COMP}|{FOOTAGE}"))).writable(),
    ];
    let mask = vec![
        PropSpec::new("name", PropType::Text).writable(),
        PropSpec::new("points", PropType::List(Box::new(PropType::Point(2)))).writable(),
        PropSpec::new("path", PropType::Path).writable(),
        PropSpec::new("inverted", PropType::Bool).writable(),
        PropSpec::new("mode", PropType::Enum(MASK_MODES.iter().map(|mode| mode_name(*mode)).collect())).writable(),
        PropSpec::new("feather", PropType::Point(2)).writable(),
        PropSpec::new("expansion", number(Unit::Pixels)).writable(),
        PropSpec::new("opacity", number(Unit::Plain)).writable(),
    ];
    let expression = vec![PropSpec::new("prop", PropType::Text).writable(), PropSpec::new("text", PropType::Text).writable()];
    let marker = vec![
        PropSpec::new("time", number(Unit::Seconds)).writable(),
        PropSpec::new("duration", number(Unit::Seconds)).writable(),
        PropSpec::new("comment", PropType::Text).writable(),
    ];
    vec![
        spec(COMP, comp, &[LAYER, MARKER], &[Create, Duplicate, Move, Set]),
        spec(
            LAYER,
            layer,
            &[EFFECT, MASK, MARKER, EXPRESSION, SHAPE_GROUP, SHAPE_PATH, SHAPE_FILL, SHAPE_STROKE],
            &[Create, Delete, Move, Set, SetKeys],
        ),
        spec(
            EFFECT,
            vec![PropSpec::new("effect", PropType::Text).writable(), PropSpec::new("uid", PropType::Int)],
            &[EXPRESSION],
            &[Create, Set, SetKeys],
        ),
        spec(MASK, mask, &[], &[Create, Set]),
        spec(MARKER, marker, &[], &[Create]),
        spec(EXPRESSION, expression, &[], &[Create, Delete, Set]),
        spec(PROJECT, vec![PropSpec::new("path", PropType::Text)], &[COMP, FOLDER, FOOTAGE], &[]),
        spec(FOLDER, vec![PropSpec::new("name", PropType::Text).writable()], &[COMP, FOLDER, FOOTAGE], &[Create, Move, Delete]),
        spec(FOOTAGE, footage, &[], &[Create, Move, Set]),
        spec(SHAPE_GROUP, shape(Vec::new()), &SHAPES, &shape_ops),
        spec(SHAPE_PATH, shape(vec![PropSpec::new("path", PropType::Path).writable().animatable()]), &[], &shape_ops),
        spec(SHAPE_FILL, shape(vec![PropSpec::new("color", PropType::Color).writable().animatable()]), &[], &shape_ops),
        spec(
            SHAPE_STROKE,
            shape(vec![
                PropSpec::new("color", PropType::Color).writable().animatable(),
                PropSpec::new("width", number(Unit::Pixels)).writable().animatable(),
            ]),
            &[],
            &shape_ops,
        ),
    ]
}

/// The properties an effect's parameters are on its `effect` node, for [`Schema::add_props`]. Buttons, gradients and
/// files have no type in a document and are left out.
pub fn effect_props(effect: &EffectSpec) -> Vec<PropSpec> {
    effect.params.iter().filter_map(|param| Some(PropSpec::new(&param.id, param_type(&param.kind)?).animatable())).collect()
}

fn param_type(kind: &ParamKind) -> Option<PropType> {
    let number = |unit| Some(PropType::Number { unit });
    match kind {
        ParamKind::Slider { percent: true, .. } | ParamKind::Percent { .. } => number(Unit::Percent),
        ParamKind::Slider { .. } | ParamKind::Int { .. } | ParamKind::Mask => number(Unit::Plain),
        ParamKind::Angle { .. } => number(Unit::Degrees),
        ParamKind::Checkbox { .. } => Some(PropType::Bool),
        ParamKind::Point { .. } => Some(PropType::Point(2)),
        ParamKind::Point3 { .. } => Some(PropType::Point(3)),
        ParamKind::Color { .. } => Some(PropType::Color),
        ParamKind::Text { .. } | ParamKind::Custom { .. } | ParamKind::Curve { .. } => Some(PropType::Text),
        ParamKind::Choice { options, .. } => Some(PropType::Enum(options.iter().map(|option| option.id.clone()).collect())),
        ParamKind::Layer => Some(PropType::Ref(LAYER.into())),
        ParamKind::Button | ParamKind::Gradient { .. } | ParamKind::File { .. } => None,
    }
}

/// The smallest schema that answers this family, for an app to start from and for tests.
pub fn schema(app: &str) -> Schema {
    Schema { app: app.into(), version: 1, kinds: family(), time: Some(TimeBase::Seconds), families: vec![FAMILY.into()], reserved_data: Vec::new() }
}

fn get(node: NodeRef, props: &[&str]) -> DocRead {
    DocRead::Get { node, props: props.iter().map(|prop| PropPath::from(*prop)).collect(), at: None }
}

/// The read [`comp_info`] reads its answer from.
pub fn comp_read(comp: NodeRef) -> DocRead {
    get(comp, &COMP_PROPS)
}

/// The read [`layer_info`] reads its answer from.
pub fn layer_read(layer: NodeRef) -> DocRead {
    get(layer, &LAYER_PROPS)
}

struct Answer<'a> {
    names: &'a [&'a str],
    values: &'a [Option<DocValue>],
}

impl<'a> Answer<'a> {
    fn new(names: &'a [&'a str], info: &'a DocInfo) -> Result<Answer<'a>, String> {
        match info {
            DocInfo::Values(values) if values.len() == names.len() => Ok(Answer { names, values }),
            other => Err(format!("the app answered {other:?} where the values of {names:?} were asked for")),
        }
    }

    fn value(&self, name: &str) -> Option<&'a DocValue> {
        self.names.iter().position(|known| *known == name).and_then(|at| self.values.get(at)).and_then(Option::as_ref)
    }

    fn missing(&self, name: &str) -> String {
        format!("the app's answer has no `{name}` of the type the motion family reads")
    }

    fn text(&self, name: &str) -> Result<String, String> {
        match self.value(name) {
            Some(DocValue::Text(text) | DocValue::Enum(text)) => Ok(text.clone()),
            _ => Err(self.missing(name)),
        }
    }

    fn number(&self, name: &str) -> Result<f64, String> {
        match self.value(name) {
            Some(DocValue::Number(number)) => Ok(*number),
            _ => Err(self.missing(name)),
        }
    }

    fn pair(&self, name: &str) -> Result<[f64; 2], String> {
        match self.value(name) {
            Some(DocValue::Point(point)) => <[f64; 2]>::try_from(point.as_slice()).map_err(|_| self.missing(name)),
            _ => Err(self.missing(name)),
        }
    }

    fn flag(&self, name: &str) -> Result<bool, String> {
        match self.value(name) {
            Some(DocValue::Bool(flag)) => Ok(*flag),
            _ => Err(self.missing(name)),
        }
    }
}

pub fn comp_info(comp: NodeRef, info: &DocInfo) -> Result<CompInfo, String> {
    let answer = Answer::new(&COMP_PROPS, info)?;
    let size = answer.pair("size")?;
    Ok(CompInfo {
        id: CompId(comp.0),
        name: answer.text("name")?,
        size: [size[0] as u32, size[1] as u32],
        pixel_aspect: answer.number("pixel_aspect")?,
        frame_rate: answer.number("frame_rate")?,
        duration: answer.number("duration")?,
        work_area: answer.pair("work_area")?,
    })
}

pub fn layer_info(layer: NodeRef, info: &DocInfo) -> Result<LayerInfo, String> {
    let answer = Answer::new(&LAYER_PROPS, info)?;
    let index = match answer.value("index") {
        Some(DocValue::Int(index)) => u32::try_from(*index).map_err(|_| answer.missing("index"))?,
        _ => return Err(answer.missing("index")),
    };
    let parent = match answer.value("parent") {
        Some(DocValue::Node(Some(Ref::Node(parent)))) => Some(LayerId(parent.0)),
        Some(DocValue::Node(None)) | None => None,
        Some(_) => return Err(answer.missing("parent")),
    };
    Ok(LayerInfo {
        id: LayerId(layer.0),
        name: answer.text("name")?,
        index,
        kind: answer.text("kind")?,
        span: answer.pair("span")?,
        parent,
        selected: answer.flag("selected")?,
        three_d: answer.flag("three_d")?,
    })
}

/// A motion value as the document protocol carries it. A choice is an enum value and a layer a node.
pub fn value(value: &doc::DocValue) -> DocValue {
    match value {
        doc::DocValue::Number(number) => DocValue::Number(*number),
        doc::DocValue::List(list) => DocValue::Point(list.clone()),
        doc::DocValue::Bool(flag) => DocValue::Bool(*flag),
        doc::DocValue::Text(text) => DocValue::Text(text.clone()),
        doc::DocValue::Path(path) => DocValue::Path(path.clone()),
        doc::DocValue::Choice(choice) => DocValue::Enum(choice.clone()),
        doc::DocValue::Layer(layer) => DocValue::Node(layer.map(|layer| Ref::Node(NodeRef(layer)))),
    }
}

/// [`value`] the other way; `None` for a value the motion family has no type for.
pub fn motion_value(value: &DocValue) -> Option<doc::DocValue> {
    Some(match value {
        DocValue::Number(number) => doc::DocValue::Number(*number),
        DocValue::Point(point) => doc::DocValue::List(point.clone()),
        DocValue::Bool(flag) => doc::DocValue::Bool(*flag),
        DocValue::Text(text) => doc::DocValue::Text(text.clone()),
        DocValue::Path(path) => doc::DocValue::Path(path.clone()),
        DocValue::Enum(choice) => doc::DocValue::Choice(choice.clone()),
        DocValue::Node(None) => doc::DocValue::Layer(None),
        DocValue::Node(Some(Ref::Node(layer))) => doc::DocValue::Layer(Some(layer.0)),
        _ => return None,
    })
}

fn pair<T>(of: impl Fn(&T) -> DocValue, both: &[T; 2]) -> DocValue {
    DocValue::List(both.iter().map(of).collect())
}

fn both<T: Copy>(value: Option<&DocValue>, of: impl Fn(&DocValue) -> Option<T>) -> Option<[T; 2]> {
    match value? {
        DocValue::List(list) => match list.as_slice() {
            [first, second] => Some([of(first)?, of(second)?]),
            _ => None,
        },
        _ => None,
    }
}

/// A motion key as the document protocol carries it: its time in composition seconds, and its interpolation, eases,
/// spatial tangents and flags under [`Key::more`].
pub fn key(key: &doc::Key) -> Key {
    let interp = |interp: &Interp| DocValue::Enum(INTERPS.iter().find(|(known, _)| known == interp).map_or("linear", |(_, name)| name).into());
    let mut more = BTreeMap::from([("interp".to_string(), pair(interp, &key.interp))]);
    if !key.ease.is_empty() {
        more.insert("ease".into(), eases_value(&key.ease));
    }
    if let Some(spatial) = &key.spatial {
        more.insert("spatial".into(), pair(|tangent: &[f64; 3]| DocValue::Point(tangent.to_vec()), spatial));
    }
    for (name, on) in [("continuous", key.continuous), ("auto_bezier", key.auto_bezier), ("roving", key.roving)] {
        if on {
            more.insert(name.into(), DocValue::Bool(true));
        }
    }
    Key { time: Time::Seconds(key.time), value: value(&key.value), more }
}

/// [`key`] the other way; `None` for a key that is not in seconds or holds what a motion key cannot.
pub fn motion_key(key: &Key) -> Option<doc::Key> {
    let Time::Seconds(time) = key.time else { return None };
    let interp = |value: &DocValue| match value {
        DocValue::Enum(name) => INTERPS.iter().find(|(_, known)| known == name).map(|(interp, _)| *interp),
        _ => None,
    };
    let tangent = |value: &DocValue| match value {
        DocValue::Point(point) => <[f64; 3]>::try_from(point.as_slice()).ok(),
        _ => None,
    };
    let eases = match key.more.get("ease") {
        Some(eases) => eases_of(eases)?,
        None => Vec::new(),
    };
    let on = |name: &str| matches!(key.more.get(name), Some(DocValue::Bool(true)));
    Some(doc::Key {
        time,
        value: motion_value(&key.value)?,
        interp: both(key.more.get("interp"), interp).unwrap_or_default(),
        ease: eases,
        spatial: match key.more.get("spatial") {
            Some(spatial) => Some(both(Some(spatial), tangent)?),
            None => None,
        },
        continuous: on("continuous"),
        auto_bezier: on("auto_bezier"),
        roving: on("roving"),
    })
}

fn eases_value(eases: &[[Ease; 2]]) -> DocValue {
    let side = |ease: &Ease| DocValue::Point(vec![ease.speed, ease.influence]);
    DocValue::List(eases.iter().map(|sides| pair(side, sides)).collect())
}

fn eases_of(value: &DocValue) -> Option<Vec<[Ease; 2]>> {
    let side = |value: &DocValue| match value {
        DocValue::Point(point) => <[f64; 2]>::try_from(point.as_slice()).ok().map(|[speed, influence]| Ease { speed, influence }),
        _ => None,
    };
    match value {
        DocValue::List(eases) => eases.iter().map(|sides| both(Some(sides), side)).collect(),
        _ => None,
    }
}

const SPATIAL_PROPERTY: &str = "spatial_property";
const PATH_LENGTH: &str = "path_length";
const AUTO_EASE: &str = "auto_ease";

/// What the app knows about a key beyond what a plugin sets. The app puts it on the keys it answers
/// [`DocRead::Keys`] with; an edit that writes keys ignores it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyInfo {
    /// The key is on a spatial property: its value moves along a motion path, so one ease covers every dimension and
    /// speeds are path units per second.
    pub spatial: bool,
    /// The length of the motion path from this key to the next, in the property's units. `None` off a spatial property
    /// and on the last key.
    pub path_length: Option<f64>,
    /// While the key's ease is automatic ([`doc::Key::auto_bezier`]), the eases the app computes and plays in place of
    /// the stored [`doc::Key::ease`]: `[in, out]` per eased dimension, one on a spatial property, in the same units. A
    /// linear or hold side still plays as its interpolation says. `None` when the stored ease is what plays.
    pub auto_ease: Option<Vec<[Ease; 2]>>,
}

/// The [`KeyInfo`] the app put on `key`.
pub fn key_info(key: &Key) -> KeyInfo {
    let path_length = match key.more.get(PATH_LENGTH) {
        Some(DocValue::Number(length)) => Some(*length),
        _ => None,
    };
    KeyInfo {
        spatial: matches!(key.more.get(SPATIAL_PROPERTY), Some(DocValue::Bool(true))),
        path_length,
        auto_ease: key.more.get(AUTO_EASE).and_then(eases_of),
    }
}

/// `key` carrying `info` and no other, for an app answering [`DocRead::Keys`].
pub fn with_info(mut key: Key, info: &KeyInfo) -> Key {
    let entries = [
        (SPATIAL_PROPERTY, info.spatial.then_some(DocValue::Bool(true))),
        (PATH_LENGTH, info.path_length.map(DocValue::Number)),
        (AUTO_EASE, info.auto_ease.as_deref().map(eases_value)),
    ];
    for (name, entry) in entries {
        match entry {
            Some(entry) => key.more.insert(name.into(), entry),
            None => key.more.remove(name),
        };
    }
    key
}

fn create(kind: &str, parent: Ref, props: Vec<(&str, DocValue)>) -> DocOp {
    DocOp::Create { kind: kind.into(), parent, index: None, props: props.into_iter().map(|(name, value)| (PropPath::from(name), value)).collect() }
}

fn text(text: &str) -> DocValue {
    DocValue::Text(text.into())
}

/// A new layer in `comp`.
pub fn new_layer(comp: Ref, kind: &LayerKind, name: &str) -> DocOp {
    let (kind, more) = match kind {
        LayerKind::Null => ("null", vec![]),
        LayerKind::Solid { colour, size } => (
            "solid",
            vec![("solid_colour", DocValue::Color(*colour)), ("solid_size", DocValue::Point(size.iter().map(|side| f64::from(*side)).collect()))],
        ),
        LayerKind::Shape => ("shape", vec![]),
        LayerKind::Text => ("text", vec![]),
        LayerKind::Adjustment => ("adjustment", vec![]),
        LayerKind::Camera => ("camera", vec![]),
        LayerKind::Light => ("light", vec![]),
        LayerKind::Footage { item } => ("footage", vec![("footage", DocValue::Int(i64::try_from(*item).unwrap_or(i64::MAX)))]),
    };
    create(LAYER, comp, [("name", text(name)), ("kind", DocValue::Enum(kind.into()))].into_iter().chain(more).collect())
}

/// The effect `effect` (its id in the app) applied to `layer`.
pub fn apply_effect(layer: Ref, effect: &str) -> DocOp {
    create(EFFECT, layer, vec![("effect", text(effect))])
}

fn mask_props(mask: &MaskPath) -> Vec<(&'static str, DocValue)> {
    let points = |points: &[[f64; 2]]| DocValue::List(points.iter().map(|point| DocValue::Point(point.to_vec())).collect());
    let path = doc::BezierPath { vertices: mask.vertices.clone(), ins: mask.ins.clone(), outs: mask.outs.clone(), closed: mask.closed };
    vec![
        ("name", text(&mask.name)),
        ("points", points(&mask.points)),
        ("path", DocValue::Path(path)),
        ("inverted", DocValue::Bool(mask.inverted)),
        ("mode", DocValue::Enum(mode_name(mask.mode))),
        ("feather", DocValue::Point(mask.feather.to_vec())),
        ("expansion", DocValue::Number(mask.expansion)),
        ("opacity", DocValue::Number(mask.opacity)),
    ]
}

/// Writes one property of a mask node into `mask`, for an app that keeps its masks as [`MaskPath`]s.
pub fn write_mask(mask: &mut MaskPath, prop: &str, value: &DocValue) -> Result<(), String> {
    let pair = |point: &DocValue| match point {
        DocValue::Point(point) => <[f64; 2]>::try_from(point.as_slice()).ok(),
        _ => None,
    };
    let wrong = || format!("`{prop}` of a mask cannot hold that value");
    match (prop, value) {
        ("name", DocValue::Text(name)) => mask.name = name.clone(),
        ("points", DocValue::List(points)) => mask.points = points.iter().map(pair).collect::<Option<_>>().ok_or_else(wrong)?,
        ("path", DocValue::Path(path)) => {
            (mask.vertices, mask.ins, mask.outs, mask.closed) = (path.vertices.clone(), path.ins.clone(), path.outs.clone(), path.closed);
        }
        ("inverted", DocValue::Bool(inverted)) => mask.inverted = *inverted,
        ("mode", DocValue::Enum(mode)) => mask.mode = MASK_MODES.into_iter().find(|known| mode_name(*known) == *mode).ok_or_else(wrong)?,
        ("feather", feather) => mask.feather = pair(feather).ok_or_else(wrong)?,
        ("expansion", DocValue::Number(expansion)) => mask.expansion = *expansion,
        ("opacity", DocValue::Number(opacity)) => mask.opacity = *opacity,
        _ => return Err(wrong()),
    }
    Ok(())
}

/// A new mask on `layer`.
pub fn add_mask(layer: Ref, mask: &MaskPath) -> DocOp {
    create(MASK, layer, mask_props(mask))
}

/// A marker on a comp or a layer.
pub fn add_marker(owner: Ref, marker: &Marker) -> DocOp {
    create(
        MARKER,
        owner,
        vec![("time", DocValue::Number(marker.time)), ("duration", DocValue::Number(marker.duration)), ("comment", text(&marker.comment))],
    )
}

pub fn rename(layer: Ref, name: &str) -> DocOp {
    DocOp::Set { node: layer, prop: "name".into(), value: text(name) }
}

pub fn remove(layer: Ref) -> DocOp {
    DocOp::Delete { node: layer }
}

/// Makes `parent` the layer `layer` follows, or with `None` frees it.
pub fn parent(layer: Ref, parent: Option<Ref>) -> DocOp {
    DocOp::Set { node: layer, prop: "parent".into(), value: DocValue::Node(parent) }
}

/// Keys on a property of a layer or an effect; with `replace` they take the place of the ones it has.
pub fn set_keys(node: Ref, prop: PropPath, keys: &[doc::Key], replace: bool) -> DocOp {
    DocOp::SetKeys { node, prop, keys: keys.iter().map(key).collect(), replace }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_schema() -> Schema {
        let mut schema = schema("testcraft");
        schema.kinds.push(KindSpec { name: "camera_rig".into(), props: vec![], children: Children::None, ops: Default::default() });
        for kind in &mut schema.kinds {
            kind.props.push(PropSpec::new("label_colour", PropType::Color).writable());
            kind.ops.insert(OpKind::Duplicate);
        }
        schema
    }

    #[test]
    fn the_motion_wrappers_kinds_and_props_exist_in_a_motion_schema() {
        let schema = app_schema();
        assert!(schema.families.iter().any(|family| family == FAMILY));
        assert_eq!(schema.covers(&family()), Ok(()));

        for (kind, prop) in family().iter().flat_map(|kind| kind.props.iter().map(move |prop| (kind.name.clone(), prop.name.clone()))) {
            let mut without = app_schema();
            let at = without.kinds.iter().position(|found| found.name == kind).unwrap();
            without.kinds[at].props.retain(|found| found.name != prop);
            let error = without.covers(&family()).unwrap_err();
            assert!(error.contains(&kind) && error.contains(&prop), "{error}");
        }
        let mut read_only = app_schema();
        read_only.kinds[1].props[0].writable = false;
        assert!(read_only.covers(&family()).is_err(), "a layer's name must be writable");
        let mut retyped = app_schema();
        retyped.kinds[0].props[1].ty = PropType::Point(3);
        assert!(retyped.covers(&family()).is_err());
        let mut no_keys = app_schema();
        no_keys.kinds[1].ops.remove(&OpKind::SetKeys);
        assert!(no_keys.covers(&family()).is_err());
        let mut no_masks = app_schema();
        no_masks.kinds.retain(|kind| kind.name != MASK);
        assert!(no_masks.covers(&family()).is_err());
    }

    #[test]
    fn a_motion_key_and_value_come_back_as_they_went() {
        let full = doc::Key {
            time: 1.5,
            value: doc::DocValue::List(vec![10.0, 20.0, 0.0]),
            interp: [Interp::Bezier, Interp::Hold],
            ease: vec![[Ease { speed: 0.0, influence: 33.3 }, Ease { speed: 2.0, influence: 75.0 }]],
            spatial: Some([[1.0, 2.0, 3.0], [-1.0, -2.0, -3.0]]),
            continuous: true,
            auto_bezier: false,
            roving: true,
        };
        let plain = doc::Key { time: 0.0, value: doc::DocValue::Choice("add".into()), ..Default::default() };
        let layer = doc::Key { value: doc::DocValue::Layer(Some(7)), ..plain.clone() };
        for sent in [full, plain, layer] {
            assert_eq!(motion_key(&key(&sent)), Some(sent));
        }
        let frames = Key { time: Time::Count(3), value: DocValue::Number(1.0), more: BTreeMap::new() };
        assert_eq!(motion_key(&frames), None, "a motion key is in seconds");
    }

    #[test]
    fn a_motion_keys_info_reads_back_and_the_typed_key_leaves_it_behind() {
        let sent = doc::Key { time: 1.0, value: doc::DocValue::List(vec![10.0, 20.0]), auto_bezier: true, ..Default::default() };
        let auto = vec![[Ease { speed: 40.0, influence: 16.0 }, Ease { speed: 45.0, influence: 17.0 }]];
        let info = KeyInfo { spatial: true, path_length: Some(250.0), auto_ease: Some(auto) };
        let told = with_info(key(&sent), &info);
        assert_eq!(key_info(&told), info);
        assert_eq!(motion_key(&told), Some(sent.clone()), "a write takes the key and none of its info");
        assert_eq!(key_info(&key(&sent)), KeyInfo::default());
        assert_eq!(with_info(told, &KeyInfo::default()), key(&sent), "info is replaced, not added to");
    }

    #[test]
    fn comp_and_layer_reads_come_back_typed() {
        let values = |values: Vec<DocValue>| DocInfo::Values(values.into_iter().map(Some).collect());
        let point = |x: f64, y: f64| DocValue::Point(vec![x, y]);
        let comp =
            values(vec![text("Main"), point(1920.0, 1080.0), DocValue::Number(1.0), DocValue::Number(24.0), DocValue::Number(10.0), point(0.0, 5.0)]);
        assert!(comp_read(NodeRef(3)).answered_by(&comp));
        let info = comp_info(NodeRef(3), &comp).unwrap();
        assert_eq!((info.id, info.name.as_str(), info.size, info.work_area), (CompId(3), "Main", [1920, 1080], [0.0, 5.0]));

        let mut layer = vec![
            Some(text("Title")),
            Some(DocValue::Int(2)),
            Some(DocValue::Enum("text".into())),
            Some(point(0.0, 4.0)),
            Some(DocValue::Node(Some(Ref::Node(NodeRef(9))))),
            Some(DocValue::Bool(true)),
            Some(DocValue::Bool(false)),
        ];
        let info = layer_info(NodeRef(5), &DocInfo::Values(layer.clone())).unwrap();
        assert_eq!((info.id, info.parent, info.kind.as_str(), info.index, info.selected), (LayerId(5), Some(LayerId(9)), "text", 2, true));
        layer[4] = None;
        assert_eq!(layer_info(NodeRef(5), &DocInfo::Values(layer.clone())).unwrap().parent, None);
        layer[0] = Some(DocValue::Number(1.0));
        assert!(layer_info(NodeRef(5), &DocInfo::Values(layer)).is_err());
        assert!(comp_info(NodeRef(3), &DocInfo::Nodes(vec![])).is_err());
    }
}
