use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use craft_plugin::doc_core::{DocEdit, DocInfo, DocMade, DocOp, DocRead, NodeRef, Schema, motion};
use craft_plugin::{
    AudioRequest, Camera, Channel, EffectSpec, Form, FrameRequest, HookKind, HookReply, Invoke, LayerPlacement, MaskPath, ParamsAt, PickFile, Place,
    RasterCx, Read, Scene, Trigger,
};
use craft_plugin_adapter::conformance::{self, Case, Edit, Subject};
use craft_plugin_adapter::{AccessTable, DataBag, Guarded, PanelSlots, UndoGroup};
use craft_plugin_host::lifecycle::{AppAdapter, AppId, Loaded};
use craft_plugin_host::{
    Access, Answer, AuxPlanes, CoreCallHost, CoreHost, Coverage, DocHost, Headless, Offer, ParamKind, Pixels, RasterCallHost, RasterHost,
    RasterRegistry, Samples, SceneHost, TimeReadsHost,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const SOUND: u8 = 0;
const KEEPS_HALF_A_FAILED_EDIT: u8 = 1;
const ONE_UNDO_STEP_PER_COMMAND: u8 = 2;
const ALLOWS_UNLISTED_COMMANDS: u8 = 3;
const DUPLICATE_DROPS_DATA: u8 = 4;
const EXPORT_IGNORES_A_VETO: u8 = 5;
const RENDER_HOST_DECLARES_MORE: u8 = 6;
const CACHE_KEY_IGNORES_READS: u8 = 7;
const PANELS_NEVER_OPEN: u8 = 8;
const DROPS_THE_ARGS: u8 = 9;
const NO_SCENE_AT_A_TIME: u8 = 10;
const NO_FILE_READ: u8 = 11;

const SIDE: u32 = 4;

struct Profiles;

impl Offer for Profiles {
    fn offers(&self, read: &Read) -> bool {
        matches!(
            read,
            Read::OtherFrames | Read::ParamHistory | Read::Scene | Read::Masks | Read::Aux(Channel::Depth | Channel::Normal) | Read::File(_)
        )
    }
}

impl RasterRegistry for Profiles {
    fn supports(&self, _: &ParamKind) -> bool {
        true
    }

    fn register(&self, _: &Arc<Loaded>) {}

    fn unregister(&self, _: &str) {}
}

impl AppAdapter for Profiles {
    fn app(&self) -> AppId {
        AppId { id: "fake", name: "Fake", version: serde_json::from_value(json!("1.0.0")).unwrap() }
    }

    fn raster(&self) -> Option<&dyn RasterRegistry> {
        Some(self)
    }

    fn time_reads(&self) -> Option<&dyn Offer> {
        Some(self)
    }

    fn scene(&self) -> Option<&dyn Offer> {
        Some(self)
    }

    fn doc(&self) -> Option<&dyn Offer> {
        Some(self)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Document {
    data: DataBag,
    layers: BTreeMap<u64, DataBag>,
    changes: BTreeMap<String, u64>,
}

struct App<const FAULT: u8> {
    document: Document,
    undo: Vec<Document>,
    panels: PanelSlots,
    table: AccessTable,
    schema: Schema,
}

impl<const FAULT: u8> App<FAULT> {
    fn record(&mut self) {
        self.undo.push(self.document.clone());
    }

    fn add_layer(&mut self, data: DataBag) -> u64 {
        self.record();
        let node = self.document.layers.keys().last().map_or(1, |last| last + 1);
        self.document.layers.insert(node, data);
        node
    }

    fn perform(&mut self, id: &str, params: &Value) -> Result<Value, String> {
        match id {
            "layer.add" => Ok(json!(self.add_layer(DataBag::default()))),
            "app.batch" => self.group("Batch", |app| {
                let steps = params["steps"].as_array().ok_or("a batch names its steps")?;
                steps.iter().try_for_each(|step| app.perform(step["command"].as_str().unwrap_or_default(), &step["params"]).map(drop))?;
                Ok(Value::Null)
            }),
            _ => Err(format!("`{id}` is not a command")),
        }
    }

    fn render_host(&self, effect: &EffectSpec) -> Raster {
        Raster {
            spec: effect.clone(),
            changes: self.document.changes.clone(),
            scene_at_a_time: FAULT != NO_SCENE_AT_A_TIME,
            file_read: FAULT != NO_FILE_READ,
        }
    }
}

impl<const FAULT: u8> UndoGroup for App<FAULT> {
    type Error = String;

    fn group<R>(&mut self, _label: &str, edits: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        let (before, depth) = (self.document.clone(), self.undo.len());
        let done = edits(self);
        if done.is_ok() && FAULT == ONE_UNDO_STEP_PER_COMMAND {
            return done;
        }
        self.undo.truncate(depth);
        if done.is_ok() {
            self.undo.push(before);
        } else if FAULT != KEEPS_HALF_A_FAILED_EDIT {
            self.document = before;
        }
        done
    }
}

struct Session<'a, const FAULT: u8> {
    app: &'a mut App<FAULT>,
    plugin: String,
}

impl<const FAULT: u8> CoreHost for Session<'_, FAULT> {
    fn access(&self, command: &str, params: &Value) -> Access {
        if FAULT == ALLOWS_UNLISTED_COMMANDS && !self.app.table.undecided([command]).is_empty() {
            return Access::Free;
        }
        self.app.table.access(command, params)
    }

    fn command(&mut self, id: &str, params: Value) -> Answer<Value> {
        self.app.perform(id, &params).into()
    }

    fn notify(&mut self, _: &str) {}

    fn pick_file(&mut self, request: &PickFile) -> Answer<Option<PathBuf>> {
        Headless.pick_file(request)
    }

    fn form(&mut self, form: &Form) -> Answer<Option<BTreeMap<String, craft_plugin::Value>>> {
        Headless.form(form)
    }

    fn command_state(&mut self, _: &str, _: bool, _: Option<bool>) -> Result<(), String> {
        Ok(())
    }

    fn panel(&mut self, panel: &str, _: Option<&str>, open: bool) -> Result<(), String> {
        if FAULT == PANELS_NEVER_OPEN {
            return Ok(());
        }
        if open {
            self.app.panels.open(&self.plugin, panel);
        } else if let Some(id) = self.app.panels.named(&format!("plugin.{}.{panel}", self.plugin)).map(|slot| slot.id) {
            self.app.panels.close(id);
        }
        Ok(())
    }

    fn project_closed(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn clipboard(&mut self) -> Result<String, String> {
        Headless.clipboard()
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        Headless.set_clipboard(text)
    }

    fn data(&mut self, plugin: &str, place: Place, key: &str) -> Result<Option<Vec<u8>>, String> {
        let bag = match place {
            Place::Project => Some(&self.app.document.data),
            Place::Layer(node) => self.app.document.layers.get(&node),
            Place::OwnLayer => None,
        };
        Ok(bag.ok_or("no such place")?.get(plugin, key).map(|bytes| bytes.to_vec()))
    }

    fn set_data(&mut self, plugin: &str, place: Place, key: &str, value: Option<Vec<u8>>) -> Result<(), String> {
        let before = self.app.document.clone();
        let bag = match place {
            Place::Project => Some(&mut self.app.document.data),
            Place::Layer(node) => self.app.document.layers.get_mut(&node),
            Place::OwnLayer => None,
        };
        bag.ok_or("no such place")?.set(plugin, key, value.map(Into::into), 0)?;
        self.app.undo.push(before);
        Ok(())
    }

    fn revision(&self) -> u64 {
        self.app.undo.len() as u64
    }
}

impl<const FAULT: u8> DocHost for Session<'_, FAULT> {
    fn schema(&self) -> &Schema {
        &self.app.schema
    }

    fn kind_of(&self, node: NodeRef) -> Option<String> {
        self.app.document.layers.contains_key(&node.0).then(|| motion::LAYER.to_string())
    }

    fn read(&mut self, reads: &[DocRead]) -> Result<Vec<DocInfo>, String> {
        let answer = |read: &DocRead| match read {
            DocRead::Root | DocRead::Active | DocRead::Own | DocRead::Parent { .. } => DocInfo::Node(None),
            DocRead::Children { .. } | DocRead::Find { .. } | DocRead::Selection => DocInfo::Nodes(Vec::new()),
            DocRead::Get { props, .. } => DocInfo::Values(vec![None; props.len().max(1)]),
            DocRead::Keys { .. } => DocInfo::Keys(Vec::new()),
            DocRead::Data { .. } => DocInfo::Data(None),
            DocRead::Catalogue { .. } => DocInfo::Catalogue(Vec::new()),
        };
        Ok(reads.iter().map(answer).collect())
    }

    fn edit(&mut self, edit: &DocEdit) -> Result<Vec<DocMade>, String> {
        self.app.group(&edit.label, |app| {
            let step = |op: &DocOp| match op {
                DocOp::Command { id, params } => app.perform(id, params).map(DocMade::Command),
                other => Err(format!("this app does not do {other:?}")),
            };
            edit.ops.iter().map(step).collect()
        })
    }
}

fn picture() -> Pixels {
    Pixels { width: SIDE, height: SIDE, data: vec![[0.5; 4]; (SIDE * SIDE) as usize] }
}

fn at_a_time() -> Option<ParamsAt> {
    Some(ParamsAt::default())
}

impl<const FAULT: u8> TimeReadsHost for Session<'_, FAULT> {
    fn layer_at(&mut self, _: &str, _: f64) -> Option<Pixels> {
        Some(picture())
    }

    fn source(&mut self, _: f64) -> Option<Pixels> {
        Some(picture())
    }

    fn params_at(&mut self, _: f64) -> Option<ParamsAt> {
        at_a_time()
    }

    fn frame(&mut self, _: &FrameRequest) -> Result<Pixels, String> {
        Ok(picture())
    }

    fn audio(&mut self, _: &AudioRequest) -> Result<Samples, String> {
        Err("this app has no sound".into())
    }
}

impl<const FAULT: u8> CoreCallHost for Session<'_, FAULT> {
    fn doc(&mut self) -> Option<&mut dyn DocHost> {
        Some(self)
    }

    fn time(&mut self) -> Option<&mut dyn TimeReadsHost> {
        Some(self)
    }
}

#[derive(Clone)]
struct Raster {
    spec: EffectSpec,
    changes: BTreeMap<String, u64>,
    scene_at_a_time: bool,
    file_read: bool,
}

impl CoreHost for Raster {
    fn access(&self, command: &str, params: &Value) -> Access {
        Headless.access(command, params)
    }

    fn command(&mut self, id: &str, params: Value) -> Answer<Value> {
        Headless.command(id, params)
    }

    fn notify(&mut self, _: &str) {}

    fn pick_file(&mut self, request: &PickFile) -> Answer<Option<PathBuf>> {
        Headless.pick_file(request)
    }

    fn form(&mut self, form: &Form) -> Answer<Option<BTreeMap<String, craft_plugin::Value>>> {
        Headless.form(form)
    }

    fn command_state(&mut self, command: &str, enabled: bool, checked: Option<bool>) -> Result<(), String> {
        Headless.command_state(command, enabled, checked)
    }

    fn panel(&mut self, panel: &str, instance: Option<&str>, open: bool) -> Result<(), String> {
        Headless.panel(panel, instance, open)
    }

    fn project_closed(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn clipboard(&mut self) -> Result<String, String> {
        Headless.clipboard()
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        Headless.set_clipboard(text)
    }

    fn data(&mut self, plugin: &str, place: Place, key: &str) -> Result<Option<Vec<u8>>, String> {
        Headless.data(plugin, place, key)
    }

    fn set_data(&mut self, plugin: &str, place: Place, key: &str, value: Option<Vec<u8>>) -> Result<(), String> {
        Headless.set_data(plugin, place, key, value)
    }

    fn revision(&self) -> u64 {
        0
    }
}

impl RasterHost for Raster {
    fn effect(&self) -> &EffectSpec {
        &self.spec
    }

    fn layer(&mut self, _: &str) -> Option<Pixels> {
        Some(picture())
    }

    fn file(&mut self, param: &str) -> Result<Vec<u8>, String> {
        match param {
            "table" if self.file_read => Ok(vec![1, 2, 3]),
            _ => Err(format!("no file is chosen for `{param}`")),
        }
    }

    fn masks(&mut self) -> Vec<MaskPath> {
        vec![MaskPath::polyline("m", &[[0.0, 0.0], [3.0, 3.0]], true)]
    }

    fn mask_coverage(&mut self, _: Option<u32>, rows: Option<[u32; 2]>, size: Option<[u32; 2]>) -> Result<Option<Coverage>, String> {
        let [width, height] = size.unwrap_or([SIDE, SIDE]);
        let height = rows.map_or(height, |[_, count]| count);
        Ok(Some(Coverage { width, height, values: vec![1.0; (width * height) as usize] }))
    }

    fn aux(&mut self, channels: &[Channel], rows: Option<[u32; 2]>, size: Option<[u32; 2]>) -> Result<Option<AuxPlanes>, String> {
        let [width, height] = size.unwrap_or([SIDE, SIDE]);
        let height = rows.map_or(height, |[_, count]| count);
        let plane = |channel: &Channel| (channel.clone(), vec![1.0; (width * height) as usize * channel.components()]);
        Ok(Some(AuxPlanes { width, height, planes: channels.iter().map(plane).collect() }))
    }

    fn read_key(&mut self, read: &Read) -> u64 {
        self.changes.get(&format!("{read:?}")).copied().unwrap_or_default()
    }

    fn finish(&mut self, _: &mut [craft_plugin::Pixel]) {}

    fn finish_writes(&self) -> bool {
        false
    }
}

impl TimeReadsHost for Raster {
    fn layer_at(&mut self, _: &str, _: f64) -> Option<Pixels> {
        Some(picture())
    }

    fn source(&mut self, _: f64) -> Option<Pixels> {
        Some(picture())
    }

    fn params_at(&mut self, _: f64) -> Option<ParamsAt> {
        at_a_time()
    }

    fn frame(&mut self, _: &FrameRequest) -> Result<Pixels, String> {
        Err("a render asks for no frames".into())
    }

    fn audio(&mut self, _: &AudioRequest) -> Result<Samples, String> {
        Err("this app has no sound".into())
    }
}

fn camera() -> Scene {
    Scene { camera: Some(Camera::default()), ..Scene::default() }
}

impl SceneHost for Raster {
    fn scene(&mut self) -> Option<Scene> {
        Some(camera())
    }

    fn scene_at(&mut self, _: f64) -> Option<Scene> {
        self.scene_at_a_time.then(camera)
    }

    fn placement(&mut self, _: &str, _: Option<f64>) -> Option<LayerPlacement> {
        Some(LayerPlacement::default())
    }
}

impl RasterCallHost for Raster {
    fn time(&mut self) -> Option<&mut dyn TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn SceneHost> {
        Some(self)
    }
}

fn batch(second: &str) -> Value {
    json!({"steps": [{"command": "layer.add", "params": {}}, {"command": second, "params": {}}]})
}

fn document_edit(second: &str) -> DocEdit {
    let command = |id: &str| DocOp::Command { id: id.into(), params: json!({}) };
    DocEdit { label: "Two Layers".into(), ops: vec![command("layer.add"), command(second)] }
}

impl<const FAULT: u8> Subject for App<FAULT> {
    type Raster = Raster;

    fn open() -> Result<Self, String> {
        let table = AccessTable::from_tsv("layer.add\tedit_document\napp.batch\tedit_document\nscript.run\truns_code\napps.open\topens_apps")?;
        let document = Document { layers: [(1, DataBag::default())].into(), ..Document::default() };
        Ok(App { document, undo: Vec::new(), panels: PanelSlots::default(), table, schema: motion::schema("fake") })
    }

    fn adapter(&self) -> &dyn AppAdapter {
        &Profiles
    }

    fn core(&mut self, plugin: &str) -> Box<dyn CoreCallHost + '_> {
        Box::new(Session { app: self, plugin: plugin.into() })
    }

    fn raster(&mut self, _: &str, effect: &EffectSpec) -> Option<Raster> {
        let mut host = self.render_host(effect);
        if FAULT == RENDER_HOST_DECLARES_MORE {
            host.spec = host.spec.reads_aux([Channel::Depth, Channel::Uv]);
        }
        Some(host)
    }

    fn cache_key(&mut self, effect: &EffectSpec, cx: &RasterCx) -> u64 {
        let mut host = self.render_host(effect);
        if FAULT == CACHE_KEY_IGNORES_READS {
            host.changes.clear();
        }
        craft_plugin_host::cache_key(effect, cx, &mut host)
    }

    fn change(&mut self, read: &Read) -> Result<(), String> {
        self.record();
        *self.document.changes.entry(format!("{read:?}")).or_default() += 1;
        Ok(())
    }

    fn save(&mut self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&self.document).map_err(|error| error.to_string())
    }

    fn load(&mut self, saved: &[u8]) -> Result<(), String> {
        self.document = serde_json::from_slice(saved).map_err(|error| error.to_string())?;
        self.undo.clear();
        Ok(())
    }

    fn undo(&mut self) -> Result<(), String> {
        self.document = self.undo.pop().ok_or("there is nothing to undo")?;
        Ok(())
    }

    fn node(&mut self) -> NodeRef {
        NodeRef(1)
    }

    fn duplicate(&mut self, node: NodeRef) -> Result<NodeRef, String> {
        let mut data = self.document.layers.get(&node.0).ok_or("no such layer")?.clone();
        if FAULT == DUPLICATE_DROPS_DATA {
            data = DataBag::default();
        }
        Ok(NodeRef(self.add_layer(data)))
    }

    fn edits(&mut self) -> Vec<(Edit, Edit)> {
        let command = |second: &str| Edit::Command { id: "app.batch".into(), params: batch(second) };
        vec![(command("layer.add"), command("layer.lose")), (Edit::Doc(document_edit("layer.add")), Edit::Doc(document_edit("layer.lose")))]
    }

    fn refused(&self) -> Vec<(String, Value)> {
        vec![("script.run".into(), json!({})), ("apps.open".into(), json!({}))]
    }

    fn actions(&self, kind: HookKind) -> Vec<String> {
        let named: &[&str] = match kind {
            HookKind::BeforeSave => &["save", "save a copy"],
            HookKind::BeforeExport => &["export"],
            HookKind::AfterOpen => &["open"],
            HookKind::BeforeClose => &["close"],
            HookKind::AfterRender => &["render"],
        };
        named.iter().map(|name| name.to_string()).collect()
    }

    fn act(&mut self, action: &str, path: &Path, ask: &mut dyn FnMut(HookKind, &str, &[String]) -> HookReply) -> Result<(), String> {
        let at = path.to_str().ok_or("the path is not text")?;
        let bytes = self.save()?;
        let write = |to: &str, bytes: &[u8]| fs::write(to, bytes).map_err(|error| error.to_string());
        match action {
            "export" if FAULT == EXPORT_IGNORES_A_VETO => {
                ask(HookKind::BeforeExport, at, &[]);
                write(at, &bytes)
            }
            "export" => Guarded::new(|kind, at: &str| ask(kind, at, &[]), write).export(at, &bytes).map_err(|error| error.to_string()),
            "save" | "save a copy" => {
                Guarded::new(|kind, at: &str| ask(kind, at, &[]), write).save(at, &bytes).map(drop).map_err(|error| error.to_string())
            }
            "open" => {
                self.load(&fs::read(path).map_err(|error| error.to_string())?)?;
                ask(HookKind::AfterOpen, at, &[]);
                Ok(())
            }
            "close" => {
                ask(HookKind::BeforeClose, at, &[]);
                Ok(())
            }
            "render" => {
                Guarded::new(|kind, at: &str| ask(kind, at, &[]), write).export(at, &bytes).map_err(|error| error.to_string())?;
                ask(HookKind::AfterRender, at, &[at.to_string()]);
                Ok(())
            }
            _ => Err(format!("this app has no action `{action}`")),
        }
    }

    fn open_panels(&self) -> Vec<String> {
        self.panels.iter().map(|slot| slot.name()).collect()
    }

    fn context(&mut self) -> Invoke {
        Invoke { scope: Some(NodeRef(100)), selected: vec![NodeRef(1)], time: 1.5, ..Invoke::default() }
    }

    fn run_command(
        &mut self,
        from: Trigger,
        args: Value,
        deliver: &mut dyn FnMut(&mut dyn CoreCallHost, Invoke) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let args = if FAULT == DROPS_THE_ARGS { Value::Null } else { args };
        let invoke = Invoke { from, args, ..self.context() };
        deliver(&mut Session { app: self, plugin: String::new() }, invoke)
    }
}

fn probe() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| conformance::build_probe(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin-host/tests/probe")).unwrap())
}

fn failed<const FAULT: u8>() -> Vec<(Case, String)> {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("conformance-{}-{FAULT}", std::process::id()));
    let failures = conformance::run::<App<FAULT>>(probe(), &scratch);
    fs::remove_dir_all(&scratch).unwrap();
    failures.into_iter().map(|failure| (failure.case, failure.why)).collect()
}

#[test]
fn a_sound_adapter_passes_every_conformance_case() {
    assert_eq!(failed::<SOUND>(), []);
}

#[test]
fn each_conformance_case_fails_on_a_broken_adapter() {
    let broken = [
        (Case::OneUndoStep, failed::<KEEPS_HALF_A_FAILED_EDIT>()),
        (Case::OneUndoStep, failed::<ONE_UNDO_STEP_PER_COMMAND>()),
        (Case::RefusedCommands, failed::<ALLOWS_UNLISTED_COMMANDS>()),
        (Case::PluginData, failed::<DUPLICATE_DROPS_DATA>()),
        (Case::Hooks, failed::<EXPORT_IGNORES_A_VETO>()),
        (Case::DeclaredReads, failed::<RENDER_HOST_DECLARES_MORE>()),
        (Case::DeclaredReads, failed::<CACHE_KEY_IGNORES_READS>()),
        (Case::PanelsAndInvoke, failed::<PANELS_NEVER_OPEN>()),
        (Case::PanelsAndInvoke, failed::<DROPS_THE_ARGS>()),
        (Case::ClaimedProfiles, failed::<NO_SCENE_AT_A_TIME>()),
        (Case::ClaimedProfiles, failed::<NO_FILE_READ>()),
    ];
    for (case, failures) in &broken {
        assert!(matches!(failures.as_slice(), [(only, _)] if only == case), "{case:?}: {failures:?}");
    }
    for case in Case::ALL {
        assert!(broken.iter().any(|(covered, _)| *covered == case), "no broken adapter for {case:?}");
    }
}
