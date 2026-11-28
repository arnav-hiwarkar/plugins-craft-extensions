use std::collections::BTreeMap;

use super::{
    CompId, CompInfo, DocEdit, DocInfo, DocMade, DocRead, LayerId, LayerInfo, Marker, PropInfo, PropKeys, PropPath, PropRef, PropSeg, Ref, Selected,
};
use crate::doc_core::{self as core, NodeInfo, NodeRef, motion};
use crate::{Error, Result};

const EFFECTS: &str = "effects";

fn one(read: core::DocRead) -> Result<core::DocInfo> {
    core::read(vec![read])?.into_iter().next().ok_or_else(|| Error("the app gave no answer".into()))
}

fn unexpected<T>(info: core::DocInfo) -> Result<T> {
    Err(Error(format!("the app answered with {info:?}")))
}

fn node(read: core::DocRead) -> Result<Option<NodeInfo>> {
    match one(read)? {
        core::DocInfo::Node(found) => Ok(found),
        other => unexpected(other),
    }
}

fn nodes(read: core::DocRead, kind: &str) -> Result<Vec<NodeRef>> {
    match one(read)? {
        core::DocInfo::Nodes(found) => Ok(found.into_iter().filter(|info| info.kind == kind).map(|info| info.node).collect()),
        other => unexpected(other),
    }
}

fn values(node: NodeRef, props: &[&str]) -> Result<Vec<Option<core::DocValue>>> {
    match one(core::DocRead::Get { node, props: props.iter().map(|prop| core::PropPath::from(*prop)).collect(), at: None })? {
        core::DocInfo::Values(values) if values.len() == props.len() => Ok(values),
        other => unexpected(other),
    }
}

fn comp_node(comp: Option<CompId>) -> Result<NodeRef> {
    match comp {
        Some(comp) => Ok(NodeRef(comp.0)),
        None => node(core::DocRead::Active)?.map(|active| active.node).ok_or_else(|| Error("no comp is open".into())),
    }
}

fn number(value: Option<&core::DocValue>) -> Option<f64> {
    match value {
        Some(core::DocValue::Number(number)) => Some(*number),
        _ => None,
    }
}

fn text(value: Option<&core::DocValue>) -> Option<String> {
    match value {
        Some(core::DocValue::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

fn comp(node: NodeRef) -> Result<CompInfo> {
    motion::comp_info(node, &one(motion::comp_read(node))?).map_err(Error)
}

fn layers_of(node: NodeRef) -> Result<Vec<LayerInfo>> {
    let layers = nodes(core::DocRead::Children { node }, motion::LAYER)?;
    let answers = core::read(layers.iter().map(|layer| motion::layer_read(*layer)).collect())?;
    layers.iter().zip(&answers).map(|(layer, info)| motion::layer_info(*layer, info).map_err(Error)).collect()
}

/// Where the effect node `node` is, as the motion family names it: its layer and `effects/<its number>`.
fn effect_place(node: NodeRef) -> Option<(LayerId, PropPath)> {
    let layer = self::node(core::DocRead::Parent { node }).ok()??;
    let uid = match values(node, &["uid"]).ok()?.first() {
        Some(Some(core::DocValue::Int(uid))) => u64::try_from(*uid).ok()?,
        _ => return None,
    };
    Some((LayerId(layer.node.0), PropPath(vec![PropSeg::Id(EFFECTS.into()), PropSeg::Uid(uid)])))
}

/// The motion family's numbers answered from the open document: a comp or layer number is its node's number.
struct Remote;

impl motion::Nodes for Remote {
    fn comp(&self, comp: Option<CompId>) -> Option<NodeRef> {
        comp_node(comp).ok()
    }

    fn layer(&self, layer: LayerId) -> Option<NodeRef> {
        Some(NodeRef(layer.0))
    }

    fn effect(&self, layer: LayerId, uid: u64) -> Option<NodeRef> {
        let uid = i64::try_from(uid).ok()?;
        let filter = core::Filter { prop: "uid".into(), equals: core::DocValue::Int(uid) };
        let find = core::DocRead::Find { kind: Some(motion::EFFECT.into()), under: Some(NodeRef(layer.0)), where_: Some(filter) };
        nodes(find, motion::EFFECT).ok()?.first().copied()
    }

    fn mask(&self, layer: LayerId, index: u32) -> Option<NodeRef> {
        nodes(core::DocRead::Children { node: NodeRef(layer.0) }, motion::MASK).ok()?.get(usize::try_from(index).ok()?).copied()
    }

    fn expression(&self, layer: LayerId, path: &PropPath) -> Option<NodeRef> {
        let (under, driven) = motion::prop_node(&PropRef { layer: Ref::Id(layer), path: path.clone() }, self).ok()?;
        let filter = core::Filter { prop: "prop".into(), equals: core::DocValue::Text(motion::prop_text(&driven).ok()?) };
        let find = core::DocRead::Find { kind: Some(motion::EXPRESSION.into()), under: Some(under), where_: Some(filter) };
        nodes(find, motion::EXPRESSION).ok()?.first().copied()
    }
}

/// A key of a props struct as a step of a motion path: `@n` an effect's number, `#n` the nth child, else a name.
fn seg(key: &str) -> PropSeg {
    let number = |prefix: char| key.strip_prefix(prefix).and_then(|n| n.parse::<u64>().ok());
    match (number('@'), number('#')) {
        (Some(uid), _) => PropSeg::Uid(uid),
        (None, Some(nth)) => PropSeg::Nth(u32::try_from(nth).unwrap_or(u32::MAX)),
        _ => PropSeg::Id(key.into()),
    }
}

fn flatten(under: &PropPath, all: &BTreeMap<String, core::DocValue>, into: &mut Vec<PropInfo>) {
    for (key, value) in all {
        let step = seg(key);
        let uid = if let PropSeg::Uid(uid) = step { uid } else { 0 };
        let path = under.join(&PropPath(vec![step]));
        let info = |value, group| PropInfo { path: path.clone(), uid, name: key.clone(), value, animated: false, expression: None, group };
        match value {
            core::DocValue::Struct(inner) => {
                into.push(info(None, true));
                flatten(&path, inner, into);
            }
            leaf => into.push(info(motion::motion_value(leaf), false)),
        }
    }
}

fn props(layer: LayerId, under: Option<&PropPath>, depth: u32, time: Option<f64>) -> Result<Vec<PropInfo>> {
    let node = NodeRef(layer.0);
    let all = match one(core::DocRead::Get { node, props: Vec::new(), at: time.map(core::Time::Seconds) })? {
        core::DocInfo::Values(values) => match values.into_iter().next().flatten() {
            Some(core::DocValue::Struct(all)) => all,
            None => BTreeMap::new(),
            Some(other) => return Err(Error(format!("the app answered {other:?} where every property was asked for"))),
        },
        other => return unexpected(other),
    };
    let mut found = Vec::new();
    flatten(&PropPath::default(), &all, &mut found);
    let under = under.cloned().unwrap_or_default();
    found.retain(|prop| prop.path.0.starts_with(&under.0) && (depth == 0 || prop.path.0.len() <= under.0.len() + depth as usize));
    let expressions = nodes(core::DocRead::Find { kind: Some(motion::EXPRESSION.into()), under: Some(node), where_: None }, motion::EXPRESSION)?;
    for expression in expressions {
        let found_at = values(expression, &["prop", "text"])?;
        let driven = text(found_at.first().and_then(Option::as_ref)).map(|prop| super::PropPath::from(prop.as_str()));
        if let Some(prop) = found.iter_mut().find(|prop| Some(&prop.path) == driven.as_ref()) {
            prop.expression = text(found_at.get(1).and_then(Option::as_ref));
        }
    }
    Ok(found)
}

fn markers(owner: NodeRef) -> Result<Vec<Marker>> {
    let found = nodes(core::DocRead::Children { node: owner }, motion::MARKER)?;
    let marker = |node: &NodeRef| {
        let values = values(*node, &["time", "duration", "comment"])?;
        let at = |place: usize| values.get(place).and_then(Option::as_ref);
        Ok(Marker { time: number(at(0)).unwrap_or_default(), duration: number(at(1)).unwrap_or_default(), comment: text(at(2)).unwrap_or_default() })
    };
    found.iter().map(marker).collect()
}

fn selection_now() -> Result<Selected> {
    let active = node(core::DocRead::Active)?.map(|active| active.node);
    let layers = nodes(core::DocRead::Selection, motion::LAYER)?.into_iter().map(|node| LayerId(node.0)).collect();
    let time = match active {
        Some(comp) => number(values(comp, &["time"])?.first().and_then(Option::as_ref)).unwrap_or_default(),
        None => 0.0,
    };
    Ok(Selected { comp: active.map(|node| CompId(node.0)), layers, props: Vec::new(), keys: Vec::new(), time })
}

fn answer(read: &DocRead) -> Result<DocInfo> {
    Ok(match read {
        DocRead::Project => {
            let root = node(core::DocRead::Root)?.ok_or_else(|| Error("no project is open".into()))?;
            let path = text(values(root.node, &["path"])?.first().and_then(Option::as_ref));
            let comps = nodes(core::DocRead::Children { node: root.node }, motion::COMP)?;
            DocInfo::Project { path, comps: comps.into_iter().map(comp).collect::<Result<_>>()? }
        }
        DocRead::Comp { comp: asked } => DocInfo::Comp(comp(comp_node(*asked)?)?),
        DocRead::Layers { comp } => DocInfo::Layers(layers_of(comp_node(*comp)?)?),
        DocRead::Props { layer, under, depth, time } => DocInfo::Props(props(*layer, under.as_ref(), *depth, *time)?),
        DocRead::Keys { props } => {
            let keys = |prop: &PropRef| {
                let (node, path) = motion::prop_node(prop, &Remote).map_err(Error)?;
                let keys = match one(core::DocRead::Keys { node, prop: path })? {
                    core::DocInfo::Keys(keys) => keys,
                    other => return unexpected(other),
                };
                let keys = keys
                    .iter()
                    .map(motion::motion_key)
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| Error("a key the motion family cannot hold".into()))?;
                Ok(PropKeys { prop: prop.clone(), keys, selected: Vec::new() })
            };
            DocInfo::Keys(props.iter().map(keys).collect::<Result<_>>()?)
        }
        DocRead::Selection => DocInfo::Selection(selection_now()?),
        DocRead::Markers { comp, layer } => {
            let owner = match layer {
                Some(layer) => NodeRef(layer.0),
                None => comp_node(*comp)?,
            };
            DocInfo::Markers(markers(owner)?)
        }
        DocRead::Effect { .. } => DocInfo::Effect(match node(core::DocRead::Own)? {
            Some(own) => effect_place(own.node).map(|(layer, path)| PropRef { layer: Ref::Id(layer), path }),
            None => None,
        }),
    })
}

/// Asks the app several questions about the open project at once; the answers come in the same order. Each is
/// read through the motion family over the document protocol.
pub fn read(reads: Vec<DocRead>) -> Result<Vec<DocInfo>> {
    reads.iter().map(answer).collect()
}

pub fn layers(comp: Option<CompId>) -> Result<Vec<LayerInfo>> {
    layers_of(comp_node(comp)?)
}

pub fn selection() -> Result<Selected> {
    selection_now()
}

pub fn keys(props: &[PropRef]) -> Result<Vec<PropKeys>> {
    match answer(&DocRead::Keys { props: props.to_vec() })? {
        DocInfo::Keys(keys) => Ok(keys),
        other => Err(Error(format!("the app answered with {other:?}"))),
    }
}

/// The effect instance whose call asks, as a property, wherever it now is.
pub fn own_effect(_instance: u64) -> Result<Option<PropRef>> {
    Ok(node(core::DocRead::Own)?.and_then(|own| effect_place(own.node)).map(|(layer, path)| PropRef { layer: Ref::Id(layer), path }))
}

pub(super) fn edit(edit: &DocEdit) -> Result<Vec<DocMade>> {
    let lowered = motion::lower(edit, &Remote).map_err(Error)?;
    let made = core::edit(lowered.edit.clone())?;
    lowered.raise(&made, |node| Some(LayerId(node.0)), effect_place).map_err(Error)
}
