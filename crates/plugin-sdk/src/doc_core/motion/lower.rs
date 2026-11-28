use super::{EXPRESSION, add_marker, add_mask, apply_effect, create, mask_props, new_layer, parent, remove, rename, set_keys, text, value};
use crate::doc::{self, CompId, LayerId, PropRef, PropSeg};
use crate::doc_core::{DocEdit, DocMade, DocOp, NodeRef, PropPath, Ref, Seg, Time};

/// What lowering asks the app about the open document: the nodes its comp, layer and effect numbers name.
pub trait Nodes {
    /// The comp with this id, or with `None` the active one.
    fn comp(&self, comp: Option<CompId>) -> Option<NodeRef>;
    fn layer(&self, layer: LayerId) -> Option<NodeRef>;
    /// The effect of `layer` with the stable number `uid`.
    fn effect(&self, layer: LayerId, uid: u64) -> Option<NodeRef>;
    fn mask(&self, layer: LayerId, index: u32) -> Option<NodeRef>;
    /// The expression on the property of `layer` at `path`, when it has one.
    fn expression(&self, layer: LayerId, path: &doc::PropPath) -> Option<NodeRef>;
}

/// What a step of a motion edit makes, as the lowered step that makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Makes {
    Nothing,
    Layer(u32),
    Effect(u32),
    Command(u32),
}

/// A motion edit as document-protocol steps. One motion step may lower to several steps or to none, so `from`
/// names the motion step each lowered step came from and `makes` what each motion step makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Lowered {
    pub edit: DocEdit,
    pub from: Vec<u32>,
    pub makes: Vec<Makes>,
}

/// A property path as the text an expression node keeps in `prop`: names joined by `/`, a list place as `#2`.
pub fn prop_text(path: &PropPath) -> Result<String, String> {
    let seg = |seg: &Seg| match seg {
        Seg::Name(name) if name.is_empty() || name.contains('/') || name.starts_with('#') => {
            Err(format!("`{name}` cannot name a property an expression drives"))
        }
        Seg::Name(name) => Ok(name.clone()),
        Seg::Index(index) => Ok(format!("#{index}")),
    };
    Ok(path.0.iter().map(seg).collect::<Result<Vec<_>, _>>()?.join("/"))
}

/// [`prop_text`] the other way.
pub fn prop_from_text(text: &str) -> PropPath {
    let seg = |part: &str| part.strip_prefix('#').and_then(|index| index.parse().ok()).map_or_else(|| Seg::Name(part.into()), Seg::Index);
    PropPath(text.split('/').filter(|part| !part.is_empty()).map(seg).collect())
}

struct Lowering<'a, N> {
    nodes: &'a N,
    lowered: Lowered,
    expressions: Vec<(PropRef, Option<Ref>)>,
    masks: Vec<(doc::Ref<LayerId>, Ref)>,
}

impl<N: Nodes> Lowering<'_, N> {
    fn push(&mut self, at: u32, op: DocOp) -> u32 {
        let step = u32::try_from(self.lowered.edit.ops.len()).unwrap_or(u32::MAX);
        self.lowered.edit.ops.push(op);
        self.lowered.from.push(at);
        step
    }

    fn comp(&self, comp: Option<CompId>) -> Result<NodeRef, String> {
        self.nodes.comp(comp).ok_or_else(|| comp.map_or_else(|| "no comp is open".to_string(), |comp| format!("no comp {}", comp.0)))
    }

    fn existing(&self, layer: LayerId) -> Result<NodeRef, String> {
        self.nodes.layer(layer).ok_or_else(|| format!("no layer {}", layer.0))
    }

    fn layer(&self, layer: &doc::Ref<LayerId>) -> Result<Ref, String> {
        match *layer {
            doc::Ref::Id(id) => self.existing(id).map(Ref::Node),
            doc::Ref::Made { made } => match usize::try_from(made).ok().and_then(|made| self.lowered.makes.get(made)) {
                Some(Makes::Layer(step) | Makes::Effect(step)) => Ok(Ref::Made { made: *step }),
                _ => Err(format!("step {made} made no layer or effect")),
            },
        }
    }

    fn target(&self, prop: &PropRef) -> Result<(Ref, PropPath), String> {
        let effect = prop.path.0.iter().enumerate().find_map(|(at, seg)| match seg {
            PropSeg::Uid(uid) => Some((at, *uid)),
            _ => None,
        });
        let (node, rest) = match (effect, prop.layer) {
            (Some((at, uid)), doc::Ref::Id(layer)) => {
                self.existing(layer)?;
                let effect = self.nodes.effect(layer, uid).ok_or_else(|| format!("layer {} has no effect {uid}", layer.0))?;
                (Ref::Node(effect), prop.path.0.get(at + 1..).unwrap_or_default())
            }
            (Some(_), doc::Ref::Made { .. }) => {
                return Err("an effect applied in this edit is reached through its own step, not by its number".into());
            }
            (None, _) => (self.layer(&prop.layer)?, prop.path.0.as_slice()),
        };
        let seg = |seg: &PropSeg| match seg {
            PropSeg::Id(name) => Ok(Seg::Name(name.clone())),
            PropSeg::Nth(place) => Ok(Seg::Index(*place)),
            PropSeg::Uid(uid) => Err(format!("effect {uid} is named inside another effect")),
        };
        Ok((node, PropPath(rest.iter().map(seg).collect::<Result<_, String>>()?)))
    }

    fn op(&mut self, at: u32, op: &doc::DocOp) -> Result<Makes, String> {
        match op {
            doc::DocOp::NewLayer { comp, kind, name } => {
                let comp = self.comp(*comp)?;
                return Ok(Makes::Layer(self.push(at, new_layer(comp.into(), kind, name))));
            }
            doc::DocOp::ApplyEffect { layer, effect } => {
                let layer = self.layer(layer)?;
                return Ok(Makes::Effect(self.push(at, apply_effect(layer, effect))));
            }
            doc::DocOp::SetValue { prop, value: new } => {
                let (node, prop) = self.target(prop)?;
                self.push(at, DocOp::Set { node, prop, value: value(new) });
            }
            doc::DocOp::SetKeys { prop, keys, replace } => {
                let (node, prop) = self.target(prop)?;
                self.push(at, set_keys(node, prop, keys, *replace));
            }
            doc::DocOp::RemoveKeys { prop, times } => {
                let (node, prop) = self.target(prop)?;
                self.push(at, DocOp::RemoveKeys { node, prop, times: times.iter().map(|time| Time::Seconds(*time)).collect() });
            }
            doc::DocOp::SetExpression { prop, text: new } => {
                let (node, path) = self.target(prop)?;
                let existing = match (self.expressions.iter().rfind(|(driven, _)| driven == prop), prop.layer) {
                    (Some((_, in_this_edit)), _) => *in_this_edit,
                    (None, doc::Ref::Id(layer)) => self.nodes.expression(layer, &prop.path).map(Ref::Node),
                    (None, doc::Ref::Made { .. }) => None,
                };
                match (existing, new) {
                    (Some(expression), Some(new)) => {
                        self.push(at, DocOp::Set { node: expression, prop: "text".into(), value: text(new) });
                    }
                    (Some(expression), None) => {
                        self.push(at, DocOp::Delete { node: expression });
                        self.expressions.push((prop.clone(), None));
                    }
                    (None, Some(new)) => {
                        let driven = text(&prop_text(&path)?);
                        let made = self.push(at, create(EXPRESSION, node, vec![("prop", driven), ("text", text(new))]));
                        self.expressions.push((prop.clone(), Some(Ref::Made { made })));
                    }
                    (None, None) => {}
                }
            }
            doc::DocOp::SetMarker { comp, layer, marker } => {
                let comp = self.comp(*comp)?;
                let owner = layer.as_ref().map(|layer| self.layer(layer)).transpose()?.unwrap_or(Ref::Node(comp));
                self.push(at, add_marker(owner, marker));
            }
            doc::DocOp::SetMask { layer, index: None, mask } => {
                let made = self.push(at, add_mask(self.layer(layer)?, mask));
                self.masks.push((*layer, Ref::Made { made }));
            }
            doc::DocOp::SetMask { layer, index: Some(index), mask } => {
                self.layer(layer)?;
                let before = |place: u32| match *layer {
                    doc::Ref::Id(layer) => self.nodes.mask(layer, place),
                    doc::Ref::Made { .. } => None,
                };
                let in_this_edit = || {
                    let had = (0..*index).take_while(|place| before(*place).is_some()).count();
                    let added = self.masks.iter().filter(|(owner, _)| owner == layer).map(|(_, mask)| *mask);
                    usize::try_from(*index).ok().and_then(|index| index.checked_sub(had)).and_then(|place| added.clone().nth(place))
                };
                let node = before(*index).map(Ref::Node).or_else(in_this_edit).ok_or_else(|| format!("no mask {index}"))?;
                for (name, value) in mask_props(mask) {
                    self.push(at, DocOp::Set { node, prop: name.into(), value });
                }
            }
            doc::DocOp::Rename { layer, name } => {
                let layer = self.layer(layer)?;
                self.push(at, rename(layer, name));
            }
            doc::DocOp::Remove { layer } => {
                let layer = self.layer(layer)?;
                self.push(at, remove(layer));
            }
            doc::DocOp::Parent { layer, parent: above } => {
                let (layer, above) = (self.layer(layer)?, above.as_ref().map(|above| self.layer(above)).transpose()?);
                self.push(at, parent(layer, above));
            }
            doc::DocOp::Command { id, params } => {
                return Ok(Makes::Command(self.push(at, DocOp::Command { id: id.clone(), params: params.clone() })));
            }
        }
        Ok(Makes::Nothing)
    }
}

/// Lowers a motion edit onto the document protocol. An effect named by its number inside a path becomes that
/// effect's own node, an expression an `expression` node made, changed or deleted, a mask replaced by its place
/// sets on that mask's node, and a step that names no comp goes to the active one. References to earlier steps
/// follow the steps they lowered to.
pub fn lower(edit: &doc::DocEdit, nodes: &impl Nodes) -> Result<Lowered, String> {
    edit.check()?;
    let lowered = Lowered { edit: DocEdit::new(&edit.label), from: Vec::new(), makes: Vec::new() };
    let mut lowering = Lowering { nodes, lowered, expressions: Vec::new(), masks: Vec::new() };
    for (at, op) in edit.ops.iter().enumerate() {
        let made = lowering.op(u32::try_from(at).unwrap_or(u32::MAX), op).map_err(|why| format!("step {at}: {why}"))?;
        lowering.lowered.makes.push(made);
    }
    Ok(lowering.lowered)
}

/// The node and path a motion property names: an effect's own node when the path goes through its number.
pub fn prop_node(prop: &PropRef, nodes: &impl Nodes) -> Result<(NodeRef, PropPath), String> {
    let lowered = Lowered { edit: DocEdit::default(), from: Vec::new(), makes: Vec::new() };
    let lowering = Lowering { nodes, lowered, expressions: Vec::new(), masks: Vec::new() };
    match lowering.target(prop)? {
        (Ref::Node(node), path) => Ok((node, path)),
        (Ref::Made { .. }, _) => Err("a property of a step of this edit is not in the document yet".into()),
    }
}

impl Lowered {
    /// What each step of the motion edit made, from what the app made in each lowered step. `layer` and `effect`
    /// name a node the app made in the family's own ids.
    pub fn raise(
        &self,
        made: &[DocMade],
        layer: impl Fn(NodeRef) -> Option<LayerId>,
        effect: impl Fn(NodeRef) -> Option<(LayerId, doc::PropPath)>,
    ) -> Result<Vec<doc::DocMade>, String> {
        let at = |step: u32| usize::try_from(step).ok().and_then(|step| made.get(step));
        let node = |step: u32| match at(step) {
            Some(DocMade::Node(node)) => Ok(*node),
            _ => Err(format!("the app made no node in step {step}")),
        };
        let raised = |makes: &Makes| match *makes {
            Makes::Nothing => Ok(doc::DocMade::Nothing),
            Makes::Layer(step) => layer(node(step)?).map(doc::DocMade::Layer).ok_or_else(|| format!("step {step} made no layer")),
            Makes::Effect(step) => {
                effect(node(step)?).map(|(layer, path)| doc::DocMade::Effect { layer, path }).ok_or_else(|| format!("step {step} made no effect"))
            }
            Makes::Command(step) => match at(step) {
                Some(DocMade::Command(reply)) => Ok(doc::DocMade::Command(reply.clone())),
                _ => Err(format!("the app ran no command in step {step}")),
            },
        };
        self.makes.iter().map(raised).collect()
    }
}
