use std::collections::BTreeMap;

use craft_plugin::MaskPath;
use craft_plugin::doc::{
    CompId, CompInfo, DocEdit, DocInfo, DocMade, DocRead, Key, LayerId, LayerInfo, LayerKind, Marker, PropInfo, PropKeys, PropPath, PropRef, PropSeg,
    Ref, Selected,
};
use craft_plugin::doc_core::{self as core, NodeRef, motion};
use serde_json::Value;

/// One property of a [`FakeDoc`] layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FakeProp {
    pub value: Option<craft_plugin::doc::DocValue>,
    pub keys: Vec<Key>,
    pub expression: Option<String>,
    pub group: Option<String>,
    pub uid: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct FakeLayer {
    info: LayerInfo,
    props: BTreeMap<PropPath, FakeProp>,
    masks: Vec<MaskPath>,
    markers: Vec<Marker>,
}

/// An in-memory document with one comp, so a plugin's commands and tasks can read and edit it in tests without the app.
/// An edit applies whole, as one undo step, or leaves the document as it was.
#[derive(Clone, Debug, PartialEq)]
pub struct FakeDoc {
    pub comp: CompInfo,
    pub selection: Selected,
    layers: Vec<FakeLayer>,
    markers: Vec<Marker>,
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

const TAG: u64 = 0xff << 56;
const COMP: u64 = 1 << 56;
const LAYER: u64 = 2 << 56;
const EFFECT: u64 = 3 << 56;
const MASK: u64 = 4 << 56;
const EXPRESSION: u64 = 5 << 56;
const MARKER: u64 = 6 << 56;
const IN_EDIT: u64 = 7 << 56;
const PLACE_BITS: u32 = 20;
const PLACE: u64 = (1 << PLACE_BITS) - 1;

#[derive(Clone, Debug)]
enum Target {
    Comp,
    Layer(LayerId),
    Effect(LayerId, PropPath),
    Mask(LayerId, usize),
    Expression(LayerId, PropPath),
}

struct Editing<'a> {
    before: &'a FakeDoc,
    made: Vec<Target>,
}

fn old_path(path: &core::PropPath) -> PropPath {
    let seg = |seg: &core::Seg| match seg {
        core::Seg::Name(name) => PropSeg::Id(name.clone()),
        core::Seg::Index(place) => PropSeg::Nth(*place),
    };
    PropPath(path.0.iter().map(seg).collect())
}

impl FakeDoc {
    pub fn new() -> FakeDoc {
        let comp = CompInfo {
            id: CompId(1),
            name: "Comp 1".into(),
            size: [1920, 1080],
            pixel_aspect: 1.0,
            frame_rate: 30.0,
            duration: 10.0,
            work_area: [0.0, 10.0],
        };
        FakeDoc {
            comp,
            selection: Selected { comp: Some(CompId(1)), ..Selected::default() },
            layers: Vec::new(),
            markers: Vec::new(),
            undo: Vec::new(),
            next: 1,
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
        self.layers.push(FakeLayer { info, props: BTreeMap::new(), masks: Vec::new(), markers: Vec::new() });
        id
    }

    /// Adds effect `effect` to `layer` and returns its instance number and its path.
    pub fn add_effect(&mut self, layer: LayerId, effect: &str) -> Result<(u64, PropPath), String> {
        let uid = self.fresh();
        let path = PropPath(vec![PropSeg::Id(EFFECTS.into()), PropSeg::Uid(uid)]);
        let found = self.layer_mut(layer)?;
        found.props.insert(path.clone(), FakeProp { group: Some(effect.into()), uid, ..FakeProp::default() });
        Ok((uid, path))
    }

    pub fn layers(&self) -> Vec<LayerInfo> {
        self.layers.iter().map(|layer| layer.info.clone()).collect()
    }

    pub fn prop(&self, layer: LayerId, path: &PropPath) -> Option<&FakeProp> {
        self.layers.iter().find(|found| found.info.id == layer)?.props.get(path)
    }

    pub fn set_prop(&mut self, layer: LayerId, path: PropPath, prop: FakeProp) -> Result<(), String> {
        self.layer_mut(layer)?.props.insert(path, prop);
        Ok(())
    }

    pub fn masks(&self, layer: LayerId) -> Vec<MaskPath> {
        self.layers.iter().find(|found| found.info.id == layer).map(|found| found.masks.clone()).unwrap_or_default()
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

    fn comp(&self, comp: Option<CompId>) -> Result<(), String> {
        match comp {
            Some(asked) if asked != self.comp.id => Err(format!("no comp {}", asked.0)),
            _ => Ok(()),
        }
    }

    fn resolve(&self, prop: &PropRef, made: &[DocMade]) -> Result<(LayerId, PropPath), String> {
        let (layer, under) = match prop.layer {
            Ref::Id(id) => (id, PropPath::default()),
            Ref::Made { made: step } => match made.get(step as usize) {
                Some(DocMade::Layer(id)) => (*id, PropPath::default()),
                Some(DocMade::Effect { layer, path }) => (*layer, path.clone()),
                _ => return Err(format!("step {step} made no layer or effect")),
            },
        };
        self.layer(layer)?;
        Ok((layer, under.join(&prop.path)))
    }

    pub fn read(&self, reads: &[DocRead]) -> Result<Vec<DocInfo>, String> {
        reads.iter().map(|read| self.answer(read)).collect()
    }

    fn answer(&self, read: &DocRead) -> Result<DocInfo, String> {
        Ok(match read {
            DocRead::Project => DocInfo::Project { path: None, comps: vec![self.comp.clone()] },
            DocRead::Comp { comp } => {
                self.comp(*comp)?;
                DocInfo::Comp(self.comp.clone())
            }
            DocRead::Layers { comp } => {
                self.comp(*comp)?;
                let selected = |id| self.selection.layers.contains(&id);
                DocInfo::Layers(self.layers.iter().map(|layer| LayerInfo { selected: selected(layer.info.id), ..layer.info.clone() }).collect())
            }
            DocRead::Props { layer, under, depth, .. } => {
                let under = under.clone().unwrap_or_default();
                let within = |path: &PropPath| path.0.starts_with(&under.0) && (*depth == 0 || path.0.len() <= under.0.len() + *depth as usize);
                let props = self.layer(*layer)?.props.iter().filter(|(path, _)| within(path));
                DocInfo::Props(
                    props
                        .map(|(path, prop)| PropInfo {
                            path: path.clone(),
                            uid: prop.uid,
                            name: prop.group.clone().unwrap_or_else(|| path.0.last().map(|seg| format!("{seg:?}")).unwrap_or_default()),
                            value: prop.value.clone(),
                            animated: !prop.keys.is_empty(),
                            expression: prop.expression.clone(),
                            group: prop.group.is_some(),
                        })
                        .collect(),
                )
            }
            DocRead::Keys { props } => DocInfo::Keys(
                props
                    .iter()
                    .map(|asked| {
                        let (layer, path) = self.resolve(asked, &[])?;
                        let keys = self.layer(layer)?.props.get(&path).map(|prop| prop.keys.clone()).unwrap_or_default();
                        let selected = self.selection.keys.iter().filter(|key| key.prop == *asked).map(|key| key.index).collect();
                        Ok(PropKeys { prop: asked.clone(), keys, selected })
                    })
                    .collect::<Result<_, String>>()?,
            ),
            DocRead::Selection => DocInfo::Selection(self.selection.clone()),
            DocRead::Markers { comp, layer } => {
                self.comp(*comp)?;
                DocInfo::Markers(match layer {
                    Some(layer) => self.layer(*layer)?.markers.clone(),
                    None => self.markers.clone(),
                })
            }
            DocRead::Effect { instance } => DocInfo::Effect(self.layers.iter().find_map(|layer| {
                let path = layer.props.iter().find(|(_, prop)| prop.group.is_some() && prop.uid == *instance)?.0;
                Some(PropRef { layer: Ref::Id(layer.info.id), path: path.clone() })
            })),
        })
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

    fn target(&self, edit: &Editing, node: NodeRef) -> Result<Target, String> {
        let number = node.0 & !TAG;
        let unknown = || format!("node {} is not in the document", node.0);
        Ok(match node.0 & TAG {
            COMP if number == self.comp.id.0 => Target::Comp,
            LAYER => Target::Layer(self.layer(LayerId(number))?.info.id),
            EFFECT => {
                let on = |layer: &FakeLayer| {
                    let path = layer.props.iter().find(|(_, prop)| prop.group.is_some() && prop.uid == number)?.0;
                    Some(Target::Effect(layer.info.id, path.clone()))
                };
                self.layers.iter().find_map(on).ok_or_else(unknown)?
            }
            MASK => Target::Mask(LayerId(number >> PLACE_BITS), (number & PLACE) as usize),
            EXPRESSION => {
                let layer = LayerId(number >> PLACE_BITS);
                let path = edit.before.layer(layer)?.props.keys().nth((number & PLACE) as usize).ok_or_else(unknown)?;
                Target::Expression(layer, path.clone())
            }
            IN_EDIT => edit.made.get(number as usize).cloned().ok_or_else(unknown)?,
            _ => return Err(unknown()),
        })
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

    /// Applies `edit` as one undo step, or changes nothing when a step fails; `command` answers `DocOp::Command` steps.
    /// The edit is lowered onto the document protocol through the motion family and applied in that form.
    pub fn edit(&mut self, edit: &DocEdit, mut command: impl FnMut(&str, &Value) -> Result<Value, String>) -> Result<Vec<DocMade>, String> {
        let lowered = motion::lower(edit, &*self)?;
        let mut next = self.clone();
        let mut editing = Editing { before: self, made: Vec::new() };
        let mut made = Vec::with_capacity(lowered.edit.ops.len());
        for (op, from) in lowered.edit.ops.iter().zip(&lowered.from) {
            let result = next.apply(&mut editing, op, &made, &mut command).map_err(|why| format!("step {from}: {why}"))?;
            made.push(result);
        }
        next.undo.push(edit.label.clone());
        let layer = |node: NodeRef| (node.0 & TAG == LAYER).then_some(LayerId(node.0 & !TAG));
        let effect = |node: NodeRef| match next.target(&editing, node) {
            Ok(Target::Effect(layer, path)) => Some((layer, path)),
            _ => None,
        };
        let raised = lowered.raise(&made, layer, effect)?;
        *self = next;
        Ok(raised)
    }

    fn create(&mut self, edit: &mut Editing, kind: &str, parent: Target, props: &[(core::PropPath, core::DocValue)]) -> Result<NodeRef, String> {
        let prop = |name: &str| props.iter().find(|(path, _)| *path == core::PropPath::from(name)).map(|(_, value)| value);
        let text = |name: &str| match prop(name) {
            Some(core::DocValue::Text(text) | core::DocValue::Enum(text)) => Ok(text.clone()),
            _ => Err(format!("a new {kind} needs `{name}`")),
        };
        let number = |name: &str| match prop(name) {
            Some(core::DocValue::Number(number)) => Ok(*number),
            _ => Err(format!("a new {kind} needs `{name}`")),
        };
        let mut in_edit = |target: Target| {
            edit.made.push(target);
            NodeRef(IN_EDIT | (edit.made.len() as u64 - 1))
        };
        match (kind, parent) {
            (motion::LAYER, Target::Comp) => Ok(NodeRef(LAYER | self.push_layer(&text("name")?, &text("kind")?).0)),
            (motion::EFFECT, Target::Layer(layer)) => Ok(NodeRef(EFFECT | self.add_effect(layer, &text("effect")?)?.0)),
            (motion::MASK, Target::Layer(layer)) => {
                let mut mask = MaskPath::default();
                for (path, value) in props {
                    motion::write_mask(&mut mask, &motion::prop_text(path)?, value)?;
                }
                let masks = &mut self.layer_mut(layer)?.masks;
                masks.push(mask);
                Ok(in_edit(Target::Mask(layer, masks.len() - 1)))
            }
            (motion::MARKER, owner @ (Target::Comp | Target::Layer(_))) => {
                let marker = Marker { time: number("time")?, duration: number("duration")?, comment: text("comment")? };
                match owner {
                    Target::Layer(layer) => self.layer_mut(layer)?.markers.push(marker),
                    _ => self.markers.push(marker),
                }
                Ok(NodeRef(MARKER))
            }
            (motion::EXPRESSION, owner @ (Target::Layer(_) | Target::Effect(..))) => {
                let driven = motion::prop_from_text(&text("prop")?);
                let (layer, path) = match owner {
                    Target::Effect(layer, effect) => (layer, effect.join(&old_path(&driven))),
                    Target::Layer(layer) => (layer, old_path(&driven)),
                    _ => return Err("an expression drives a property of a layer or an effect".into()),
                };
                self.prop_at(layer, path.clone())?.expression = Some(text("text")?);
                Ok(in_edit(Target::Expression(layer, path)))
            }
            (kind, _) => Err(format!("the fake document cannot make a {kind} there")),
        }
    }

    fn apply(
        &mut self,
        edit: &mut Editing,
        op: &core::DocOp,
        made: &[core::DocMade],
        command: &mut impl FnMut(&str, &Value) -> Result<Value, String>,
    ) -> Result<core::DocMade, String> {
        let found = |this: &FakeDoc, edit: &Editing, node: &core::Ref| this.target(edit, Self::node(made, node)?);
        match op {
            core::DocOp::Create { kind, parent, props, .. } => {
                let parent = found(self, edit, parent)?;
                return self.create(edit, kind, parent, props).map(core::DocMade::Node);
            }
            core::DocOp::Set { node, prop, value } => match (found(self, edit, node)?, motion::prop_text(prop)?.as_str(), value) {
                (Target::Layer(layer), "name", core::DocValue::Text(name)) => self.layer_mut(layer)?.info.name = name.clone(),
                (Target::Layer(layer), "parent", core::DocValue::Node(parent)) => {
                    let parent = match parent {
                        Some(parent) => match found(self, edit, parent)? {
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
                (Target::Mask(layer, place), name, value) => {
                    let mask = self.layer_mut(layer)?.masks.get_mut(place).ok_or(format!("no mask {place}"))?;
                    motion::write_mask(mask, name, value)?;
                }
                (Target::Expression(layer, path), "text", core::DocValue::Text(text)) => self.prop_at(layer, path)?.expression = Some(text.clone()),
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
                let target = found(self, edit, node)?;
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
                let target = found(self, edit, node)?;
                let found = self.written(target, prop)?;
                if let Some(missing) = times.iter().find(|time| !found.keys.iter().any(|key| key.time == **time)) {
                    return Err(format!("no key at {missing}"));
                }
                found.keys.retain(|key| !times.contains(&key.time));
            }
            core::DocOp::Delete { node } => match found(self, edit, node)? {
                Target::Layer(layer) => {
                    self.layers.retain(|found| found.info.id != layer);
                    for (index, found) in self.layers.iter_mut().enumerate() {
                        found.info.index = index as u32 + 1;
                        if found.info.parent == Some(layer) {
                            found.info.parent = None;
                        }
                    }
                }
                Target::Expression(layer, path) => self.prop_at(layer, path)?.expression = None,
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
        self.comp(comp).ok().map(|()| NodeRef(COMP | self.comp.id.0))
    }

    fn layer(&self, layer: LayerId) -> Option<NodeRef> {
        self.layer(layer).ok().map(|found| NodeRef(LAYER | found.info.id.0))
    }

    fn effect(&self, layer: LayerId, uid: u64) -> Option<NodeRef> {
        let applied = self.layer(layer).ok()?.props.values().any(|prop| prop.group.is_some() && prop.uid == uid);
        applied.then_some(NodeRef(EFFECT | uid))
    }

    fn mask(&self, layer: LayerId, index: u32) -> Option<NodeRef> {
        let masks = self.layer(layer).ok()?.masks.len();
        ((index as usize) < masks).then_some(NodeRef(MASK | layer.0 << PLACE_BITS | u64::from(index)))
    }

    fn expression(&self, layer: LayerId, path: &PropPath) -> Option<NodeRef> {
        let place = self.layer(layer).ok()?.props.iter().position(|(at, prop)| at == path && prop.expression.is_some())?;
        Some(NodeRef(EXPRESSION | layer.0 << PLACE_BITS | place as u64))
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
