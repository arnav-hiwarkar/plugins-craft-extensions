use std::marker::PhantomData;

use serde::{Deserialize, Serialize};

use crate::host::call;
use crate::wire::{DocHostCall, HostCall, MaskPath};
use crate::{Error, Result};

/// A composition, numbered by the app.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct CompId(pub u64);

/// A layer, numbered by the app; the number stays the same when the layer moves or is renamed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct LayerId(pub u64);

/// What an earlier step of the same [`Edit`] will make, before the app has made it.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct Made<T> {
    step: u32,
    kind: PhantomData<fn() -> T>,
}

impl<T> Clone for Made<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Made<T> {}

impl<T> Made<T> {
    fn new(step: u32) -> Made<T> {
        Made { step, kind: PhantomData }
    }

    /// The index of the step that makes it.
    pub fn step(self) -> u32 {
        self.step
    }
}

impl Made<PropRef> {
    /// A property inside the effect this step applies, such as `at("slider")` or `at("points/2")`.
    pub fn at(self, path: &str) -> PropRef {
        PropRef { layer: Ref::Made { made: self.step }, path: PropPath::from(path) }
    }
}

/// Something that exists already, or the result of an earlier step of the same edit (`{"made": step}`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum Ref<T> {
    Id(T),
    Made { made: u32 },
}

impl From<LayerId> for Ref<LayerId> {
    fn from(id: LayerId) -> Self {
        Ref::Id(id)
    }
}

impl From<Made<LayerId>> for Ref<LayerId> {
    fn from(made: Made<LayerId>) -> Self {
        Ref::Made { made: made.step }
    }
}

/// A property of a layer. When `layer` refers to an [`Edit::apply_effect`] step, `path` is inside that effect.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropRef {
    pub layer: Ref<LayerId>,
    pub path: PropPath,
}

/// Steps from a layer down to one property: ids such as `transform` and `opacity`, stable effect uids, or the nth child.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[serde(transparent)]
pub struct PropPath(pub Vec<PropSeg>);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum PropSeg {
    Id(String),
    Uid(u64),
    Nth(u32),
}

impl From<&str> for PropPath {
    fn from(path: &str) -> Self {
        PropPath(path.split('/').filter(|part| !part.is_empty()).map(|part| PropSeg::Id(part.into())).collect())
    }
}

impl PropPath {
    /// This path followed by `more`.
    pub fn join(&self, more: &PropPath) -> PropPath {
        PropPath(self.0.iter().chain(&more.0).cloned().collect())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    Null,
    Solid { colour: [f32; 4], size: [u32; 2] },
    Shape,
    Text,
    Adjustment,
    Camera,
    Light,
    Footage { item: u64 },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Interp {
    #[default]
    Linear,
    Bezier,
    Hold,
}

/// Temporal ease on one side of a key: speed in units per second and influence in percent of the span.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct Ease {
    pub speed: f64,
    pub influence: f64,
}

/// One keyframe. `interp`, `ease` (one pair per dimension) and `spatial` (in and out tangents) are `[in, out]`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Key {
    pub time: f64,
    pub value: DocValue,
    #[serde(default)]
    pub interp: [Interp; 2],
    #[serde(default)]
    pub ease: Vec<[Ease; 2]>,
    #[serde(default)]
    pub spatial: Option<[[f64; 3]; 2]>,
    #[serde(default)]
    pub continuous: bool,
    #[serde(default)]
    pub auto_bezier: bool,
    #[serde(default)]
    pub roving: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocValue {
    Number(f64),
    List(Vec<f64>),
    Bool(bool),
    Text(String),
    Path(BezierPath),
    Choice(String),
    Layer(Option<u64>),
}

impl Default for DocValue {
    fn default() -> Self {
        DocValue::Number(0.0)
    }
}

impl From<f64> for DocValue {
    fn from(value: f64) -> Self {
        DocValue::Number(value)
    }
}

impl From<bool> for DocValue {
    fn from(value: bool) -> Self {
        DocValue::Bool(value)
    }
}

impl From<&str> for DocValue {
    fn from(value: &str) -> Self {
        DocValue::Text(value.into())
    }
}

impl From<String> for DocValue {
    fn from(value: String) -> Self {
        DocValue::Text(value)
    }
}

impl From<Vec<f64>> for DocValue {
    fn from(value: Vec<f64>) -> Self {
        DocValue::List(value)
    }
}

impl<const N: usize> From<[f64; N]> for DocValue {
    fn from(value: [f64; N]) -> Self {
        DocValue::List(value.to_vec())
    }
}

impl From<BezierPath> for DocValue {
    fn from(value: BezierPath) -> Self {
        DocValue::Path(value)
    }
}

/// A Bézier path: `ins` and `outs` are tangents relative to their vertex, one per vertex.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct BezierPath {
    pub vertices: Vec<[f64; 2]>,
    pub ins: Vec<[f64; 2]>,
    pub outs: Vec<[f64; 2]>,
    pub closed: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Marker {
    pub time: f64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub comment: String,
}

/// One question about the open project; `None` for a comp means the active one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocRead {
    Project,
    Comp { comp: Option<CompId> },
    Layers { comp: Option<CompId> },
    Props { layer: LayerId, under: Option<PropPath>, depth: u32, time: Option<f64> },
    Keys { props: Vec<PropRef> },
    Selection,
    Markers { comp: Option<CompId>, layer: Option<LayerId> },
    Effect { instance: u64 },
}

/// The app's answer to one [`DocRead`], in the same order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocInfo {
    Project { path: Option<String>, comps: Vec<CompInfo> },
    Comp(CompInfo),
    Layers(Vec<LayerInfo>),
    Props(Vec<PropInfo>),
    Keys(Vec<PropKeys>),
    Selection(Selected),
    Markers(Vec<Marker>),
    Effect(Option<PropRef>),
}

impl DocRead {
    /// Whether `info` is the kind of answer this read asks for.
    pub fn answered_by(&self, info: &DocInfo) -> bool {
        matches!(
            (self, info),
            (DocRead::Project, DocInfo::Project { .. })
                | (DocRead::Comp { .. }, DocInfo::Comp(_))
                | (DocRead::Layers { .. }, DocInfo::Layers(_))
                | (DocRead::Props { .. }, DocInfo::Props(_))
                | (DocRead::Keys { .. }, DocInfo::Keys(_))
                | (DocRead::Selection, DocInfo::Selection(_))
                | (DocRead::Markers { .. }, DocInfo::Markers(_))
                | (DocRead::Effect { .. }, DocInfo::Effect(_))
        )
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CompInfo {
    pub id: CompId,
    pub name: String,
    pub size: [u32; 2],
    pub pixel_aspect: f64,
    pub frame_rate: f64,
    pub duration: f64,
    pub work_area: [f64; 2],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LayerInfo {
    pub id: LayerId,
    pub name: String,
    pub index: u32,
    pub kind: String,
    pub span: [f64; 2],
    pub parent: Option<LayerId>,
    pub selected: bool,
    pub three_d: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropInfo {
    pub path: PropPath,
    pub uid: u64,
    pub name: String,
    pub value: Option<DocValue>,
    pub animated: bool,
    pub expression: Option<String>,
    pub group: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropKeys {
    pub prop: PropRef,
    pub keys: Vec<Key>,
    pub selected: Vec<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KeyRef {
    pub prop: PropRef,
    pub index: u32,
}

/// What the user has selected, and the current time of the active comp.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Selected {
    pub comp: Option<CompId>,
    pub layers: Vec<LayerId>,
    pub props: Vec<PropRef>,
    pub keys: Vec<KeyRef>,
    pub time: f64,
}

/// One step of an [`Edit`]. `Command` runs an app command by its id and is checked against that command's own access.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocOp {
    NewLayer { comp: Option<CompId>, kind: LayerKind, name: String },
    ApplyEffect { layer: Ref<LayerId>, effect: String },
    SetValue { prop: PropRef, value: DocValue },
    SetKeys { prop: PropRef, keys: Vec<Key>, replace: bool },
    RemoveKeys { prop: PropRef, times: Vec<f64> },
    SetExpression { prop: PropRef, text: Option<String> },
    SetMarker { comp: Option<CompId>, layer: Option<Ref<LayerId>>, marker: Marker },
    SetMask { layer: Ref<LayerId>, index: Option<u32>, mask: MaskPath },
    Rename { layer: Ref<LayerId>, name: String },
    Remove { layer: Ref<LayerId> },
    Parent { layer: Ref<LayerId>, parent: Option<Ref<LayerId>> },
    Command { id: String, params: serde_json::Value },
}

/// What one step made, in step order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocMade {
    Nothing,
    Layer(LayerId),
    Effect { layer: LayerId, path: PropPath },
    Command(serde_json::Value),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Makes {
    Nothing,
    Layer,
    Effect,
    Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wants {
    Layer,
    Owner,
}

impl DocOp {
    fn makes(&self) -> Makes {
        match self {
            DocOp::NewLayer { .. } => Makes::Layer,
            DocOp::ApplyEffect { .. } => Makes::Effect,
            DocOp::Command { .. } => Makes::Command,
            _ => Makes::Nothing,
        }
    }

    /// Whether `made` is the kind of result this step makes.
    pub fn made_by(&self, made: &DocMade) -> bool {
        matches!(
            (self.makes(), made),
            (Makes::Nothing, DocMade::Nothing)
                | (Makes::Layer, DocMade::Layer(_))
                | (Makes::Effect, DocMade::Effect { .. })
                | (Makes::Command, DocMade::Command(_))
        )
    }

    fn refs(&self) -> Vec<(Wants, &Ref<LayerId>)> {
        match self {
            DocOp::SetValue { prop, .. } | DocOp::SetKeys { prop, .. } | DocOp::RemoveKeys { prop, .. } | DocOp::SetExpression { prop, .. } => {
                vec![(Wants::Owner, &prop.layer)]
            }
            DocOp::ApplyEffect { layer, .. } | DocOp::SetMask { layer, .. } | DocOp::Rename { layer, .. } | DocOp::Remove { layer } => {
                vec![(Wants::Layer, layer)]
            }
            DocOp::SetMarker { layer, .. } => layer.iter().map(|layer| (Wants::Layer, layer)).collect(),
            DocOp::Parent { layer, parent } => [Some(layer), parent.as_ref()].into_iter().flatten().map(|layer| (Wants::Layer, layer)).collect(),
            DocOp::NewLayer { .. } | DocOp::Command { .. } => Vec::new(),
        }
    }
}

/// A whole edit: the app applies every step as one undo step named `label`, or none of them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DocEdit {
    pub label: String,
    pub ops: Vec<DocOp>,
}

impl DocEdit {
    /// Refuses an edit with no undo name, or a step that refers to a later step or to a step that makes something else.
    pub fn check(&self) -> std::result::Result<(), String> {
        if self.label.trim().is_empty() {
            return Err("an edit needs a label; it names the undo step".into());
        }
        for (at, op) in self.ops.iter().enumerate() {
            for (wants, reference) in op.refs() {
                let Ref::Made { made } = *reference else { continue };
                let target = usize::try_from(made).ok().filter(|&made| made < at).and_then(|made| self.ops.get(made));
                let Some(target) = target else {
                    return Err(format!("step {at} refers to step {made}, which does not come before it"));
                };
                let fits = match wants {
                    Wants::Layer => target.makes() == Makes::Layer,
                    Wants::Owner => matches!(target.makes(), Makes::Layer | Makes::Effect),
                };
                if !fits {
                    let wanted = if wants == Wants::Layer { "a layer" } else { "a layer or an effect" };
                    let makes = match target.makes() {
                        Makes::Nothing => "nothing",
                        Makes::Layer => "a layer",
                        Makes::Effect => "an effect",
                        Makes::Command => "a command reply",
                    };
                    return Err(format!("step {at} needs {wanted} from step {made}, which makes {makes}"));
                }
            }
        }
        Ok(())
    }
}

/// Asks the app several questions about the open project at once; the answers come in the same order.
pub fn read(reads: Vec<DocRead>) -> Result<Vec<DocInfo>> {
    call(&HostCall::Doc(DocHostCall::Read { reads }), &[]).map(|(answers, _)| answers)
}

fn one(read: DocRead) -> Result<DocInfo> {
    self::read(vec![read])?.into_iter().next().ok_or_else(|| Error("the app gave no answer".into()))
}

fn unexpected<T>(info: DocInfo) -> Result<T> {
    Err(Error(format!("the app answered with {info:?}")))
}

pub fn layers(comp: Option<CompId>) -> Result<Vec<LayerInfo>> {
    match one(DocRead::Layers { comp })? {
        DocInfo::Layers(layers) => Ok(layers),
        other => unexpected(other),
    }
}

pub fn selection() -> Result<Selected> {
    match one(DocRead::Selection)? {
        DocInfo::Selection(selected) => Ok(selected),
        other => unexpected(other),
    }
}

pub fn keys(props: &[PropRef]) -> Result<Vec<PropKeys>> {
    match one(DocRead::Keys { props: props.to_vec() })? {
        DocInfo::Keys(keys) => Ok(keys),
        other => unexpected(other),
    }
}

/// The effect instance `instance` (from the render or button call) as a property, wherever it now is.
pub fn own_effect(instance: u64) -> Result<Option<PropRef>> {
    match one(DocRead::Effect { instance })? {
        DocInfo::Effect(found) => Ok(found),
        other => unexpected(other),
    }
}

/// The steps of one edit, built inside [`edit`].
#[derive(Debug, Default)]
pub struct Edit {
    ops: Vec<DocOp>,
}

impl Edit {
    fn push<T>(&mut self, op: DocOp) -> Made<T> {
        let step = u32::try_from(self.ops.len()).unwrap_or(u32::MAX);
        self.ops.push(op);
        Made::new(step)
    }

    pub fn new_layer(&mut self, comp: Option<CompId>, kind: LayerKind, name: &str) -> Made<LayerId> {
        self.push(DocOp::NewLayer { comp, kind, name: name.into() })
    }

    pub fn apply_effect(&mut self, layer: impl Into<Ref<LayerId>>, effect: &str) -> Made<PropRef> {
        self.push(DocOp::ApplyEffect { layer: layer.into(), effect: effect.into() })
    }

    pub fn set(&mut self, prop: impl Into<PropRef>, value: impl Into<DocValue>) {
        self.push::<()>(DocOp::SetValue { prop: prop.into(), value: value.into() });
    }

    /// Replaces every key of the property.
    pub fn set_keys(&mut self, prop: impl Into<PropRef>, keys: Vec<Key>) {
        self.push::<()>(DocOp::SetKeys { prop: prop.into(), keys, replace: true });
    }

    /// Adds keys, replacing any at the same times.
    pub fn add_keys(&mut self, prop: impl Into<PropRef>, keys: Vec<Key>) {
        self.push::<()>(DocOp::SetKeys { prop: prop.into(), keys, replace: false });
    }

    pub fn remove_keys(&mut self, prop: impl Into<PropRef>, times: Vec<f64>) {
        self.push::<()>(DocOp::RemoveKeys { prop: prop.into(), times });
    }

    /// Sets or, with `None`, removes the property's expression.
    pub fn set_expression(&mut self, prop: impl Into<PropRef>, text: Option<&str>) {
        self.push::<()>(DocOp::SetExpression { prop: prop.into(), text: text.map(str::to_string) });
    }

    /// Adds a marker to a layer, or to the comp when `layer` is `None`.
    pub fn set_marker(&mut self, comp: Option<CompId>, layer: Option<Ref<LayerId>>, marker: Marker) {
        self.push::<()>(DocOp::SetMarker { comp, layer, marker });
    }

    /// Replaces mask `index`, or adds a mask when `index` is `None`.
    pub fn set_mask(&mut self, layer: impl Into<Ref<LayerId>>, index: Option<u32>, mask: MaskPath) {
        self.push::<()>(DocOp::SetMask { layer: layer.into(), index, mask });
    }

    pub fn rename(&mut self, layer: impl Into<Ref<LayerId>>, name: &str) {
        self.push::<()>(DocOp::Rename { layer: layer.into(), name: name.into() });
    }

    pub fn remove(&mut self, layer: impl Into<Ref<LayerId>>) {
        self.push::<()>(DocOp::Remove { layer: layer.into() });
    }

    pub fn parent(&mut self, layer: impl Into<Ref<LayerId>>, parent: Option<Ref<LayerId>>) {
        self.push::<()>(DocOp::Parent { layer: layer.into(), parent });
    }

    /// Runs an app command as a step; its reply comes back through [`Done::command`].
    pub fn command(&mut self, id: &str, params: impl Serialize) -> Result<Made<serde_json::Value>> {
        let params = serde_json::to_value(params)?;
        Ok(self.push(DocOp::Command { id: id.into(), params }))
    }
}

/// What every step of a finished edit made.
#[derive(Clone, Debug, PartialEq)]
pub struct Done(pub Vec<DocMade>);

impl Done {
    pub fn layer(&self, made: Made<LayerId>) -> Option<LayerId> {
        match self.0.get(usize::try_from(made.step).ok()?)? {
            DocMade::Layer(id) => Some(*id),
            _ => None,
        }
    }

    pub fn effect(&self, made: Made<PropRef>) -> Option<PropRef> {
        match self.0.get(usize::try_from(made.step).ok()?)? {
            DocMade::Effect { layer, path } => Some(PropRef { layer: Ref::Id(*layer), path: path.clone() }),
            _ => None,
        }
    }

    pub fn command(&self, made: Made<serde_json::Value>) -> Option<&serde_json::Value> {
        match self.0.get(usize::try_from(made.step).ok()?)? {
            DocMade::Command(reply) => Some(reply),
            _ => None,
        }
    }
}

/// Builds an edit with `build` and sends it whole: the app applies it as one undo step named `label`, or not at all.
/// Nothing is sent when `build` fails.
pub fn edit<T>(label: &str, build: impl FnOnce(&mut Edit) -> Result<T>) -> Result<(T, Done)> {
    let mut steps = Edit::default();
    let built = build(&mut steps)?;
    let edit = DocEdit { label: label.into(), ops: steps.ops };
    edit.check().map_err(Error)?;
    let (made, _) = call(&HostCall::Doc(DocHostCall::Edit { edit }), &[])?;
    Ok((built, Done(made)))
}

#[cfg(test)]
mod tests {
    use super::{DocEdit, DocOp, Edit, LayerId, LayerKind, Ref};

    fn steps(build: impl FnOnce(&mut Edit)) -> DocEdit {
        let mut edit = Edit::default();
        build(&mut edit);
        DocEdit { label: "Test".into(), ops: edit.ops }
    }

    #[test]
    fn a_made_reference_serialises_as_its_step_and_an_id_as_a_number() {
        let edit = steps(|e| {
            let null = e.new_layer(None, LayerKind::Null, "N");
            e.apply_effect(null, "slider");
            e.rename(LayerId(7), "Old");
        });
        let wire = serde_json::to_value(&edit.ops).unwrap();
        assert_eq!(wire[1]["apply_effect"]["layer"], serde_json::json!({"made": 0}));
        assert_eq!(wire[2]["rename"]["layer"], serde_json::json!(7));
        let back: Vec<DocOp> = serde_json::from_value(wire).unwrap();
        assert_eq!(back, edit.ops);
    }

    #[test]
    fn a_property_inside_a_made_effect_passes_and_a_layer_step_given_an_effect_fails() {
        let inside = steps(|e| {
            let null = e.new_layer(None, LayerKind::Null, "N");
            let slider = e.apply_effect(null, "slider").at("slider");
            e.set(slider, 1.0);
        });
        assert_eq!(inside.check(), Ok(()));
        let mut wrong = inside.clone();
        wrong.ops.push(DocOp::Remove { layer: Ref::Made { made: 1 } });
        assert!(wrong.check().is_err());
    }
}
