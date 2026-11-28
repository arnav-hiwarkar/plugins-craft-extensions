//! Checks a plugin's document reads and edits against the app's schema, so the app never sees a malformed one.

use craft_plugin::doc_core::{DocEdit, DocOp, DocRead, DocValue, KindSpec, NodeRef, OpKind, PropPath, PropType, Ref, Schema, Seg, Time};

/// The key `plugin`'s data `key` is kept under: `<plugin id>/<key>`. A plugin id holds no `/`, so no two plugins
/// share a key and none reads or writes another's.
/// A key that would fall under a prefix the app keeps for itself is refused.
pub fn data_key(schema: &Schema, plugin: &str, key: &str) -> Result<String, String> {
    if key.is_empty() {
        return Err("a data key cannot be empty".into());
    }
    let kept = format!("{plugin}/{key}");
    match schema.reserved_data.iter().find(|reserved| kept.starts_with(reserved.as_str())) {
        Some(reserved) => Err(format!("`{kept}` is under `{reserved}`, which {} keeps for itself", schema.app)),
        None => Ok(kept),
    }
}

struct Found<'a> {
    ty: &'a PropType,
    writable: bool,
    animatable: bool,
}

fn shown(path: &PropPath) -> String {
    let seg = |seg: &Seg| match seg {
        Seg::Name(name) => name.clone(),
        Seg::Index(index) => index.to_string(),
    };
    path.0.iter().map(seg).collect::<Vec<_>>().join("/")
}

fn prop<'a>(kind: &'a KindSpec, path: &PropPath) -> Result<Found<'a>, String> {
    let missing = || format!("a `{}` has no property `{}`", kind.name, shown(path));
    let mut segs = path.0.iter();
    let Some(Seg::Name(first)) = segs.next() else { return Err(missing()) };
    let spec = kind.prop(first).ok_or_else(missing)?;
    let mut found = Found { ty: &spec.ty, writable: spec.writable, animatable: spec.animatable };
    for seg in segs {
        found = match (found.ty, seg) {
            (PropType::List(item), Seg::Index(_)) => Found { ty: item, ..found },
            (PropType::Struct(fields), Seg::Name(name)) => {
                let field = fields.iter().find(|field| field.name == *name).ok_or_else(missing)?;
                Found { ty: &field.ty, writable: found.writable && field.writable, animatable: field.animatable }
            }
            _ => return Err(missing()),
        };
    }
    Ok(found)
}

fn allowed(kind: &KindSpec, op: OpKind) -> Result<(), String> {
    if kind.ops.contains(&op) { Ok(()) } else { Err(format!("a `{}` does not allow {op:?}", kind.name)) }
}

struct Check<'a, K> {
    schema: &'a Schema,
    plugin: &'a str,
    kind_of: K,
    made: Vec<Option<&'a KindSpec>>,
}

impl<'a, K: Fn(NodeRef) -> Option<String>> Check<'a, K> {
    fn kind(&self, name: &str) -> Result<&'a KindSpec, String> {
        self.schema.kind(name).ok_or_else(|| format!("{} has no kind `{name}`", self.schema.app))
    }

    fn existing(&self, node: NodeRef) -> Result<&'a KindSpec, String> {
        let name = (self.kind_of)(node).ok_or_else(|| format!("node {} is not in the document", node.0))?;
        self.kind(&name)
    }

    fn node(&self, node: &Ref) -> Result<&'a KindSpec, String> {
        match *node {
            Ref::Node(node) => self.existing(node),
            Ref::Made { made } => {
                let step = usize::try_from(made).ok().and_then(|made| self.made.get(made));
                let step = step.ok_or_else(|| format!("it refers to step {made}, which does not come before it"))?;
                step.ok_or_else(|| format!("it needs a node from step {made}, which makes none"))
            }
        }
    }

    fn fits(&self, ty: &PropType, value: &DocValue) -> Result<(), String> {
        let fits = match (ty, value) {
            (PropType::Number { .. }, DocValue::Number(number)) => number.is_finite(),
            (PropType::Int, DocValue::Int(_))
            | (PropType::Bool, DocValue::Bool(_))
            | (PropType::Text, DocValue::Text(_))
            | (PropType::Color, DocValue::Color(_))
            | (PropType::Transform, DocValue::Transform(_))
            | (PropType::Path, DocValue::Path(_))
            | (PropType::Bytes, DocValue::Bytes(_))
            | (PropType::Ref(_), DocValue::Node(None)) => true,
            (PropType::Point(size), DocValue::Point(point)) => point.len() == usize::from(*size),
            (PropType::Enum(options), DocValue::Enum(chosen)) => options.contains(chosen),
            (PropType::Ref(kind), DocValue::Node(Some(node))) => {
                let found = &self.node(node)?.name;
                kind.split('|').any(|one| one == found)
            }
            (PropType::List(item), DocValue::List(values)) => return values.iter().try_for_each(|value| self.fits(item, value)),
            (PropType::Struct(fields), DocValue::Struct(values)) => {
                return values.iter().try_for_each(|(name, value)| {
                    let field = fields.iter().find(|field| field.name == *name).ok_or_else(|| format!("it has no field `{name}`"))?;
                    self.fits(&field.ty, value)
                });
            }
            _ => false,
        };
        if fits { Ok(()) } else { Err(format!("its value is not {ty:?}")) }
    }

    fn written(&self, kind: &KindSpec, path: &PropPath, value: &DocValue) -> Result<(), String> {
        let found = prop(kind, path)?;
        if !found.writable {
            return Err(format!("`{}` of a `{}` cannot be written", shown(path), kind.name));
        }
        self.fits(found.ty, value).map_err(|why| format!("`{}` of a `{}`: {why}", shown(path), kind.name))
    }

    fn keyed(&self, node: &Ref, path: &PropPath, times: impl IntoIterator<Item = Time>) -> Result<Found<'a>, String> {
        let base = self.schema.time.ok_or_else(|| format!("{} documents have no time, so no keys", self.schema.app))?;
        let kind = self.node(node)?;
        allowed(kind, OpKind::SetKeys)?;
        let found = prop(kind, path)?;
        if !found.animatable {
            return Err(format!("`{}` of a `{}` takes no keys", shown(path), kind.name));
        }
        match times.into_iter().find(|time| !base.counts(*time)) {
            Some(time) => Err(format!("{time:?} is not a time in {base:?}")),
            None => Ok(found),
        }
    }

    fn op(&self, op: &DocOp) -> Result<(DocOp, Option<&'a KindSpec>), String> {
        let mut made = None;
        let mut checked = op.clone();
        match op {
            DocOp::Create { kind, parent, props, .. } => {
                let kind = self.kind(kind)?;
                allowed(kind, OpKind::Create)?;
                let parent = self.node(parent)?;
                if !parent.children.allows(&kind.name) {
                    return Err(format!("a `{}` cannot hold a `{}`", parent.name, kind.name));
                }
                props.iter().try_for_each(|(path, value)| self.written(kind, path, value))?;
                made = Some(kind);
            }
            DocOp::Delete { node } => allowed(self.node(node)?, OpKind::Delete)?,
            DocOp::Move { node, parent, .. } => {
                let (kind, parent) = (self.node(node)?, self.node(parent)?);
                allowed(kind, OpKind::Move)?;
                if !parent.children.allows(&kind.name) {
                    return Err(format!("a `{}` cannot hold a `{}`", parent.name, kind.name));
                }
            }
            DocOp::Duplicate { node, .. } => {
                let kind = self.node(node)?;
                allowed(kind, OpKind::Duplicate)?;
                made = Some(kind);
            }
            DocOp::Set { node, prop, value } => {
                let kind = self.node(node)?;
                allowed(kind, OpKind::Set)?;
                self.written(kind, prop, value)?;
            }
            DocOp::SetKeys { node, prop, keys, .. } => {
                let found = self.keyed(node, prop, keys.iter().map(|key| key.time))?;
                keys.iter().try_for_each(|key| self.fits(found.ty, &key.value))?;
            }
            DocOp::RemoveKeys { node, prop, times } => {
                self.keyed(node, prop, times.iter().copied())?;
            }
            DocOp::Select { nodes } => nodes.iter().try_for_each(|node| allowed(self.node(node)?, OpKind::Select))?,
            DocOp::SetData { node, key, value } => {
                if let Some(node) = node {
                    allowed(self.node(node)?, OpKind::SetData)?;
                }
                checked = DocOp::SetData { node: *node, key: data_key(self.schema, self.plugin, key)?, value: value.clone() };
            }
            DocOp::Command { .. } => {}
        }
        Ok((checked, made))
    }
}

/// Checks `edit` from `plugin` against `schema`; `kind_of` names the kind of a node of the open document. The
/// edit that comes back is the one the app applies: the same steps, with data keys under the plugin's id.
///
/// Refused: an edit without a label, a kind or property the schema does not have, a property that cannot be
/// written, a value of another type, an op the node's kind does not allow, a child its parent cannot hold, keys
/// where the schema has no time or the property takes none, and a reference to a step that does not come
/// earlier, makes no node or makes a node of the wrong kind.
pub fn check_edit(schema: &Schema, plugin: &str, edit: &DocEdit, kind_of: impl Fn(NodeRef) -> Option<String>) -> Result<DocEdit, String> {
    if edit.label.trim().is_empty() {
        return Err("an edit needs a label; it names the undo step".into());
    }
    let mut check = Check { schema, plugin, kind_of, made: Vec::with_capacity(edit.ops.len()) };
    let mut ops = Vec::with_capacity(edit.ops.len());
    for (at, op) in edit.ops.iter().enumerate() {
        let (checked, made) = check.op(op).map_err(|why| format!("step {at}: {why}"))?;
        ops.push(checked);
        check.made.push(made);
    }
    Ok(DocEdit { label: edit.label.clone(), ops })
}

/// Checks one read the same way and returns the read the app answers, with a data key under the plugin's id.
pub fn check_read(schema: &Schema, plugin: &str, read: &DocRead, kind_of: impl Fn(NodeRef) -> Option<String>) -> Result<DocRead, String> {
    let check = Check { schema, plugin, kind_of, made: Vec::new() };
    let timeless = || format!("{} documents have no time", schema.app);
    match read {
        DocRead::Root | DocRead::Active | DocRead::Own | DocRead::Selection | DocRead::Catalogue { .. } => {}
        DocRead::Children { node } | DocRead::Parent { node } => {
            check.existing(*node)?;
        }
        DocRead::Get { node, props, at } => {
            let kind = check.existing(*node)?;
            props.iter().try_for_each(|path| prop(kind, path).map(|_| ()))?;
            if let Some(at) = at
                && !schema.time.ok_or_else(timeless)?.counts(*at)
            {
                return Err(format!("{at:?} is not a time in {:?}", schema.time));
            }
        }
        DocRead::Keys { node, prop: path } => {
            schema.time.ok_or_else(timeless)?;
            let kind = check.existing(*node)?;
            if !prop(kind, path)?.animatable {
                return Err(format!("`{}` of a `{}` takes no keys", shown(path), kind.name));
            }
        }
        DocRead::Find { kind, under, where_ } => {
            let kind = kind.as_deref().map(|kind| check.kind(kind)).transpose()?;
            under.map(|under| check.existing(under)).transpose()?;
            if let (Some(kind), Some(filter)) = (kind, where_) {
                check.fits(prop(kind, &filter.prop)?.ty, &filter.equals)?;
            }
        }
        DocRead::Data { node, key } => {
            node.map(|node| check.existing(node)).transpose()?;
            return Ok(DocRead::Data { node: *node, key: data_key(schema, plugin, key)? });
        }
    }
    Ok(read.clone())
}
