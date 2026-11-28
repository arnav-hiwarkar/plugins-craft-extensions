use craft_plugin::{CoreCall, DocHostCall};
use std::collections::BTreeMap;
use std::sync::Mutex;

use craft_plugin::doc::{self, Interp, Key, LayerId, LayerKind};
use craft_plugin::doc_core::{self as core, NodeRef, PropSpec, PropType, Schema, Unit, motion};
use craft_plugin::{Call, Cx, Effect, EffectSpec, Frame, HostCall, Layout, Permission, RasterCx};
use craft_plugin_host::{Access, Limits, Plugin};
use serde_json::{Value, json};

const OPEN_COMP: NodeRef = NodeRef(1 << 40);
const EFFECT_UID: i64 = 7;

fn schema() -> Schema {
    let mut schema = motion::schema("testcraft");
    for kind in schema.kinds.iter_mut().filter(|kind| kind.name == motion::EFFECT) {
        kind.props.push(PropSpec::new("slider", PropType::Number { unit: Unit::Plain }).animatable());
    }
    schema
}

pub(crate) struct Document {
    pub(crate) edits: Vec<core::DocEdit>,
    pub(crate) seen: Vec<core::DocRead>,
    reads: usize,
    command: Option<Access>,
    schema: Schema,
    kinds: BTreeMap<u64, String>,
    kind_of: Option<fn(NodeRef) -> Option<String>>,
}

impl Default for Document {
    fn default() -> Self {
        Document { edits: Vec::new(), seen: Vec::new(), reads: 0, command: None, schema: schema(), kinds: BTreeMap::new(), kind_of: None }
    }
}

/// What a plugin sends through the wire in [`through_the_wire`].
pub(crate) enum Ask {
    Edit(core::DocEdit),
    Read(core::DocRead),
}

/// Has plugin `id` send `ask` to an app with `schema` whose nodes are of `kind_of`, and returns the kit's answer to the
/// plugin and what the app saw.
pub(crate) fn through_the_wire(id: &str, schema: Schema, kind_of: fn(NodeRef) -> Option<String>, ask: Ask) -> (Result<(), String>, Document) {
    let answer: std::sync::Arc<Mutex<Option<Result<(), String>>>> = std::sync::Arc::default();
    let kept = answer.clone();
    let ask = std::sync::Arc::new(ask);
    let send = move || {
        let sent = match &*ask {
            Ask::Edit(edit) => core::edit(edit.clone()).map(drop),
            Ask::Read(read) => core::read(vec![read.clone()]).map(drop),
        };
        *kept.lock().unwrap() = Some(sent.map_err(|e| e.0));
        Ok(())
    };
    let (_dir, plugin) = load_as(id, &["document.write"], craft_plugin::Plugin::new().command("ask", "Ask", send));
    let mut host = Document { schema, kind_of: Some(kind_of), ..Document::default() };
    run(&plugin, "ask", &mut host).unwrap();
    let answered = answer.lock().unwrap().take().unwrap_or(Err("the plugin sent nothing".into()));
    (answered, host)
}

impl Document {
    fn host_access(&self, _command: &str, _params: &Value) -> Access {
        self.command.clone().unwrap_or(Access::Free)
    }

    fn kind(&self, node: NodeRef) -> String {
        if node == OPEN_COMP { motion::COMP.into() } else { self.kinds.get(&node.0).cloned().unwrap_or_else(|| motion::LAYER.into()) }
    }

    fn answer(&self, read: &core::DocRead) -> core::DocInfo {
        let info = |node: NodeRef| core::NodeInfo { node, kind: self.kind(node) };
        match read {
            core::DocRead::Active => core::DocInfo::Node(Some(info(OPEN_COMP))),
            core::DocRead::Parent { node } if self.kind(*node) == motion::EFFECT => core::DocInfo::Node(Some(info(NodeRef(40)))),
            core::DocRead::Get { props, .. } if props == &[core::PropPath::from("uid")] => {
                core::DocInfo::Values(vec![Some(core::DocValue::Int(EFFECT_UID))])
            }
            core::DocRead::Get { props, .. } => core::DocInfo::Values(vec![None; props.len().max(1)]),
            core::DocRead::Keys { .. } => core::DocInfo::Keys(Vec::new()),
            core::DocRead::Data { .. } => core::DocInfo::Data(None),
            core::DocRead::Catalogue { .. } => core::DocInfo::Catalogue(Vec::new()),
            core::DocRead::Children { .. } | core::DocRead::Find { .. } | core::DocRead::Selection => core::DocInfo::Nodes(Vec::new()),
            core::DocRead::Root | core::DocRead::Own | core::DocRead::Parent { .. } => core::DocInfo::Node(None),
        }
    }

    fn host_doc_read(&mut self, reads: &[core::DocRead]) -> Result<Vec<core::DocInfo>, String> {
        self.reads += 1;
        self.seen.extend(reads.iter().cloned());
        Ok(reads.iter().map(|read| self.answer(read)).collect())
    }

    fn host_doc_edit(&mut self, edit: &core::DocEdit) -> Result<Vec<core::DocMade>, String> {
        self.edits.push(edit.clone());
        let mut made = Vec::new();
        for (at, op) in edit.ops.iter().enumerate() {
            made.push(match op {
                core::DocOp::Create { kind, .. } => {
                    let node = if kind == motion::EFFECT { 100 + at as u64 } else { 40 + at as u64 };
                    self.kinds.insert(node, kind.clone());
                    core::DocMade::Node(NodeRef(node))
                }
                core::DocOp::Duplicate { .. } => core::DocMade::Node(NodeRef(200 + at as u64)),
                core::DocOp::Command { .. } => core::DocMade::Command(json!({"ran": at})),
                _ => core::DocMade::Nothing,
            });
        }
        Ok(made)
    }
}

impl craft_plugin_host::CoreHost for Document {
    fn revision(&self) -> u64 {
        0
    }

    fn access(&self, _a_command: &str, _a_params: &serde_json::Value) -> craft_plugin_host::Access {
        self.host_access(_a_command, _a_params)
    }

    fn command(&mut self, _a_id: &str, _a_params: serde_json::Value) -> craft_plugin_host::Answer<serde_json::Value> {
        craft_plugin_host::Answer::Refused("commands are not available here".into())
    }

    fn notify(&mut self, _a_message: &str) {}

    fn pick_file(&mut self, _a_request: &craft_plugin::PickFile) -> craft_plugin_host::Answer<Option<std::path::PathBuf>> {
        craft_plugin_host::Answer::Refused("a file dialog is not available here".into())
    }

    fn form(&mut self, _a_form: &craft_plugin::Form) -> craft_plugin_host::Answer<Option<std::collections::BTreeMap<String, craft_plugin::Value>>> {
        craft_plugin_host::Answer::Refused("a form cannot open here".into())
    }

    fn command_state(&mut self, _a_command: &str, _a_enabled: bool, _a_checked: Option<bool>) -> Result<(), String> {
        Err("this app does not show plugin command state".into())
    }

    fn panel(&mut self, _a_panel: &str, _a_instance: Option<&str>, _a_open: bool) -> Result<(), String> {
        Err("this app cannot open or close plugin panels".into())
    }

    fn project_closed(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn clipboard(&mut self) -> Result<String, String> {
        Err("the clipboard is not available here".into())
    }

    fn set_clipboard(&mut self, _a_text: &str) -> Result<(), String> {
        Err("the clipboard is not available here".into())
    }

    fn data(&mut self, _a_plugin: &str, _a_place: craft_plugin::Place, _a_key: &str) -> Result<Option<Vec<u8>>, String> {
        Err("this app keeps no plugin data here".into())
    }

    fn set_data(&mut self, _a_plugin: &str, _a_place: craft_plugin::Place, _a_key: &str, _a_value: Option<Vec<u8>>) -> Result<(), String> {
        Err("this app keeps no plugin data here".into())
    }
}

impl craft_plugin_host::DocHost for Document {
    fn schema(&self) -> &Schema {
        &self.schema
    }

    fn kind_of(&self, node: NodeRef) -> Option<String> {
        match self.kind_of {
            Some(kind_of) => kind_of(node),
            None => Some(self.kind(node)),
        }
    }

    fn read(&mut self, _a_reads: &[core::DocRead]) -> Result<Vec<core::DocInfo>, String> {
        self.host_doc_read(_a_reads)
    }

    fn edit(&mut self, _a_edit: &core::DocEdit) -> Result<Vec<core::DocMade>, String> {
        self.host_doc_edit(_a_edit)
    }
}

impl craft_plugin_host::RasterHost for Document {
    fn file(&mut self, _param: &str) -> Result<Vec<u8>, String> {
        Err("no file here".into())
    }

    fn effect(&self) -> &craft_plugin::EffectSpec {
        any_effect()
    }

    fn layer(&mut self, _a_param: &str) -> Option<craft_plugin_host::Pixels> {
        None
    }

    fn masks(&mut self) -> Vec<craft_plugin::MaskPath> {
        Vec::new()
    }

    fn mask_coverage(
        &mut self,
        _a_mask: Option<u32>,
        _a_rows: Option<[u32; 2]>,
        _a_size: Option<[u32; 2]>,
    ) -> Result<Option<craft_plugin_host::Coverage>, String> {
        Ok(None)
    }

    fn aux(
        &mut self,
        _a_channels: &[craft_plugin::Channel],
        _a_rows: Option<[u32; 2]>,
        _a_size: Option<[u32; 2]>,
    ) -> Result<Option<craft_plugin_host::AuxPlanes>, String> {
        Ok(None)
    }

    fn read_key(&mut self, _a_read: &craft_plugin::Read) -> u64 {
        0
    }

    fn finish(&mut self, _a_written: &mut [craft_plugin::Pixel]) {}

    fn finish_writes(&self) -> bool {
        true
    }
}

impl craft_plugin_host::TimeReadsHost for Document {
    fn layer_at(&mut self, _a_param: &str, _a_comp_time: f64) -> Option<craft_plugin_host::Pixels> {
        None
    }

    fn source(&mut self, _a_layer_time: f64) -> Option<craft_plugin_host::Pixels> {
        None
    }

    fn params_at(&mut self, _a_layer_time: f64) -> Option<craft_plugin::ParamsAt> {
        None
    }

    fn frame(&mut self, _a_request: &craft_plugin::FrameRequest) -> Result<craft_plugin_host::Pixels, String> {
        Err("frames are not available here".into())
    }

    fn audio(&mut self, _a_request: &craft_plugin::AudioRequest) -> Result<craft_plugin_host::Samples, String> {
        Err("audio is not available here".into())
    }
}

impl craft_plugin_host::SceneHost for Document {
    fn scene(&mut self) -> Option<craft_plugin::Scene> {
        None
    }

    fn scene_at(&mut self, _a_comp_time: f64) -> Option<craft_plugin::Scene> {
        None
    }

    fn placement(&mut self, _a_param: &str, _a_comp_time: Option<f64>) -> Option<craft_plugin::LayerPlacement> {
        None
    }
}

impl craft_plugin_host::CoreCallHost for Document {
    fn doc(&mut self) -> Option<&mut dyn craft_plugin_host::DocHost> {
        Some(self)
    }

    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }
}

impl craft_plugin_host::RasterCallHost for Document {
    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn craft_plugin_host::SceneHost> {
        Some(self)
    }
}

fn load(permissions: &[&str], plugin: craft_plugin::Plugin) -> (tempfile::TempDir, Plugin) {
    load_as("test.doc", permissions, plugin)
}

fn load_as(id: &str, permissions: &[&str], plugin: craft_plugin::Plugin) -> (tempfile::TempDir, Plugin) {
    let dir = tempfile::tempdir().unwrap();
    let manifest = json!({"id": id, "name": "Doc", "version": "1.0.0", "api": 3, "entry": {"wasm": "doc.wasm"}, "permissions": permissions});
    let manifest = serde_json::from_value(manifest).unwrap();
    let plugin = Plugin::in_process(manifest, plugin, dir.path().into(), dir.path().join("data"), Limits::default()).unwrap();
    (dir, plugin)
}

fn run(plugin: &Plugin, command: &str, host: &mut Document) -> Result<(), String> {
    plugin
        .call::<Value>(
            &Call::Core(CoreCall::Command { command: command.into(), invoke: Default::default() }),
            None,
            craft_plugin_host::CallHost::Core(host),
        )
        .map(drop)
        .map_err(|e| e.to_string())
}

static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn seen(line: String) {
    SEEN.lock().unwrap().push(line);
}

fn seen_with(prefix: &str) -> Vec<String> {
    SEEN.lock().unwrap().iter().filter(|line| line.starts_with(prefix)).cloned().collect()
}

fn keyframes() -> craft_plugin::Result<()> {
    let (null, done) = doc::edit("Pulse: Keyframes", |e| {
        let null = e.new_layer(None, LayerKind::Null, "Pulse");
        let slider = e.apply_effect(null, "ec.control.slider").at("slider");
        let keys = [0.0, 1.0].iter().map(|v| Key { time: *v, value: (*v).into(), interp: [Interp::Linear; 2], ..Key::default() }).collect();
        e.set_keys(slider, keys);
        let ran = e.command("ec.note", json!({"text": "done"}))?;
        Ok((null, ran))
    })?;
    let (null, ran) = null;
    seen(format!("order: {:?} {}", done.layer(null), done.command(ran).cloned().unwrap_or_default()));
    seen(format!(
        "effect: {:?}",
        done.0.get(1).and_then(|made| match made {
            doc::DocMade::Effect { layer, path } => Some(doc::PropRef { layer: doc::Ref::Id(*layer), path: path.clone() }),
            _ => None,
        })
    ));
    Ok(())
}

#[test]
fn an_edit_reaches_the_host_as_one_request_in_step_order() {
    let (_dir, plugin) = load(&["document.write"], craft_plugin::Plugin::new().command("keys", "Keys", keyframes));
    let mut host = Document::default();
    run(&plugin, "keys", &mut host).unwrap();
    assert_eq!(host.edits.len(), 1);
    let edit = &host.edits[0];
    assert_eq!(edit.label, "Pulse: Keyframes");
    assert!(
        matches!(
            edit.ops.as_slice(),
            [
                core::DocOp::Create { kind: layer, parent: core::Ref::Node(OPEN_COMP), .. },
                core::DocOp::Create { kind: effect, parent: core::Ref::Made { made: 0 }, .. },
                core::DocOp::SetKeys { node: core::Ref::Made { made: 1 }, replace: true, .. },
                core::DocOp::Command { .. },
            ] if layer == motion::LAYER && effect == motion::EFFECT
        ),
        "{:?}",
        edit.ops
    );
    assert_eq!(seen_with("order: "), [r#"order: Some(LayerId(40)) {"ran":3}"#]);
    assert!(
        seen_with("effect: ")
            .iter()
            .any(|line| line == "effect: Some(PropRef { layer: Id(LayerId(40)), path: PropPath([Id(\"effects\"), Uid(7)]) })")
    );
}

fn send(edit: Value) -> craft_plugin::Result<()> {
    let edit: core::DocEdit = serde_json::from_value(edit)?;
    craft_plugin::host::call::<Value>(&HostCall::Doc(DocHostCall::Edit { edit }), &[]).map(drop)
}

#[test]
fn a_made_reference_to_a_later_or_wrong_kind_step_is_refused_before_the_host() {
    let layer = || json!({"create": {"kind": "layer", "parent": OPEN_COMP.0, "index": null, "props": []}});
    let later =
        move || send(json!({"label": "L", "ops": [{"set": {"node": {"made": 1}, "prop": [{"name": "name"}], "value": {"text": "A"}}}, layer()]}));
    let wrong = || send(json!({"label": "W", "ops": [{"command": {"id": "x", "params": null}}, {"delete": {"node": {"made": 0}}}]}));
    let effect = move || {
        let fx = |parent: u32| json!({"create": {"kind": "effect", "parent": {"made": parent}, "index": null, "props": []}});
        send(json!({"label": "E", "ops": [layer(), fx(0), fx(1)]}))
    };
    let unnamed = || send(json!({"label": " ", "ops": []}));
    let plugin = craft_plugin::Plugin::new()
        .command("later", "L", later)
        .command("wrong", "W", wrong)
        .command("effect", "E", effect)
        .command("unnamed", "U", unnamed);
    let (_dir, plugin) = load(&["document.write"], plugin);
    let mut host = Document::default();
    for command in ["later", "wrong", "effect", "unnamed"] {
        let refused = run(&plugin, command, &mut host).unwrap_err();
        assert!(refused.contains("step") || refused.contains("label"), "{command}: {refused}");
    }
    assert!(host.edits.is_empty());
}

static RENDER_READ: Mutex<Option<String>> = Mutex::new(None);

struct Reads;

impl Effect for Reads {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("reads", "Reads", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, _cx: &Cx, _frame: &mut Frame) -> craft_plugin::Result<()> {
        let read = doc::layers(None).err().map(|e| e.0);
        let edited = doc::edit("Render", |e| {
            e.rename(LayerId(1), "x");
            Ok(())
        })
        .err()
        .map(|e| e.0);
        *RENDER_READ.lock().unwrap() = Some(format!("{read:?} {edited:?}"));
        Ok(())
    }
}

#[test]
fn doc_calls_are_refused_while_rendering() {
    let (_dir, plugin) = load(&["document.read", "document.write"], craft_plugin::Plugin::new().effect(Reads));
    let cx = RasterCx { params: BTreeMap::new(), size: [2, 1], scale: 1.0, ..Default::default() };
    let mut pixels = vec![[0.5; 4]; 2];
    plugin.render("reads", &cx, &Layout::pointwise(), None, &mut pixels, Document::default).unwrap();
    let answer = RENDER_READ.lock().unwrap().clone().unwrap();
    assert_eq!(answer.matches("refused: an effect cannot read or edit the document while it renders").count(), 2, "{answer}");
}

fn commanded() -> craft_plugin::Result<()> {
    let result = doc::edit("Note", |e| e.command("ec.note", json!({})).map(drop));
    seen(format!("nested: {:?}", result.map(drop).map_err(|e| e.0)));
    Ok(())
}

fn renamed() -> craft_plugin::Result<()> {
    doc::edit("Rename", |e| {
        e.rename(LayerId(1), "x");
        Ok(())
    })
    .map(drop)
}

#[test]
fn an_edit_needs_document_write_and_a_nested_command_adds_its_own_access() {
    let make = || craft_plugin::Plugin::new().command("rename", "R", renamed).command("note", "N", commanded);
    let (_dir, reader) = load(&["document.read"], make());
    let mut host = Document::default();
    let refused = run(&reader, "rename", &mut host).unwrap_err();
    assert!(refused.contains("document.write"), "{refused}");
    assert!(host.edits.is_empty());

    let (_dir, writer) = load(&["document.write"], make());
    run(&writer, "rename", &mut host).unwrap();
    assert_eq!(host.edits.len(), 1);

    SEEN.lock().unwrap().retain(|line| !line.starts_with("nested: "));
    for access in [Access::Needs(vec![Permission::Clipboard]), Access::Refused("not from plugins".into()), Access::Free] {
        host.command = Some(access);
        run(&writer, "note", &mut host).unwrap();
    }
    let nested = seen_with("nested: ");
    assert!(nested[0].contains("permission denied") && nested[0].contains("clipboard"), "{nested:?}");
    assert!(nested[1].contains("refused: step 0 runs `ec.note`: not from plugins"), "{nested:?}");
    assert_eq!(nested[2], "nested: Ok(())");
    assert_eq!(host.edits.len(), 2);
    assert_eq!(host.reads, 0);
}

fn set_volume() -> craft_plugin::Result<()> {
    let mut edit = core::DocEdit::new("Louder");
    edit.step(core::DocOp::Set { node: NodeRef(5).into(), prop: "volume".into(), value: core::DocValue::Number(2.0) });
    core::edit(edit).map(drop)
}

fn set_name() -> craft_plugin::Result<()> {
    let mut edit = core::DocEdit::new("Name");
    edit.step(core::DocOp::Set { node: NodeRef(5).into(), prop: "name".into(), value: core::DocValue::Text("Lead".into()) });
    edit.step(core::DocOp::SetData { node: None, key: "seen".into(), value: Some(vec![1]) });
    core::edit(edit).map(drop)
}

#[test]
fn a_doc_edit_from_a_plugin_is_checked_before_the_app_sees_it() {
    let (_dir, plugin) = load(&["document.write"], craft_plugin::Plugin::new().command("volume", "V", set_volume).command("name", "N", set_name));
    let mut host = Document::default();
    let refused = run(&plugin, "volume", &mut host).unwrap_err();
    assert!(refused.contains("step 0: a `layer` has no property `volume`"), "{refused}");
    assert!(host.edits.is_empty(), "the app never saw the edit the check refused");
    run(&plugin, "name", &mut host).unwrap();
    assert!(matches!(&host.edits[0].ops[1], core::DocOp::SetData { key, .. } if key == "test.doc/seen"), "{:?}", host.edits[0].ops);
}

fn any_effect() -> &'static craft_plugin::EffectSpec {
    static ANY: std::sync::LazyLock<craft_plugin::EffectSpec> = std::sync::LazyLock::new(|| {
        use craft_plugin::{Channel, Read};
        let channels = [Channel::Depth, Channel::Normal, Channel::Uv, Channel::ObjectId, Channel::MaterialId, Channel::Coverage, Channel::Background];
        craft_plugin::EffectSpec::default()
            .reads([Read::OtherFrames, Read::Scene, Read::Masks, Read::ParamHistory])
            .reads(channels.into_iter().map(Read::Aux))
    });
    &ANY
}
