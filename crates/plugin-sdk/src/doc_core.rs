//! The document protocol every Craft app answers: a tree of nodes whose kinds and properties the app's
//! [`Schema`] describes. Typed wrappers for families of apps sit on top of it, such as [`motion`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::doc::BezierPath;

pub mod motion;

/// A node of the open document, or a definition the document holds outside its tree (a symbol, a style). The app
/// gives the number its meaning; it also makes one for a child the app itself has no id for.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct NodeRef(pub u64);

/// What an app's documents are made of.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Schema {
    pub app: String,
    pub version: u32,
    pub kinds: Vec<KindSpec>,
    /// How the app counts time. Without it the document has no keys and no reads at a time.
    #[serde(default)]
    pub time: Option<TimeBase>,
    /// The families whose wrappers work on this schema, such as `motion`.
    #[serde(default)]
    pub families: Vec<String>,
    /// Data key prefixes the app keeps for itself; a plugin whose keys would start with one is refused.
    #[serde(default)]
    pub reserved_data: Vec<String>,
}

impl Schema {
    pub fn kind(&self, name: &str) -> Option<&KindSpec> {
        self.kinds.iter().find(|kind| kind.name == name)
    }

    /// Adds the properties an app gives `kind` beyond its family's, such as the params of its effects. A property
    /// the kind already has keeps its first description.
    pub fn add_props(&mut self, kind: &str, props: impl IntoIterator<Item = PropSpec>) -> Result<(), String> {
        let app = &self.app;
        let kind = self.kinds.iter_mut().find(|found| found.name == kind).ok_or_else(|| format!("{app} has no kind `{kind}`"))?;
        for prop in props {
            if kind.prop(&prop.name).is_none() {
                kind.props.push(prop);
            }
        }
        Ok(())
    }

    /// Checks that every kind and property `family` needs is in this schema with the same type, and writable and
    /// animatable where the family needs it.
    pub fn covers(&self, family: &[KindSpec]) -> Result<(), String> {
        for needed in family {
            let kind = self.kind(&needed.name).ok_or_else(|| format!("{} has no kind `{}`", self.app, needed.name))?;
            for prop in &needed.props {
                let found = kind.prop(&prop.name).ok_or_else(|| format!("{}: `{}` has no property `{}`", self.app, kind.name, prop.name))?;
                if found.ty != prop.ty || (prop.writable && !found.writable) || (prop.animatable && !found.animatable) {
                    return Err(format!("{}: `{}.{}` is {found:?}, and the family needs {prop:?}", self.app, kind.name, prop.name));
                }
            }
            if let Some(op) = needed.ops.difference(&kind.ops).next() {
                return Err(format!("{}: `{}` does not allow {op:?}", self.app, kind.name));
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KindSpec {
    pub name: String,
    #[serde(default)]
    pub props: Vec<PropSpec>,
    #[serde(default)]
    pub children: Children,
    #[serde(default)]
    pub ops: BTreeSet<OpKind>,
}

impl KindSpec {
    pub fn prop(&self, name: &str) -> Option<&PropSpec> {
        self.props.iter().find(|prop| prop.name == name)
    }
}

/// The kinds a node may hold as children. An artboard holds none: its container is the page or layer.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Children {
    #[default]
    None,
    Any,
    Of(Vec<String>),
}

impl Children {
    pub fn allows(&self, kind: &str) -> bool {
        match self {
            Children::None => false,
            Children::Any => true,
            Children::Of(kinds) => kinds.iter().any(|allowed| allowed == kind),
        }
    }
}

/// An edit a kind of node allows.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Create,
    Delete,
    Move,
    Duplicate,
    Set,
    SetKeys,
    Select,
    SetData,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropSpec {
    pub name: String,
    pub ty: PropType,
    #[serde(default)]
    pub animatable: bool,
    #[serde(default)]
    pub writable: bool,
}

impl PropSpec {
    pub fn new(name: &str, ty: PropType) -> PropSpec {
        PropSpec { name: name.into(), ty, animatable: false, writable: false }
    }

    pub fn writable(mut self) -> PropSpec {
        self.writable = true;
        self
    }

    pub fn animatable(mut self) -> PropSpec {
        self.animatable = true;
        self.writable = true;
        self
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Plain,
    Pixels,
    Percent,
    Degrees,
    Seconds,
}

/// The type of a property. `Ref` names the kind it points at. An item of a `List` and a field of a `Struct` are
/// properties of their own, reached by a longer [`PropPath`], so a list of structs is written one item at a time.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PropType {
    Number {
        unit: Unit,
    },
    Int,
    Bool,
    Text,
    Color,
    Point(u8),
    Transform,
    Path,
    Enum(Vec<String>),
    /// A node of this kind, or of one of several kinds written `comp|footage`.
    Ref(String),
    List(Box<PropType>),
    Struct(Vec<PropSpec>),
    Bytes,
}

/// How an app counts time: in seconds, or in whole ticks, frames or samples.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TimeBase {
    Seconds,
    Ticks { per_second: u64 },
    Frames { rate: f64 },
    Samples { rate: u32 },
}

/// A time in the app's [`TimeBase`]: seconds on a seconds base, else a whole count of its ticks, frames or samples.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Time {
    Seconds(f64),
    Count(i64),
}

impl TimeBase {
    pub fn counts(&self, time: Time) -> bool {
        matches!(
            (self, time),
            (TimeBase::Seconds, Time::Seconds(_)) | (TimeBase::Ticks { .. } | TimeBase::Frames { .. } | TimeBase::Samples { .. }, Time::Count(_))
        )
    }
}

/// One step down from a node to a property: a property or struct field by name, or a list item by its place.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Seg {
    Name(String),
    Index(u32),
}

/// The way from a node to one property, such as `fills/0/color`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct PropPath(pub Vec<Seg>);

impl From<&str> for PropPath {
    fn from(path: &str) -> Self {
        let seg = |part: &str| part.parse().map_or_else(|_| Seg::Name(part.into()), Seg::Index);
        PropPath(path.split('/').filter(|part| !part.is_empty()).map(seg).collect())
    }
}

/// Something that exists already, or the node an earlier step of the same edit makes (`{"made": step}`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(untagged)]
pub enum Ref {
    Node(NodeRef),
    Made { made: u32 },
}

impl From<NodeRef> for Ref {
    fn from(node: NodeRef) -> Self {
        Ref::Node(node)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocValue {
    Number(f64),
    Int(i64),
    Bool(bool),
    Text(String),
    Color([f32; 4]),
    Point(Vec<f64>),
    Transform([f64; 6]),
    Path(BezierPath),
    Enum(String),
    Node(Option<Ref>),
    List(Vec<DocValue>),
    Struct(BTreeMap<String, DocValue>),
    Bytes(Vec<u8>),
}

/// One keyframe. `more` holds what a family adds to a key, such as its interpolation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Key {
    pub time: Time,
    pub value: DocValue,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub more: BTreeMap<String, DocValue>,
}

/// Narrows [`DocRead::Find`] to the nodes whose property has this value.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Filter {
    pub prop: PropPath,
    pub equals: DocValue,
}

/// One question about the open document.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocRead {
    Root,
    /// The container the user is working in, such as the open comp or sequence.
    Active,
    /// The effect instance whose call asks; `None` outside an effect call.
    Own,
    Children {
        node: NodeRef,
    },
    Parent {
        node: NodeRef,
    },
    /// The values of `props`; with no props, every property of the node as one [`DocValue::Struct`] whose groups
    /// are nested structs.
    Get {
        node: NodeRef,
        props: Vec<PropPath>,
        at: Option<Time>,
    },
    Keys {
        node: NodeRef,
        prop: PropPath,
    },
    Find {
        kind: Option<String>,
        under: Option<NodeRef>,
        #[serde(rename = "where")]
        where_: Option<Filter>,
    },
    Selection,
    Data {
        node: Option<NodeRef>,
        key: String,
    },
    /// What the app can run, of these kinds: effects, commands, presets and transitions. It needs no permission.
    Catalogue {
        kinds: BTreeSet<CatalogueKind>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CatalogueKind {
    Effect,
    Command,
    Preset,
    Transition,
}

/// One thing the app can run; `owner` is the plugin that brings it, `None` for the app's own.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CatalogueItem {
    pub id: String,
    pub name: String,
    pub category: String,
    pub kind: CatalogueKind,
    #[serde(default)]
    pub owner: Option<String>,
    /// For a preset of one effect, the property of that effect that takes the preset's name: writing the name to
    /// it applies the preset. The app names it here, so a plugin does not keep its own copy of the name. `None`
    /// for everything that is not applied this way.
    #[serde(default)]
    pub apply_prop: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NodeInfo {
    pub node: NodeRef,
    pub kind: String,
}

/// The app's answer to one [`DocRead`], in the same order. `Values` has one entry per property asked for, `None`
/// where the node has no value there.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocInfo {
    Node(Option<NodeInfo>),
    Nodes(Vec<NodeInfo>),
    Values(Vec<Option<DocValue>>),
    Keys(Vec<Key>),
    Data(Option<Vec<u8>>),
    Catalogue(Vec<CatalogueItem>),
}

impl DocRead {
    /// Whether `info` is the kind of answer this read asks for.
    pub fn answered_by(&self, info: &DocInfo) -> bool {
        match (self, info) {
            (DocRead::Root | DocRead::Active | DocRead::Own | DocRead::Parent { .. }, DocInfo::Node(_)) => true,
            (DocRead::Children { .. } | DocRead::Find { .. } | DocRead::Selection, DocInfo::Nodes(_)) => true,
            (DocRead::Get { props, .. }, DocInfo::Values(values)) => props.len().max(1) == values.len(),
            (DocRead::Keys { .. }, DocInfo::Keys(_)) | (DocRead::Data { .. }, DocInfo::Data(_)) => true,
            (DocRead::Catalogue { kinds }, DocInfo::Catalogue(items)) => items.iter().all(|item| kinds.contains(&item.kind)),
            _ => false,
        }
    }
}

/// One step of a [`DocEdit`]. `Command` runs an app command by its id, for what the schema does not model.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocOp {
    Create { kind: String, parent: Ref, index: Option<u32>, props: Vec<(PropPath, DocValue)> },
    Delete { node: Ref },
    Move { node: Ref, parent: Ref, index: Option<u32> },
    Duplicate { node: Ref, deep: bool },
    Set { node: Ref, prop: PropPath, value: DocValue },
    SetKeys { node: Ref, prop: PropPath, keys: Vec<Key>, replace: bool },
    RemoveKeys { node: Ref, prop: PropPath, times: Vec<Time> },
    Select { nodes: Vec<Ref> },
    SetData { node: Option<Ref>, key: String, value: Option<Vec<u8>> },
    Command { id: String, params: serde_json::Value },
}

/// Asks the app several questions about the open document at once; the answers come in the same order.
pub fn read(reads: Vec<DocRead>) -> crate::Result<Vec<DocInfo>> {
    crate::host::call(&crate::wire::HostCall::Doc(crate::wire::DocHostCall::Read { reads }), &[]).map(|(answers, _)| answers)
}

/// Sends `edit` whole: the app applies it as one undo step, or not at all, and says what each step made.
pub fn edit(edit: DocEdit) -> crate::Result<Vec<DocMade>> {
    crate::host::call(&crate::wire::HostCall::Doc(crate::wire::DocHostCall::Edit { edit }), &[]).map(|(made, _)| made)
}

/// What one step made, in step order.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum DocMade {
    Nothing,
    Node(NodeRef),
    Command(serde_json::Value),
}

/// Edits the app applies as one undo step named `label`, all or none.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct DocEdit {
    pub label: String,
    pub ops: Vec<DocOp>,
}

impl DocEdit {
    pub fn new(label: &str) -> DocEdit {
        DocEdit { label: label.into(), ops: Vec::new() }
    }

    /// Adds a step and returns the reference later steps use for what it makes.
    pub fn step(&mut self, op: DocOp) -> Ref {
        self.ops.push(op);
        Ref::Made { made: u32::try_from(self.ops.len() - 1).unwrap_or(u32::MAX) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_and_a_schema_keep_their_form_on_the_wire() {
        let mut edit = DocEdit::new("Add Glow");
        let made = edit.step(DocOp::Create { kind: "effect".into(), parent: NodeRef(7).into(), index: None, props: vec![] });
        edit.step(DocOp::Set { node: made, prop: "fills/0/color".into(), value: DocValue::Color([1.0, 0.5, 0.0, 1.0]) });
        let wire = serde_json::to_value(&edit).unwrap();
        assert_eq!(wire["ops"][0]["create"]["parent"], 7);
        assert_eq!(wire["ops"][1]["set"]["node"], serde_json::json!({"made": 0}));
        assert_eq!(wire["ops"][1]["set"]["prop"], serde_json::json!([{"name": "fills"}, {"index": 0}, {"name": "color"}]));
        assert_eq!(serde_json::from_value::<DocEdit>(wire).unwrap(), edit);

        let find = DocRead::Find { kind: Some("layer".into()), under: None, where_: None };
        assert!(serde_json::to_value(&find).unwrap()["find"].get("where").is_some());
        let schema: Schema = serde_json::from_str(r#"{"app": "testcraft", "version": 1, "kinds": [{"name": "artboard"}]}"#).unwrap();
        assert_eq!((schema.time, schema.kinds[0].children.allows("path")), (None, false));
    }

    #[test]
    fn a_catalogue_preset_names_the_property_that_applies_it() {
        let old = r#"{"id": "blur/Soft", "name": "Soft", "category": "blur", "kind": "preset"}"#;
        let item: CatalogueItem = serde_json::from_str(old).unwrap();
        assert_eq!((item.owner, item.apply_prop), (None, None), "an app that names no property is read as before");
        let named = CatalogueItem { apply_prop: Some("apply_preset".into()), ..serde_json::from_str(old).unwrap() };
        let wire = serde_json::to_value(&named).unwrap();
        assert_eq!(wire["apply_prop"], serde_json::json!("apply_preset"));
        assert_eq!(serde_json::from_value::<CatalogueItem>(wire).unwrap(), named);
    }
}
