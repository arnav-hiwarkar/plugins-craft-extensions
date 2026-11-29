use std::collections::BTreeMap;

use craft_plugin::MaskPath;
use craft_plugin::doc::{CompId, CompInfo, DocEdit, DocMade, Ease, Key, LayerId, LayerInfo, LayerKind, Marker, PropPath, PropSeg, Selected};
use craft_plugin::doc_core::{self as core, NodeInfo, NodeRef, PropSpec, PropType, Schema, Unit, motion};
use serde_json::Value;

/// One property of a [`FakeDoc`] layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FakeProp {
    pub value: Option<craft_plugin::doc::DocValue>,
    pub keys: Vec<Key>,
    pub expression: Option<String>,
    pub group: Option<String>,
    pub uid: u64,
    /// The property's keys move along a motion path. The fake takes `transform/position` and `transform/anchor_point`
    /// for one without being told.
    pub spatial: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct FakeLayer {
    info: LayerInfo,
    props: BTreeMap<PropPath, FakeProp>,
    masks: Vec<(u64, MaskPath)>,
    markers: Vec<(u64, Marker)>,
    expressions: BTreeMap<PropPath, u64>,
    comp: u64,
    source: Option<u64>,
}

/// A node the fake document keeps only as its kind and properties: a comp besides the first, a folder, footage or a
/// shape item.
#[derive(Clone, Debug, PartialEq)]
struct Item {
    id: u64,
    kind: String,
    parent: u64,
    props: BTreeMap<String, core::DocValue>,
}

/// An in-memory document with one comp, so a plugin's commands and tasks can read and edit it in tests without the app.
/// It answers the document protocol over the motion family; every node has its own number, whatever its kind, and a
/// comp or layer number is its node's number. An edit applies whole, as one undo step, or leaves the document as it was.
#[derive(Clone, Debug, PartialEq)]
pub struct FakeDoc {
    pub comp: CompInfo,
    pub selection: Selected,
    /// The schema the kit checks this document's reads and edits against; a test adds the params of the effects it
    /// uses with [`Schema::add_props`].
    pub schema: Schema,
    /// What the app can run, answered to [`core::DocRead::Catalogue`].
    pub catalogue: Vec<core::CatalogueItem>,
    project: u64,
    comp_parent: u64,
    layers: Vec<FakeLayer>,
    items: Vec<Item>,
    markers: Vec<(u64, Marker)>,
    undo: Vec<String>,
    next: u64,
}

impl Default for FakeDoc {
    fn default() -> Self {
        FakeDoc::new()
    }
}

fn kind_name(kind: &LayerKind) -> &'static str {
    match kind {
        LayerKind::Null => "null",
        LayerKind::Solid { .. } => "solid",
        LayerKind::Shape => "shape",
        LayerKind::Text => "text",
        LayerKind::Adjustment => "adjustment",
        LayerKind::Camera => "camera",
        LayerKind::Light => "light",
        LayerKind::Footage { .. } => "footage",
    }
}

const EFFECTS: &str = "effects";

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Project,
    Comp,
    Layer(LayerId),
    Effect(LayerId, PropPath),
    Mask(LayerId, u64),
    Marker(Option<LayerId>, u64),
    Expression(LayerId, PropPath),
    Item(u64),
}

fn old_path(path: &core::PropPath) -> PropPath {
    let seg = |seg: &core::Seg| match seg {
        core::Seg::Name(name) => PropSeg::Id(name.clone()),
        core::Seg::Index(place) => PropSeg::Nth(*place),
    };
    PropPath(path.0.iter().map(seg).collect())
}

fn key_of(seg: &PropSeg) -> String {
    match seg {
        PropSeg::Id(name) => name.clone(),
        PropSeg::Uid(uid) => format!("@{uid}"),
        PropSeg::Nth(nth) => format!("#{nth}"),
    }
}

fn motion_path(path: &PropPath) -> bool {
    matches!(path.0.as_slice(), [PropSeg::Id(group), PropSeg::Id(name)] if group == "transform" && (name == "position" || name == "anchor_point"))
}

/// A point in two or three dimensions, which is what moves along a path.
fn coordinates(value: &craft_plugin::doc::DocValue) -> Option<[f64; 3]> {
    match value {
        craft_plugin::doc::DocValue::List(list) if (2..=3).contains(&list.len()) => {
            Some(std::array::from_fn(|axis| list.get(axis).copied().unwrap_or_default()))
        }
        _ => None,
    }
}

fn numbers(value: &craft_plugin::doc::DocValue) -> Option<Vec<f64>> {
    match value {
        craft_plugin::doc::DocValue::Number(number) => Some(vec![*number]),
        craft_plugin::doc::DocValue::List(list) => Some(list.clone()),
        _ => None,
    }
}

fn distance(from: [f64; 3], to: [f64; 3]) -> f64 {
    from.iter().zip(to).map(|(from, to)| (to - from).powi(2)).sum::<f64>().sqrt()
}

/// The length of the cubic path between two keys, from their stored tangents; a key without tangents leaves straight.
fn path_length(from: &Key, to: &Key) -> Option<f64> {
    const STEPS: u32 = 256;
    let (start, end) = (coordinates(&from.value)?, coordinates(&to.value)?);
    let leaving = from.spatial.map_or([0.0; 3], |[_, out]| out);
    let arriving = to.spatial.map_or([0.0; 3], |[into, _]| into);
    let at = |step: u32| -> [f64; 3] {
        let t = f64::from(step) / f64::from(STEPS);
        let s = 1.0 - t;
        let weights = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
        std::array::from_fn(|axis| {
            let controls = [start[axis], start[axis] + leaving[axis], end[axis] + arriving[axis], end[axis]];
            weights.iter().zip(controls).map(|(weight, control)| weight * control).sum()
        })
    };
    Some((0..STEPS).map(|step| distance(at(step), at(step + 1))).sum())
}

/// An automatic ease takes the slope from the key before to the key after, at a sixth's influence, on both sides.
fn auto_eases(keys: &[Key], at: usize, spatial: bool) -> Option<Vec<[Ease; 2]>> {
    keys.get(at).filter(|key| key.auto_bezier)?;
    let (before, after) = (keys.get(at.checked_sub(1)?)?, keys.get(at + 1)?);
    let seconds = after.time - before.time;
    if seconds <= 0.0 {
        return None;
    }
    let changes = if spatial {
        vec![distance(coordinates(&before.value)?, coordinates(&after.value)?)]
    } else {
        numbers(&before.value)?.into_iter().zip(numbers(&after.value)?).map(|(before, after)| after - before).collect()
    };
    let eased = |change: f64| [Ease { speed: change / seconds, influence: 100.0 / 6.0 }; 2];
    Some(changes.into_iter().map(eased).collect())
}

fn key_info(keys: &[Key], at: usize, spatial: bool) -> motion::KeyInfo {
    let segment = keys.get(at).zip(keys.get(at + 1)).filter(|_| spatial);
    motion::KeyInfo { spatial, path_length: segment.and_then(|(from, to)| path_length(from, to)), auto_ease: auto_eases(keys, at, spatial) }
}

fn transform() -> PropSpec {
    let field = |name: &str| PropSpec::new(name, PropType::Number { unit: Unit::Plain }).writable().animatable();
    let fields = ["opacity", "scale", "rotation", "position", "anchor_point"].map(field).to_vec();
    PropSpec::new("transform", PropType::Struct(fields)).writable()
}

fn node_value(node: Option<NodeRef>) -> core::DocValue {
    core::DocValue::Node(node.map(core::Ref::Node))
}

impl FakeDoc {
    pub fn new() -> FakeDoc {
        let mut schema = motion::schema("testcraft");
        if let Some(layer) = schema.kinds.iter_mut().find(|kind| kind.name == motion::LAYER) {
            layer.props.push(transform());
        }
        let comp = CompInfo {
            id: CompId(2),
            name: "Comp 1".into(),
            size: [1920, 1080],
            pixel_aspect: 1.0,
            frame_rate: 30.0,
            duration: 10.0,
            work_area: [0.0, 10.0],
        };
        FakeDoc {
            comp,
            selection: Selected { comp: Some(CompId(2)), ..Selected::default() },
            schema,
            catalogue: Vec::new(),
            project: 1,
            comp_parent: 1,
            layers: Vec::new(),
            items: Vec::new(),
            markers: Vec::new(),
            undo: Vec::new(),
            next: 3,
        }
    }

    fn fresh(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    pub fn add_layer(&mut self, name: &str, kind: LayerKind) -> LayerId {
        self.push_layer(name, kind_name(&kind))
    }

    fn push_layer(&mut self, name: &str, kind: &str) -> LayerId {
        let comp = self.comp.id.0;
        self.push_layer_in(comp, name, kind)
    }

    fn push_layer_in(&mut self, comp: u64, name: &str, kind: &str) -> LayerId {
        let id = LayerId(self.fresh());
        let info = LayerInfo {
            id,
            name: name.into(),
            index: self.layers.len() as u32 + 1,
            kind: kind.into(),
            span: [0.0, self.comp.duration],
            parent: None,
            selected: false,
            three_d: false,
        };
        let layer =
            FakeLayer { info, props: BTreeMap::new(), masks: Vec::new(), markers: Vec::new(), expressions: BTreeMap::new(), comp, source: None };
        self.layers.push(layer);
        id
    }

    /// Adds effect `effect` to `layer` and returns its instance number, which is its node's number, and its path.
    pub fn add_effect(&mut self, layer: LayerId, effect: &str) -> Result<(u64, PropPath), String> {
        self.layer(layer)?;
        let uid = self.fresh();
        let path = PropPath(vec![PropSeg::Id(EFFECTS.into()), PropSeg::Uid(uid)]);
        self.layer_mut(layer)?.props.insert(path.clone(), FakeProp { group: Some(effect.into()), uid, ..FakeProp::default() });
        Ok((uid, path))
    }

    pub fn layers(&self) -> Vec<LayerInfo> {
        self.layers.iter().map(|layer| layer.info.clone()).collect()
    }

    /// The layers of the comp `comp`, the first comp or one made by an edit.
    pub fn layers_in(&self, comp: NodeRef) -> Vec<LayerInfo> {
        self.layers.iter().filter(|layer| layer.comp == comp.0).map(|layer| layer.info.clone()).collect()
    }

    /// Sets when `layer` starts and ends, its in-point and out-point, in comp seconds.
    pub fn set_span(&mut self, layer: LayerId, span: [f64; 2]) -> Result<(), String> {
        self.layer_mut(layer)?.info.span = span;
        Ok(())
    }

    pub fn prop(&self, layer: LayerId, path: &PropPath) -> Option<&FakeProp> {
        self.layers.iter().find(|found| found.info.id == layer)?.props.get(path)
    }

    pub fn set_prop(&mut self, layer: LayerId, path: PropPath, prop: FakeProp) -> Result<(), String> {
        self.layer_mut(layer)?.props.insert(path, prop);
        Ok(())
    }

    pub fn masks(&self, layer: LayerId) -> Vec<MaskPath> {
        self.layers
            .iter()
            .find(|found| found.info.id == layer)
            .map(|found| found.masks.iter().map(|(_, mask)| mask.clone()).collect())
            .unwrap_or_default()
    }

    /// The labels of the edits applied so far, one per undo step.
    pub fn undo_steps(&self) -> &[String] {
        &self.undo
    }

    fn layer(&self, id: LayerId) -> Result<&FakeLayer, String> {
        self.layers.iter().find(|found| found.info.id == id).ok_or(format!("no layer {}", id.0))
    }

    fn layer_mut(&mut self, id: LayerId) -> Result<&mut FakeLayer, String> {
        self.layers.iter_mut().find(|found| found.info.id == id).ok_or(format!("no layer {}", id.0))
    }

    fn effects(layer: &FakeLayer) -> impl Iterator<Item = (&PropPath, &FakeProp)> {
        layer.props.iter().filter(|(_, prop)| prop.group.is_some())
    }

    fn target(&self, node: NodeRef) -> Result<Target, String> {
        let number = node.0;
        if number == self.project {
            return Ok(Target::Project);
        }
        if number == self.comp.id.0 {
            return Ok(Target::Comp);
        }
        if self.items.iter().any(|item| item.id == number) {
            return Ok(Target::Item(number));
        }
        if let Some((id, _)) = self.markers.iter().find(|(id, _)| *id == number) {
            return Ok(Target::Marker(None, *id));
        }
        for layer in &self.layers {
            let id = layer.info.id;
            if id.0 == number {
                return Ok(Target::Layer(id));
            }
            if let Some((path, _)) = Self::effects(layer).find(|(_, prop)| prop.uid == number) {
                return Ok(Target::Effect(id, path.clone()));
            }
            if layer.masks.iter().any(|(mask, _)| *mask == number) {
                return Ok(Target::Mask(id, number));
            }
            if layer.markers.iter().any(|(marker, _)| *marker == number) {
                return Ok(Target::Marker(Some(id), number));
            }
            if let Some((path, _)) = layer.expressions.iter().find(|(_, expression)| **expression == number) {
                return Ok(Target::Expression(id, path.clone()));
            }
        }
        Err(format!("node {number} is not in the document"))
    }

    fn kind(&self, target: &Target) -> String {
        if let Target::Item(id) = target {
            return self.items.iter().find(|item| item.id == *id).map(|item| item.kind.clone()).unwrap_or_default();
        }
        Self::fixed_kind(target).to_string()
    }

    fn fixed_kind(target: &Target) -> &'static str {
        match target {
            Target::Item(_) => "",
            Target::Project => motion::PROJECT,
            Target::Comp => motion::COMP,
            Target::Layer(_) => motion::LAYER,
            Target::Effect(..) => motion::EFFECT,
            Target::Mask(..) => motion::MASK,
            Target::Marker(..) => motion::MARKER,
            Target::Expression(..) => motion::EXPRESSION,
        }
    }

    /// The kind of `node`, for the kit's schema checks.
    pub fn kind_of(&self, node: NodeRef) -> Option<String> {
        self.target(node).ok().map(|target| self.kind(&target))
    }

    fn info(&self, node: NodeRef) -> Option<NodeInfo> {
        self.kind_of(node).map(|kind| NodeInfo { node, kind })
    }

    fn infos(&self, nodes: impl IntoIterator<Item = u64>) -> Vec<NodeInfo> {
        nodes.into_iter().filter_map(|node| self.info(NodeRef(node))).collect()
    }

    fn children(&self, target: &Target) -> Result<Vec<u64>, String> {
        Ok(match target {
            Target::Project => self.items_under(self.project).collect(),
            Target::Comp => self.layers_of(self.comp.id.0).chain(self.markers.iter().map(|(id, _)| *id)).collect(),
            Target::Item(id) => self.items_under(*id).chain(self.layers_of(*id)).collect(),
            Target::Layer(id) => {
                let layer = self.layer(*id)?;
                let effects = Self::effects(layer).map(|(_, prop)| prop.uid);
                let masks = layer.masks.iter().map(|(mask, _)| *mask);
                let markers = layer.markers.iter().map(|(marker, _)| *marker);
                let expressions =
                    layer.expressions.iter().filter(|(path, _)| !path.0.iter().any(|seg| matches!(seg, PropSeg::Uid(_)))).map(|(_, id)| *id);
                effects.chain(masks).chain(markers).chain(expressions).chain(self.items_under(id.0)).collect()
            }
            Target::Effect(id, effect) => {
                let layer = self.layer(*id)?;
                layer
                    .expressions
                    .iter()
                    .filter(|(path, _)| path.0.starts_with(&effect.0) && path.0.len() > effect.0.len())
                    .map(|(_, id)| *id)
                    .collect()
            }
            _ => Vec::new(),
        })
    }

    fn parent(&self, target: &Target) -> Result<Option<u64>, String> {
        Ok(match target {
            Target::Project => None,
            Target::Comp => Some(self.comp_parent),
            Target::Item(id) => self.items.iter().find(|item| item.id == *id).map(|item| item.parent),
            Target::Layer(id) => Some(self.layer(*id)?.comp),
            Target::Marker(None, _) => Some(self.comp.id.0),
            Target::Effect(layer, _) | Target::Mask(layer, _) | Target::Marker(Some(layer), _) => Some(layer.0),
            Target::Expression(layer, path) => {
                let found = self.layer(*layer)?;
                let effect = Self::effects(found).find(|(effect, _)| path.0.starts_with(&effect.0));
                Some(effect.map_or(layer.0, |(_, prop)| prop.uid))
            }
        })
    }

    fn items_under(&self, parent: u64) -> impl Iterator<Item = u64> + '_ {
        let comp = (self.comp_parent == parent).then_some(self.comp.id.0);
        comp.into_iter().chain(self.items.iter().filter(move |item| item.parent == parent).map(|item| item.id))
    }

    fn layers_of(&self, comp: u64) -> impl Iterator<Item = u64> + '_ {
        self.layers.iter().filter(move |layer| layer.comp == comp).map(|layer| layer.info.id.0)
    }

    fn props_struct(layer: &FakeLayer, under: &PropPath) -> BTreeMap<String, core::DocValue> {
        let mut all = BTreeMap::new();
        for (path, prop) in layer.props.iter().filter(|(path, _)| path.0.len() > under.0.len() && path.0.starts_with(&under.0)) {
            let Some(next) = path.0.get(under.0.len()) else { continue };
            let here = PropPath(path.0.get(..=under.0.len()).unwrap_or_default().to_vec());
            let value = if path.0.len() > here.0.len() || prop.group.is_some() {
                Some(core::DocValue::Struct(Self::props_struct(layer, &here)))
            } else {
                prop.value.as_ref().map(motion::value)
            };
            if let Some(value) = value {
                all.entry(key_of(next)).or_insert(value);
            }
        }
        all
    }

    fn value(&self, target: &Target, prop: &core::PropPath) -> Result<Option<core::DocValue>, String> {
        let name = motion::prop_text(prop)?;
        let text = |text: &str| Some(core::DocValue::Text(text.into()));
        let number = |number: f64| Some(core::DocValue::Number(number));
        let pair = |pair: [f64; 2]| Some(core::DocValue::Point(pair.to_vec()));
        Ok(match target {
            Target::Project => None,
            Target::Item(id) => self.items.iter().find(|item| item.id == *id).and_then(|item| item.props.get(&name).cloned()),
            Target::Comp => match name.as_str() {
                "name" => text(&self.comp.name),
                "size" => pair(self.comp.size.map(f64::from)),
                "pixel_aspect" => number(self.comp.pixel_aspect),
                "frame_rate" => number(self.comp.frame_rate),
                "duration" => number(self.comp.duration),
                "work_area" => pair(self.comp.work_area),
                "time" => number(self.selection.time),
                _ => None,
            },
            Target::Layer(id) => {
                let layer = self.layer(*id)?;
                let info = &layer.info;
                match name.as_str() {
                    "name" => text(&info.name),
                    "index" => Some(core::DocValue::Int(i64::from(info.index))),
                    "kind" => Some(core::DocValue::Enum(info.kind.clone())),
                    "span" => pair(info.span),
                    "parent" => Some(node_value(info.parent.map(|parent| NodeRef(parent.0)))),
                    "selected" => Some(core::DocValue::Bool(self.selection.layers.contains(id))),
                    "three_d" => Some(core::DocValue::Bool(info.three_d)),
                    "source" => Some(node_value(layer.source.map(NodeRef))),
                    _ => layer.props.get(&old_path(prop)).and_then(|found| found.value.as_ref()).map(motion::value),
                }
            }
            Target::Effect(id, effect) => {
                let layer = self.layer(*id)?;
                let found = layer.props.get(effect);
                match name.as_str() {
                    "effect" => found.and_then(|found| found.group.as_deref()).and_then(text),
                    "uid" => found.and_then(|found| i64::try_from(found.uid).ok()).map(core::DocValue::Int),
                    _ => layer.props.get(&effect.join(&old_path(prop))).and_then(|found| found.value.as_ref()).map(motion::value),
                }
            }
            Target::Mask(id, mask) => {
                let found = self.layer(*id)?.masks.iter().find(|(at, _)| at == mask).map(|(_, mask)| mask);
                match name.as_str() {
                    "name" => found.and_then(|mask| text(&mask.name)),
                    "inverted" => found.map(|mask| core::DocValue::Bool(mask.inverted)),
                    _ => None,
                }
            }
            Target::Marker(owner, marker) => {
                let markers = match owner {
                    Some(layer) => &self.layer(*layer)?.markers,
                    None => &self.markers,
                };
                let found = markers.iter().find(|(at, _)| at == marker).map(|(_, marker)| marker);
                match name.as_str() {
                    "time" => found.and_then(|marker| number(marker.time)),
                    "duration" => found.and_then(|marker| number(marker.duration)),
                    "comment" => found.and_then(|marker| text(&marker.comment)),
                    _ => None,
                }
            }
            Target::Expression(id, path) => {
                let layer = self.layer(*id)?;
                let effect = Self::effects(layer).find(|(effect, _)| path.0.starts_with(&effect.0)).map(|(effect, _)| effect.0.len()).unwrap_or(0);
                let driven = path.0.get(effect..).unwrap_or_default().iter().map(key_of).collect::<Vec<_>>().join("/");
                match name.as_str() {
                    "prop" => text(&driven),
                    "text" => layer.props.get(path).and_then(|found| found.expression.as_deref()).and_then(text),
                    _ => None,
                }
            }
        })
    }

    fn get(&self, node: NodeRef, props: &[core::PropPath]) -> Result<Vec<Option<core::DocValue>>, String> {
        let target = self.target(node)?;
        if props.is_empty() {
            let all = match &target {
                Target::Layer(id) => Self::props_struct(self.layer(*id)?, &PropPath::default()),
                Target::Effect(id, effect) => Self::props_struct(self.layer(*id)?, effect),
                _ => BTreeMap::new(),
            };
            return Ok(vec![Some(core::DocValue::Struct(all))]);
        }
        props.iter().map(|prop| self.value(&target, prop)).collect()
    }

    /// Answers document-protocol reads, in order.
    pub fn read(&self, reads: &[core::DocRead]) -> Result<Vec<core::DocInfo>, String> {
        reads.iter().map(|read| self.answer(read)).collect()
    }

    fn answer(&self, read: &core::DocRead) -> Result<core::DocInfo, String> {
        Ok(match read {
            core::DocRead::Root => core::DocInfo::Node(self.info(NodeRef(self.project))),
            core::DocRead::Active => core::DocInfo::Node(self.info(NodeRef(self.comp.id.0))),
            core::DocRead::Own => core::DocInfo::Node(None),
            core::DocRead::Children { node } => core::DocInfo::Nodes(self.infos(self.children(&self.target(*node)?)?)),
            core::DocRead::Parent { node } => core::DocInfo::Node(self.parent(&self.target(*node)?)?.and_then(|parent| self.info(NodeRef(parent)))),
            core::DocRead::Get { node, props, .. } => core::DocInfo::Values(self.get(*node, props)?),
            core::DocRead::Keys { node, prop } => core::DocInfo::Keys(self.keys(*node, prop)?),
            core::DocRead::Find { kind, under, where_ } => {
                let candidates = match under {
                    Some(under) => self.children(&self.target(*under)?)?,
                    None => (1..self.next).collect(),
                };
                let mut found = Vec::new();
                for node in candidates.into_iter().map(NodeRef) {
                    let Some(info) = self.info(node) else { continue };
                    let kind_fits = kind.as_ref().is_none_or(|kind| *kind == info.kind);
                    let value_fits = match where_ {
                        Some(filter) => self.value(&self.target(node)?, &filter.prop)?.as_ref() == Some(&filter.equals),
                        None => true,
                    };
                    if kind_fits && value_fits {
                        found.push(info);
                    }
                }
                core::DocInfo::Nodes(found)
            }
            core::DocRead::Selection => core::DocInfo::Nodes(self.infos(self.selection.layers.iter().map(|layer| layer.0))),
            core::DocRead::Data { .. } => core::DocInfo::Data(None),
            core::DocRead::Catalogue { kinds } => {
                core::DocInfo::Catalogue(self.catalogue.iter().filter(|item| kinds.contains(&item.kind)).cloned().collect())
            }
        })
    }

    fn keys(&self, node: NodeRef, prop: &core::PropPath) -> Result<Vec<core::Key>, String> {
        let (layer, path) = match self.target(node)? {
            Target::Layer(layer) => (layer, old_path(prop)),
            Target::Effect(layer, effect) => (layer, effect.join(&old_path(prop))),
            _ => return Ok(Vec::new()),
        };
        let Some(found) = self.layer(layer)?.props.get(&path) else { return Ok(Vec::new()) };
        let spatial = (found.spatial || motion_path(&path)) && found.keys.iter().all(|key| coordinates(&key.value).is_some());
        let told = |(at, key)| motion::with_info(motion::key(key), &key_info(&found.keys, at, spatial));
        Ok(found.keys.iter().enumerate().map(told).collect())
    }

    fn node(made: &[core::DocMade], node: &core::Ref) -> Result<NodeRef, String> {
        match *node {
            core::Ref::Node(node) => Ok(node),
            core::Ref::Made { made: step } => match made.get(step as usize) {
                Some(core::DocMade::Node(node)) => Ok(*node),
                _ => Err(format!("step {step} made no node")),
            },
        }
    }

    fn prop_at(&mut self, layer: LayerId, path: PropPath) -> Result<&mut FakeProp, String> {
        Ok(self.layer_mut(layer)?.props.entry(path).or_default())
    }

    fn written(&mut self, target: Target, path: &core::PropPath) -> Result<&mut FakeProp, String> {
        match target {
            Target::Layer(layer) => self.prop_at(layer, old_path(path)),
            Target::Effect(layer, effect) => self.prop_at(layer, effect.join(&old_path(path))),
            _ => Err("only a layer or an effect has properties here".into()),
        }
    }

    /// Applies a document-protocol edit as one undo step, or changes nothing when a step fails; `command` answers
    /// `DocOp::Command` steps.
    pub fn apply_edit(
        &mut self,
        edit: &core::DocEdit,
        mut command: impl FnMut(&str, &Value) -> Result<Value, String>,
    ) -> Result<Vec<core::DocMade>, String> {
        let mut next = self.clone();
        let mut made = Vec::with_capacity(edit.ops.len());
        for (at, op) in edit.ops.iter().enumerate() {
            let result = next.apply(op, &made, &mut command).map_err(|why| format!("step {at}: {why}"))?;
            made.push(result);
        }
        next.undo.push(edit.label.clone());
        *self = next;
        Ok(made)
    }

    /// Applies a motion edit, lowered onto the document protocol through the motion family, and says what each of
    /// its steps made.
    pub fn edit(&mut self, edit: &DocEdit, command: impl FnMut(&str, &Value) -> Result<Value, String>) -> Result<Vec<DocMade>, String> {
        let lowered = motion::lower(edit, &*self)?;
        let mut next = self.clone();
        let made = next.apply_edit(&lowered.edit, command).map_err(|why| match why.split_once(": ") {
            Some((step, rest)) => {
                let at = step.strip_prefix("step ").and_then(|at| at.parse::<usize>().ok()).and_then(|at| lowered.from.get(at));
                at.map_or_else(|| why.clone(), |from| format!("step {from}: {rest}"))
            }
            None => why.clone(),
        })?;
        let layer = |node: NodeRef| match next.target(node) {
            Ok(Target::Layer(layer)) => Some(layer),
            _ => None,
        };
        let effect = |node: NodeRef| match next.target(node) {
            Ok(Target::Effect(layer, path)) => Some((layer, path)),
            _ => None,
        };
        let raised = lowered.raise(&made, layer, effect)?;
        if let Some(label) = next.undo.last_mut() {
            label.clone_from(&edit.label);
        }
        *self = next;
        Ok(raised)
    }

    fn create(&mut self, kind: &str, parent: Target, props: &[(core::PropPath, core::DocValue)]) -> Result<NodeRef, String> {
        let prop = |name: &str| props.iter().find(|(path, _)| *path == core::PropPath::from(name)).map(|(_, value)| value);
        let text = |name: &str| match prop(name) {
            Some(core::DocValue::Text(text) | core::DocValue::Enum(text)) => Ok(text.clone()),
            _ => Err(format!("a new {kind} needs `{name}`")),
        };
        let number = |name: &str| match prop(name) {
            Some(core::DocValue::Number(number)) => Ok(*number),
            _ => Err(format!("a new {kind} needs `{name}`")),
        };
        let source = match prop("source") {
            Some(core::DocValue::Node(Some(core::Ref::Node(node)))) => Some(node.0),
            _ => None,
        };
        match (kind, parent) {
            (motion::LAYER, comp @ (Target::Comp | Target::Item(_))) => {
                let comp = match comp {
                    Target::Item(id) if self.kind(&Target::Item(id)) == motion::COMP => id,
                    Target::Item(_) => return Err("a layer goes in a comp".into()),
                    _ => self.comp.id.0,
                };
                let layer = self.push_layer_in(comp, &text("name")?, &text("kind")?);
                self.layer_mut(layer)?.source = source;
                Ok(NodeRef(layer.0))
            }
            (
                motion::COMP
                | motion::FOLDER
                | motion::FOOTAGE
                | motion::SHAPE_GROUP
                | motion::SHAPE_PATH
                | motion::SHAPE_FILL
                | motion::SHAPE_STROKE,
                under,
            ) => {
                let parent = match under {
                    Target::Project => self.project,
                    Target::Comp => self.comp.id.0,
                    Target::Layer(layer) => layer.0,
                    Target::Item(id) => id,
                    _ => return Err(format!("the fake document cannot make a {kind} there")),
                };
                let props = props.iter().map(|(path, value)| Ok((motion::prop_text(path)?, value.clone()))).collect::<Result<_, String>>()?;
                let id = self.fresh();
                self.items.push(Item { id, kind: kind.into(), parent, props });
                Ok(NodeRef(id))
            }
            (motion::EFFECT, Target::Layer(layer)) => Ok(NodeRef(self.add_effect(layer, &text("effect")?)?.0)),
            (motion::MASK, Target::Layer(layer)) => {
                let mut mask = MaskPath::default();
                for (path, value) in props {
                    motion::write_mask(&mut mask, &motion::prop_text(path)?, value)?;
                }
                let id = self.fresh();
                self.layer_mut(layer)?.masks.push((id, mask));
                Ok(NodeRef(id))
            }
            (motion::MARKER, owner @ (Target::Comp | Target::Layer(_))) => {
                let marker = Marker { time: number("time")?, duration: number("duration")?, comment: text("comment")? };
                let id = self.fresh();
                match owner {
                    Target::Layer(layer) => self.layer_mut(layer)?.markers.push((id, marker)),
                    _ => self.markers.push((id, marker)),
                }
                Ok(NodeRef(id))
            }
            (motion::EXPRESSION, owner @ (Target::Layer(_) | Target::Effect(..))) => {
                let driven = motion::prop_from_text(&text("prop")?);
                let (layer, path) = match owner {
                    Target::Effect(layer, effect) => (layer, effect.join(&old_path(&driven))),
                    Target::Layer(layer) => (layer, old_path(&driven)),
                    _ => return Err("an expression drives a property of a layer or an effect".into()),
                };
                self.prop_at(layer, path.clone())?.expression = Some(text("text")?);
                let id = self.fresh();
                self.layer_mut(layer)?.expressions.insert(path, id);
                Ok(NodeRef(id))
            }
            (kind, _) => Err(format!("the fake document cannot make a {kind} there")),
        }
    }

    fn duplicate(&mut self, target: Target, deep: bool) -> Result<NodeRef, String> {
        let (comp, mut props) = match target {
            Target::Comp => {
                let info = &self.comp;
                let props = BTreeMap::from([
                    ("name".to_string(), core::DocValue::Text(info.name.clone())),
                    ("size".to_string(), core::DocValue::Point(info.size.map(f64::from).to_vec())),
                    ("frame_rate".to_string(), core::DocValue::Number(info.frame_rate)),
                    ("duration".to_string(), core::DocValue::Number(info.duration)),
                ]);
                (info.id.0, props)
            }
            Target::Item(id) if self.kind(&Target::Item(id)) == motion::COMP => {
                let item = self.items.iter().find(|item| item.id == id).ok_or(format!("no node {id}"))?;
                (id, item.props.clone())
            }
            _ => return Err("the fake document duplicates comps only".into()),
        };
        if let Some(core::DocValue::Text(name)) = props.get_mut("name") {
            name.push_str(" copy");
        }
        let copy = self.fresh();
        self.items.push(Item { id: copy, kind: motion::COMP.into(), parent: self.project, props });
        if deep {
            let layers: Vec<FakeLayer> = self.layers.iter().filter(|layer| layer.comp == comp).cloned().collect();
            for mut layer in layers {
                layer.info.id = LayerId(self.fresh());
                layer.comp = copy;
                self.layers.push(layer);
            }
        }
        Ok(NodeRef(copy))
    }

    fn apply(
        &mut self,
        op: &core::DocOp,
        made: &[core::DocMade],
        command: &mut impl FnMut(&str, &Value) -> Result<Value, String>,
    ) -> Result<core::DocMade, String> {
        let found = |this: &FakeDoc, node: &core::Ref| this.target(Self::node(made, node)?);
        match op {
            core::DocOp::Create { kind, parent, props, .. } => {
                let parent = found(self, parent)?;
                let resolve = |value: &core::DocValue| match value {
                    core::DocValue::Node(Some(node)) => Self::node(made, node).map(|node| core::DocValue::Node(Some(core::Ref::Node(node)))),
                    other => Ok(other.clone()),
                };
                let props = props.iter().map(|(path, value)| Ok((path.clone(), resolve(value)?))).collect::<Result<Vec<_>, String>>()?;
                return self.create(kind, parent, &props).map(core::DocMade::Node);
            }
            core::DocOp::Duplicate { node, deep } => return self.duplicate(found(self, node)?, *deep).map(core::DocMade::Node),
            core::DocOp::Move { node, parent, .. } => {
                let parent = Self::node(made, parent)?.0;
                match found(self, node)? {
                    Target::Layer(layer) => {
                        let into_a_comp = parent == self.comp.id.0 || self.kind_of(NodeRef(parent)).as_deref() == Some(motion::COMP);
                        if !into_a_comp {
                            return Err("a layer moves into a comp".into());
                        }
                        self.layer_mut(layer)?.comp = parent;
                    }
                    Target::Item(id) => {
                        let item = self.items.iter_mut().find(|item| item.id == id).ok_or(format!("no node {id}"))?;
                        item.parent = parent;
                    }
                    Target::Comp => {
                        if !matches!(self.kind_of(NodeRef(parent)).as_deref(), Some(motion::PROJECT | motion::FOLDER)) {
                            return Err("a comp moves into the project or a folder".into());
                        }
                        self.comp_parent = parent;
                    }
                    _ => return Err("the fake document moves layers and project items only".into()),
                }
            }
            core::DocOp::Set { node, prop, value } => match (found(self, node)?, motion::prop_text(prop)?.as_str(), value) {
                (Target::Layer(layer), "name", core::DocValue::Text(name)) => self.layer_mut(layer)?.info.name = name.clone(),
                (Target::Layer(layer), "parent", core::DocValue::Node(parent)) => {
                    let parent = match parent {
                        Some(parent) => match found(self, parent)? {
                            Target::Layer(parent) => Some(parent),
                            _ => return Err("a layer follows a layer".into()),
                        },
                        None => None,
                    };
                    let mut above = parent;
                    while let Some(at) = above {
                        if at == layer {
                            return Err("a layer cannot be its own parent".into());
                        }
                        above = self.layer(at)?.info.parent;
                    }
                    self.layer_mut(layer)?.info.parent = parent;
                }
                (Target::Mask(layer, id), name, value) => {
                    let mask =
                        self.layer_mut(layer)?.masks.iter_mut().find(|(at, _)| *at == id).map(|(_, mask)| mask).ok_or(format!("no mask {id}"))?;
                    motion::write_mask(mask, name, value)?;
                }
                (Target::Expression(layer, path), "text", core::DocValue::Text(text)) => self.prop_at(layer, path)?.expression = Some(text.clone()),
                (Target::Layer(layer), "source", core::DocValue::Node(source)) => {
                    let source = source.as_ref().map(|source| Self::node(made, source)).transpose()?;
                    self.layer_mut(layer)?.source = source.map(|source| source.0);
                }
                (Target::Item(id), name, value) => {
                    let item = self.items.iter_mut().find(|item| item.id == id).ok_or(format!("no node {id}"))?;
                    item.props.insert(name.to_string(), value.clone());
                }
                (target, _, value) => {
                    let value = motion::motion_value(value).ok_or("the fake document keeps motion values only")?;
                    self.written(target, prop)?.value = Some(value);
                }
            },
            core::DocOp::SetKeys { node, prop, keys, replace } => {
                let keys = keys.iter().map(motion::motion_key).collect::<Option<Vec<Key>>>().ok_or("a key the motion family cannot hold")?;
                if let Some(bad) = keys.iter().find(|key| !key.time.is_finite()) {
                    return Err(format!("a key time must be finite, not {}", bad.time));
                }
                let target = found(self, node)?;
                let found = self.written(target, prop)?;
                if *replace {
                    found.keys.clear();
                }
                found.keys.retain(|old| !keys.iter().any(|key| key.time == old.time));
                found.keys.extend(keys);
                found.keys.sort_by(|a, b| a.time.total_cmp(&b.time));
            }
            core::DocOp::RemoveKeys { node, prop, times } => {
                let seconds = |time: &core::Time| match time {
                    core::Time::Seconds(seconds) => Ok(*seconds),
                    core::Time::Count(_) => Err("the fake document counts time in seconds".to_string()),
                };
                let times = times.iter().map(seconds).collect::<Result<Vec<f64>, String>>()?;
                let target = found(self, node)?;
                let found = self.written(target, prop)?;
                if let Some(missing) = times.iter().find(|time| !found.keys.iter().any(|key| key.time == **time)) {
                    return Err(format!("no key at {missing}"));
                }
                found.keys.retain(|key| !times.contains(&key.time));
            }
            core::DocOp::Delete { node } => match found(self, node)? {
                Target::Layer(layer) => {
                    self.layers.retain(|found| found.info.id != layer);
                    for (index, found) in self.layers.iter_mut().enumerate() {
                        found.info.index = index as u32 + 1;
                        if found.info.parent == Some(layer) {
                            found.info.parent = None;
                        }
                    }
                }
                Target::Item(id) => self.items.retain(|item| item.id != id),
                Target::Expression(layer, path) => {
                    self.prop_at(layer, path.clone())?.expression = None;
                    self.layer_mut(layer)?.expressions.remove(&path);
                }
                _ => return Err("the fake document deletes layers and expressions only".into()),
            },
            core::DocOp::Command { id, params } => return command(id, params).map(core::DocMade::Command),
            other => return Err(format!("the fake document does not answer {other:?}")),
        }
        Ok(core::DocMade::Nothing)
    }
}

impl motion::Nodes for FakeDoc {
    fn comp(&self, comp: Option<CompId>) -> Option<NodeRef> {
        comp.is_none_or(|comp| comp == self.comp.id).then_some(NodeRef(self.comp.id.0))
    }

    fn layer(&self, layer: LayerId) -> Option<NodeRef> {
        self.layer(layer).ok().map(|found| NodeRef(found.info.id.0))
    }

    fn effect(&self, layer: LayerId, uid: u64) -> Option<NodeRef> {
        Self::effects(self.layer(layer).ok()?).any(|(_, prop)| prop.uid == uid).then_some(NodeRef(uid))
    }

    fn mask(&self, layer: LayerId, index: u32) -> Option<NodeRef> {
        self.layer(layer).ok()?.masks.get(index as usize).map(|(id, _)| NodeRef(*id))
    }

    fn expression(&self, layer: LayerId, path: &PropPath) -> Option<NodeRef> {
        self.layer(layer).ok()?.expressions.get(path).map(|id| NodeRef(*id))
    }
}

#[cfg(test)]
mod tests {
    use craft_plugin::doc::{CompId, DocEdit, DocOp, DocValue, Key, LayerId, LayerKind, PropPath, PropRef, Ref};

    use super::FakeDoc;

    #[test]
    fn a_failed_step_leaves_the_fake_document_unchanged() {
        let mut doc = FakeDoc::new();
        let solid = doc.add_layer("Solid", LayerKind::Null);
        let before = doc.clone();
        let opacity = PropRef { layer: Ref::Id(solid), path: PropPath::from("transform/opacity") };
        let edit = DocEdit {
            label: "Half".into(),
            ops: vec![
                DocOp::NewLayer { comp: None, kind: LayerKind::Null, name: "Control".into() },
                DocOp::SetKeys {
                    prop: opacity.clone(),
                    keys: vec![Key { time: 1.0, value: DocValue::Number(50.0), ..Key::default() }],
                    replace: true,
                },
                DocOp::Rename { layer: Ref::Id(LayerId(99)), name: "Gone".into() },
            ],
        };
        assert!(doc.edit(&edit, |_, _| Ok(serde_json::Value::Null)).is_err());
        assert_eq!(doc, before);
        let mut fixed = edit.clone();
        fixed.ops.pop();
        doc.edit(&fixed, |_, _| Ok(serde_json::Value::Null)).unwrap();
        assert!(doc.layers().len() > before.layers().len());
        assert_eq!(doc.prop(solid, &opacity.path).map(|prop| prop.keys.len()), Some(1));
        assert_eq!(doc.undo_steps(), ["Half"]);
    }

    #[test]
    fn an_edit_reaches_the_fake_document_through_the_motion_family_and_changes_it_as_before() {
        use craft_plugin::doc::{DocMade, Marker, PropSeg};

        let mut doc = FakeDoc::new();
        let solid = doc.add_layer("Solid", LayerKind::Null);
        let (uid, glow) = doc.add_effect(solid, "acme.glow").unwrap();
        let on = |path: &str| PropRef { layer: Ref::Id(solid), path: PropPath::from(path) };
        let radius = PropRef { layer: Ref::Id(solid), path: glow.join(&PropPath::from("radius")) };
        let mask = |name: &str| craft_plugin::MaskPath {
            name: name.into(),
            points: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]],
            closed: true,
            ..Default::default()
        };
        let key = |time: f64| Key { time, value: DocValue::Number(time), ..Key::default() };
        let edit = DocEdit {
            label: "Build".into(),
            ops: vec![
                DocOp::NewLayer { comp: None, kind: LayerKind::Null, name: "Control".into() },
                DocOp::ApplyEffect { layer: Ref::Made { made: 0 }, effect: "acme.blur".into() },
                DocOp::SetValue { prop: PropRef { layer: Ref::Made { made: 1 }, path: PropPath::from("amount") }, value: DocValue::Number(4.0) },
                DocOp::SetKeys { prop: radius.clone(), keys: vec![key(2.0), key(1.0)], replace: true },
                DocOp::RemoveKeys { prop: radius.clone(), times: vec![2.0] },
                DocOp::SetExpression { prop: on("transform/opacity"), text: Some("time".into()) },
                DocOp::SetExpression { prop: on("transform/scale"), text: Some("time".into()) },
                DocOp::SetExpression { prop: on("transform/scale"), text: None },
                DocOp::SetMask { layer: Ref::Id(solid), index: None, mask: mask("First") },
                DocOp::SetMask { layer: Ref::Id(solid), index: Some(0), mask: mask("Second") },
                DocOp::SetMarker { comp: None, layer: Some(Ref::Id(solid)), marker: Marker { time: 1.0, duration: 0.0, comment: "Hit".into() } },
                DocOp::Parent { layer: Ref::Id(solid), parent: Some(Ref::Made { made: 0 }) },
                DocOp::Rename { layer: Ref::Made { made: 0 }, name: "Rig".into() },
                DocOp::Command { id: "app.note".into(), params: serde_json::json!({"text": "done"}) },
            ],
        };
        let made = doc.edit(&edit, |id, _| Ok(serde_json::json!(id))).unwrap();
        assert_eq!(made.len(), edit.ops.len(), "one answer per step, whatever the step lowered to");
        let DocMade::Layer(control) = made[0] else { panic!("{made:?}") };
        let DocMade::Effect { layer, path: blur } = &made[1] else { panic!("{made:?}") };
        assert_eq!((*layer, made[13].clone()), (control, DocMade::Command(serde_json::json!("app.note"))));
        assert!(matches!(blur.0.as_slice(), [PropSeg::Id(_), PropSeg::Uid(made)] if *made != uid));
        assert_eq!(doc.prop(control, &blur.join(&PropPath::from("amount"))).and_then(|prop| prop.value.clone()), Some(DocValue::Number(4.0)));
        assert_eq!(doc.prop(solid, &radius.path).map(|prop| prop.keys.clone()), Some(vec![key(1.0)]));
        assert_eq!(doc.prop(solid, &PropPath::from("transform/opacity")).and_then(|prop| prop.expression.clone()), Some("time".into()));
        assert_eq!(doc.prop(solid, &PropPath::from("transform/scale")).and_then(|prop| prop.expression.clone()), None);
        assert_eq!(doc.masks(solid), [mask("Second")]);
        let layers = doc.layers();
        assert_eq!((layers[0].parent, layers[1].name.as_str()), (Some(control), "Rig"));
        assert_eq!(doc.undo_steps(), ["Build"]);

        let before = doc.clone();
        let later = |ops: Vec<DocOp>| DocEdit { label: "Later".into(), ops };
        let cleared = later(vec![DocOp::SetExpression { prop: on("transform/opacity"), text: None }, DocOp::Remove { layer: Ref::Id(control) }]);
        doc.edit(&cleared, |_, _| Ok(serde_json::Value::Null)).unwrap();
        assert_eq!(doc.prop(solid, &PropPath::from("transform/opacity")).and_then(|prop| prop.expression.clone()), None);
        assert_eq!(doc.layers().iter().map(|layer| (layer.id, layer.parent, layer.index)).collect::<Vec<_>>(), [(solid, None, 1)]);

        let mut doc = before.clone();
        for (refused, why) in [
            (later(vec![DocOp::SetMask { layer: Ref::Id(solid), index: Some(3), mask: mask("Third") }]), "no mask 3"),
            (later(vec![DocOp::Parent { layer: Ref::Id(control), parent: Some(Ref::Id(solid)) }]), "its own parent"),
            (later(vec![DocOp::RemoveKeys { prop: radius.clone(), times: vec![9.0] }]), "no key at 9"),
            (later(vec![DocOp::NewLayer { comp: Some(CompId(9)), kind: LayerKind::Null, name: "N".into() }]), "no comp 9"),
            (
                later(vec![DocOp::Rename { layer: Ref::Id(solid), name: "A".into() }, DocOp::Remove { layer: Ref::Id(LayerId(99)) }]),
                "step 1: no layer 99",
            ),
        ] {
            let error = doc.edit(&refused, |_, _| Ok(serde_json::Value::Null)).unwrap_err();
            assert!(error.contains(why), "{error}");
            assert_eq!(doc, before);
        }
    }
}
