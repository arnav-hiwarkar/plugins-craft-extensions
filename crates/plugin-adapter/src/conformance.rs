//! The suite an app runs in its own tests to show its adapter keeps the kit's rules. [`run`] drives the app through
//! the kit's probe plugin and answers every rule the app breaks.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use craft_plugin::doc_core::{CatalogueKind, DocEdit, DocRead, NodeRef, PropPath, Seg};
use craft_plugin::{
    AppCap, AudioRequest, Call, Channel, CoreCall, FrameRequest, HookKind, HookReply, Invoke, Layout, ListEvent, PanelReply, ParamRef, Permission,
    Place, RasterCx, Read, TimeCx, Trigger, UiEvent, UiEventKind, UiInput, Widget,
};
use craft_plugin_host::lifecycle::{AppAdapter, caps};
use craft_plugin_host::{Bundle, CallHost, CoreCallHost, EffectSpec, Headless, Limits, Offer, Plugin, RasterCallHost, RasterHost, doc_check};
use serde_json::{Value, json};

const PROBE_ID: &str = "test.conformance";
const UNKNOWN_COMMAND: &str = "conformance.no-such-command";
const PATIENT: Duration = Duration::from_secs(30);
const EVERY_HOOK: [HookKind; 5] = [HookKind::BeforeSave, HookKind::BeforeExport, HookKind::AfterOpen, HookKind::BeforeClose, HookKind::AfterRender];
const WRITER: [Permission; 2] = [Permission::DocumentRead, Permission::DocumentWrite];
const READING_EFFECTS: [&str; 5] = ["read-inputs", "mask-cover", "aux-depth", "scene-camera", "placed"];

/// A change a plugin asks the app to make to its document.
#[derive(Clone, Debug)]
pub enum Edit {
    /// An app command a plugin runs, with its parameters.
    Command {
        /// The command's id, as the app's access table names it.
        id: String,
        /// The parameters the plugin sends.
        params: Value,
    },
    /// An edit through the document protocol.
    Doc(DocEdit),
}

/// The app under test, as the suite drives it. Each case opens its own, over a scratch document it may change.
///
/// The scratch document has a node that holds plugin data and can be duplicated. An app with the raster profile
/// chooses a layer for the effect params `matte` and `other`, a mask of two points or more, a file for the `reads-file` effect's param
/// `table` if it offers file reads, and a camera if it offers the scene.
pub trait Subject: Sized {
    /// The host one render is served with.
    type Raster: RasterCallHost + Clone + Send + Sync;

    /// A fresh app with the scratch document open.
    fn open() -> Result<Self, String>;

    /// The adapter the app hands the kit, which says what profiles it claims.
    fn adapter(&self) -> &dyn AppAdapter;

    /// The host the app serves a command, panel or hook call of plugin `plugin` with.
    fn core(&mut self, plugin: &str) -> Box<dyn CoreCallHost + '_>;

    /// The host the app renders `effect` of plugin `plugin` with, over the document as it is now. `None` without the
    /// raster profile.
    fn raster(&mut self, plugin: &str, effect: &EffectSpec) -> Option<Self::Raster>;

    /// The key the app's own render cache files a frame of `effect` under.
    fn cache_key(&mut self, effect: &EffectSpec, cx: &RasterCx) -> u64;

    /// Changes what `read` reads in the document, as a user's edit would.
    fn change(&mut self, read: &Read) -> Result<(), String>;

    /// The document as the app writes it to a file: the same bytes for the same document.
    fn save(&mut self) -> Result<Vec<u8>, String>;

    /// Opens a document [`Subject::save`] wrote in place of the open one.
    fn load(&mut self, saved: &[u8]) -> Result<(), String>;

    /// Takes back the last undo step.
    fn undo(&mut self) -> Result<(), String>;

    /// A node of the document that holds plugin data.
    fn node(&mut self) -> NodeRef;

    /// Duplicates `node` as the user would, and says what the copy is.
    fn duplicate(&mut self, node: NodeRef) -> Result<NodeRef, String>;

    /// For each way the app takes a plugin's edits, one that changes at least two things and one that changes
    /// something and then fails. An app with the document profile lists a [`Edit::Doc`] pair among them.
    fn edits(&mut self) -> Vec<(Edit, Edit)>;

    /// App commands no plugin may run, each with parameters that would otherwise work.
    fn refused(&self) -> Vec<(String, Value)>;

    /// The names of the app's actions that ask plugins with `kind`: every way the user or a script saves, exports,
    /// opens, closes or finishes a render.
    fn actions(&self, kind: HookKind) -> Vec<String>;

    /// Does the action named `action` on `path`, calling `ask` wherever the app asks its plugins. A save and an export
    /// write `path`.
    fn act(&mut self, action: &str, path: &Path, ask: &mut dyn FnMut(HookKind, &str, &[String]) -> HookReply) -> Result<(), String>;

    /// The names of the open plugin panels, `plugin.<owner>.<panel>`.
    fn open_panels(&self) -> Vec<String>;

    /// Selects something in the document and answers what a command run now receives.
    fn context(&mut self) -> Invoke;

    /// Runs a plugin command as the app does when it is started `from` with automation `args`: the app builds the
    /// [`Invoke`] and hands it, with its host, to `deliver`.
    fn run_command(
        &mut self,
        from: Trigger,
        args: Value,
        deliver: &mut dyn FnMut(&mut dyn CoreCallHost, Invoke) -> Result<Value, String>,
    ) -> Result<Value, String>;
}

/// One rule of the suite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    /// One plugin edit is one undo step, and a failing one leaves the document unchanged.
    OneUndoStep,
    /// Commands the app refuses are refused for plugins.
    RefusedCommands,
    /// Plugin data survives save, load, duplicate and undo.
    PluginData,
    /// Plugins are asked at every point the app has a hook for.
    Hooks,
    /// A render that reads what its effect does not declare is refused, and a declared read changes the cache key.
    DeclaredReads,
    /// Panels open when asked, and commands receive how and on what they were run.
    PanelsAndInvoke,
    /// Every profile the adapter claims answers every call in it.
    ClaimedProfiles,
}

impl Case {
    /// Every case, in the order [`run`] tries them.
    pub const ALL: [Case; 7] =
        [Case::OneUndoStep, Case::RefusedCommands, Case::PluginData, Case::Hooks, Case::DeclaredReads, Case::PanelsAndInvoke, Case::ClaimedProfiles];
}

/// A case the app failed, and the first thing that was wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The rule the app broke.
    pub case: Case,
    /// What the suite saw.
    pub why: String,
}

/// Builds the kit's probe plugin from its source folder, `craft_plugin_host::testing::probe_dir()`, and answers the
/// module [`run`] takes. It needs the `wasm32-unknown-unknown` target.
pub fn build_probe(source: &Path) -> Result<PathBuf, String> {
    let target = source.join("target");
    let status = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["build", "--release", "--quiet", "--target", "wasm32-unknown-unknown", "--manifest-path"])
        .arg(source.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target)
        .status()
        .map_err(|error| format!("cargo did not run: {error}"))?;
    if !status.success() {
        return Err("the probe plugin did not build".into());
    }
    Ok(target.join("wasm32-unknown-unknown/release/probe.wasm"))
}

/// Runs every case against `A` with the probe module `probe`, keeping its files in the empty folder `scratch`. An
/// adapter that keeps the rules answers no failure.
pub fn run<A: Subject>(probe: &Path, scratch: &Path) -> Vec<Failure> {
    let failure = |case: Case| {
        let kit = Kit { wasm: probe, scratch, case };
        let checked = match case {
            Case::OneUndoStep => one_undo_step::<A>(&kit),
            Case::RefusedCommands => refused_commands::<A>(&kit),
            Case::PluginData => plugin_data::<A>(&kit),
            Case::Hooks => hooks::<A>(&kit),
            Case::DeclaredReads => declared_reads::<A>(&kit),
            Case::PanelsAndInvoke => panels_and_invoke::<A>(&kit),
            Case::ClaimedProfiles => claimed_profiles::<A>(&kit),
        };
        checked.err().map(|why| Failure { case, why })
    };
    Case::ALL.into_iter().filter_map(failure).collect()
}

fn ensure(holds: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    holds.then_some(()).ok_or_else(why)
}

fn text(error: impl ToString) -> String {
    error.to_string()
}

struct Kit<'a> {
    wasm: &'a Path,
    scratch: &'a Path,
    case: Case,
}

impl Kit<'_> {
    fn folder(&self) -> PathBuf {
        self.scratch.join(format!("{:?}", self.case))
    }

    fn probe(&self, name: &str, grants: &[Permission]) -> Result<Probe, String> {
        let bundle = self.folder().join(name);
        fs::create_dir_all(&bundle).map_err(text)?;
        fs::copy(self.wasm, bundle.join("probe.wasm")).map_err(|error| format!("{}: {error}", self.wasm.display()))?;
        let manifest = json!({"id": PROBE_ID, "name": "Conformance Probe", "version": "1.0.0", "api": craft_plugin::API,
            "entry": {"wasm": "probe.wasm"}, "permissions": ["document.read", "document.write"]});
        fs::write(bundle.join("plugin.json"), manifest.to_string()).map_err(text)?;
        let opened = Bundle::open(&bundle).map_err(text)?;
        let digest = opened.digest().map_err(text)?;
        let limits = Limits { interactive: PATIENT, work: PATIENT };
        let data = self.scratch.join("data").join(format!("{:?}-{name}", self.case));
        let plugin = Plugin::open(&opened, &digest, grants.iter().copied().collect(), data, limits).map_err(text)?;
        Ok(Probe { plugin, bundle })
    }
}

struct Probe {
    plugin: Plugin,
    bundle: PathBuf,
}

impl Probe {
    fn command<A: Subject>(&self, app: &mut A, command: &str, file: &str, request: Value) -> Result<(), String> {
        fs::write(self.bundle.join(file), request.to_string()).map_err(text)?;
        let mut host = app.core(PROBE_ID);
        self.plugin.run_command(&mut *host, command, Invoke::default()).map(drop).map_err(text)
    }

    fn relay<A: Subject>(&self, app: &mut A, id: &str, params: &Value) -> Result<(), String> {
        self.command(app, "relay", "relay.json", json!({"command": id, "params": params}))
    }

    fn apply<A: Subject>(&self, app: &mut A, edit: &Edit) -> Result<(), String> {
        match edit {
            Edit::Command { id, params } => self.relay(app, id, params),
            Edit::Doc(edit) => {
                let mut host = app.core(PROBE_ID);
                let doc = host.doc().ok_or("the app answers no document")?;
                let checked = doc_check::check_edit(doc.schema(), PROBE_ID, edit, |node| doc.kind_of(node))?;
                doc.edit(&checked).map(drop)
            }
        }
    }

    fn write<A: Subject>(&self, app: &mut A, place: Place, value: &str) -> Result<(), String> {
        let request = json!({"place": place, "key": "kept", "value": value});
        self.command(app, "data", "data.json", request).map_err(|why| format!("the plugin could not write its data to {place:?}: {why}"))
    }

    fn effect(&self, id: &str) -> Result<EffectSpec, String> {
        let found = self.plugin.contributions().effects.iter().find(|spec| spec.id == id);
        found.cloned().ok_or_else(|| format!("the probe has no effect `{id}`"))
    }

    fn render<A: Subject>(&self, app: &mut A, spec: &EffectSpec) -> Result<(), String> {
        let host = app.raster(PROBE_ID, spec).ok_or("the app claims to render and gives no render host")?;
        let cx = frame();
        let mut pixels = vec![[0.0; 4]; cx.size.iter().map(|side| *side as usize).product()];
        self.plugin.render(&spec.id, &cx, &Layout::default(), None, &mut pixels, || host.clone()).map(drop).map_err(text)
    }

    fn panel<A: Subject>(&self, app: &mut A, panel: &str, events: Vec<UiEvent>) -> Result<PanelReply, String> {
        let input = UiInput { events, size: [320.0, 240.0], ..UiInput::default() };
        let call = Call::Core(CoreCall::Panel { panel: panel.into(), input });
        let mut host = app.core(PROBE_ID);
        self.plugin.call(&call, None, CallHost::Core(&mut *host)).map_err(|error| format!("panel `{panel}`: {error}"))
    }
}

fn frame() -> RasterCx {
    let time = TimeCx { time: 1.0, comp_time: 1.0, frame_rate: 25.0, comp_duration: 10.0, ..TimeCx::default() };
    RasterCx { size: [4, 4], layer_size: [4.0, 4.0], scale: 1.0, instance: 1, time: Some(time), ..RasterCx::default() }
}

fn claims(adapter: &dyn AppAdapter, cap: AppCap) -> bool {
    caps(adapter).contains(&cap)
}

fn offered(adapter: &dyn AppAdapter, read: &Read) -> bool {
    let profile: Option<&dyn Offer> = match read.profile() {
        AppCap::Raster => adapter.raster().map(|raster| raster as &dyn Offer),
        AppCap::TimeReads => adapter.time_reads(),
        AppCap::Scene => adapter.scene(),
        AppCap::Doc => adapter.doc(),
        AppCap::MaskDetail => None,
    };
    profile.is_some_and(|profile| profile.offers(read))
}

fn one_undo_step<A: Subject>(kit: &Kit) -> Result<(), String> {
    let mut app = A::open()?;
    let edits = app.edits();
    ensure(!edits.is_empty(), || "the app lists no edit a plugin can make".into())?;
    let through_doc = edits.iter().any(|(good, _)| matches!(good, Edit::Doc(_)));
    ensure(through_doc || !claims(app.adapter(), AppCap::Doc), || "the app claims the document profile and lists no document edit".into())?;
    let probe = kit.probe("writer", &WRITER)?;
    for (good, failing) in &edits {
        if let Edit::Doc(edit) = good {
            ensure(edit.ops.len() >= 2, || format!("`{}` has one step, so it cannot show that its steps undo together", edit.label))?;
        }
        let before = app.save()?;
        probe.apply(&mut app, good).map_err(|why| format!("{good:?} failed: {why}"))?;
        let edited = app.save()?;
        ensure(edited != before, || format!("{good:?} changed nothing in the saved document"))?;
        ensure(probe.apply(&mut app, failing).is_err(), || format!("{failing:?} was to fail and succeeded"))?;
        ensure(app.save()? == edited, || format!("{failing:?} failed and left the document changed"))?;
        app.undo()?;
        ensure(app.save()? == before, || format!("one undo after {good:?} and a failed edit did not take back exactly {good:?}"))?;
    }
    Ok(())
}

fn refused_commands<A: Subject>(kit: &Kit) -> Result<(), String> {
    let mut app = A::open()?;
    let mut refused = app.refused();
    ensure(!refused.is_empty(), || "the app lists no command it refuses plugins".into())?;
    refused.push((UNKNOWN_COMMAND.into(), json!({})));
    let writer = kit.probe("writer", &WRITER)?;
    for (id, params) in &refused {
        let before = app.save()?;
        let answer = writer.relay(&mut app, id, params);
        ensure(answer.as_ref().is_err_and(|why| why.contains("refused")), || format!("`{id}` was not refused: {answer:?}"))?;
        ensure(app.save()? == before, || format!("`{id}` was refused and changed the document"))?;
    }
    let reader = kit.probe("reader", &[Permission::DocumentRead])?;
    for (edit, _) in app.edits() {
        let Edit::Command { id, params } = edit else { continue };
        let before = app.save()?;
        let answer = reader.relay(&mut app, &id, &params);
        ensure(answer.is_err() && app.save()? == before, || format!("a plugin that may only read the document changed it with `{id}`"))?;
    }
    Ok(())
}

fn holds<A: Subject>(app: &mut A, place: Place, wanted: &str, when: &str) -> Result<(), String> {
    let held = app.core(PROBE_ID).data(PROBE_ID, place, "kept")?;
    let held = held.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    ensure(held.as_deref() == Some(wanted), || format!("{when}, {place:?} holds {held:?} where the plugin wrote {wanted:?}"))
}

fn plugin_data<A: Subject>(kit: &Kit) -> Result<(), String> {
    let mut app = A::open()?;
    let probe = kit.probe("writer", &WRITER)?;
    let node = app.node();
    let (project, own) = (Place::Project, Place::Layer(node.0));
    probe.write(&mut app, project, "on the project")?;
    probe.write(&mut app, own, "on the node")?;
    let saved = app.save()?;
    app.load(&saved)?;
    holds(&mut app, project, "on the project", "after a save and a load")?;
    holds(&mut app, own, "on the node", "after a save and a load")?;
    let copy = app.duplicate(node)?;
    ensure(copy != node, || "a duplicate is the node it was made from".into())?;
    let copied = Place::Layer(copy.0);
    holds(&mut app, copied, "on the node", "on a duplicate")?;
    probe.write(&mut app, copied, "on the copy")?;
    holds(&mut app, own, "on the node", "after its duplicate was written to")?;
    app.undo()?;
    holds(&mut app, copied, "on the node", "after undoing a write to the duplicate")?;
    app.undo()?;
    holds(&mut app, own, "on the node", "after undoing the duplication")?;
    probe.write(&mut app, project, "written over")?;
    app.undo()?;
    holds(&mut app, project, "on the project", "after undoing a write")
}

fn hooked<A: Subject>(probe: &Probe, kind: HookKind, action: &str, path: &Path, answered: bool) -> Result<(), String> {
    let mut app = A::open()?;
    if kind == HookKind::AfterOpen {
        fs::write(path, app.save()?).map_err(text)?;
    }
    let (mut asked, mut failed) = (false, None);
    let done = app.act(action, path, &mut |at_kind, at, files| {
        asked |= at_kind == kind && Path::new(at) == path;
        if !answered || at_kind != kind {
            return HookReply::Continue;
        }
        probe.plugin.hook_files(&mut Headless, at_kind, at, files).unwrap_or_else(|error| {
            failed = Some(error.to_string());
            HookReply::Continue
        })
    });
    ensure(asked, || format!("`{action}` did not ask {kind:?} about {}", path.display()))?;
    if let Some(why) = failed {
        return Err(format!("`{action}`: the plugin's {kind:?} hook failed: {why}"));
    }
    match kind {
        HookKind::BeforeExport if answered => ensure(!path.exists(), || format!("`{action}` wrote the file although a plugin vetoed the export")),
        HookKind::BeforeSave | HookKind::BeforeExport => {
            done.map_err(|why| format!("`{action}` failed: {why}"))?;
            ensure(path.exists(), || format!("`{action}` wrote nothing; a save goes ahead, and so does an export no plugin vetoes"))
        }
        _ => done.map_err(|why| format!("`{action}` failed: {why}")),
    }
}

fn hooks<A: Subject>(kit: &Kit) -> Result<(), String> {
    let probe = kit.probe("writer", &WRITER)?;
    for kind in EVERY_HOOK {
        let actions = A::open()?.actions(kind);
        ensure(!actions.is_empty(), || format!("no action of the app asks {kind:?}"))?;
        for (number, action) in actions.iter().enumerate() {
            hooked::<A>(&probe, kind, action, &kit.folder().join(format!("{kind:?}-{number}")), true)?;
            if kind == HookKind::BeforeExport {
                hooked::<A>(&probe, kind, action, &kit.folder().join(format!("{kind:?}-{number}-allowed")), false)?;
            }
        }
    }
    Ok(())
}

fn declared_reads<A: Subject>(kit: &Kit) -> Result<(), String> {
    let mut app = A::open()?;
    if !claims(app.adapter(), AppCap::Raster) {
        return Ok(());
    }
    let probe = kit.probe("writer", &WRITER)?;
    let refused = probe.render(&mut app, &probe.effect("aux-undeclared")?);
    ensure(refused.as_ref().is_err_and(|why| why.contains("must declare")), || {
        format!("a render that reads what its effect does not declare was not refused: {refused:?}")
    })?;
    let mut tried = BTreeSet::new();
    for spec in &probe.plugin.contributions().effects {
        for read in &spec.reads {
            if !offered(app.adapter(), read) || !tried.insert(read.clone()) {
                continue;
            }
            let mut app = A::open()?;
            let cx = frame();
            let key = app.cache_key(spec, &cx);
            ensure(app.cache_key(spec, &cx) == key, || format!("the cache key of `{}` changed when nothing did", spec.id))?;
            app.change(read)?;
            ensure(app.cache_key(spec, &cx) != key, || format!("a change to {read:?}, which `{}` declares, left its cache key as it was", spec.id))?;
        }
    }
    Ok(())
}

fn panels_and_invoke<A: Subject>(kit: &Kit) -> Result<(), String> {
    let mut app = A::open()?;
    let probe = kit.probe("writer", &WRITER)?;
    let counter = probe.panel(&mut app, "counter", Vec::new())?;
    let shown = serde_json::to_string(&counter.widgets).map_err(text)?;
    ensure(shown.contains("0 clicks at speed 0"), || format!("a panel did not open in its initial state: {shown}"))?;
    let files = probe.panel(&mut app, "files", Vec::new())?;
    let list = files.widgets.iter().find_map(|widget| if let Widget::List { id, .. } = widget { Some(*id) } else { None });
    let activate = UiEvent { id: list.ok_or("the probe's files panel drew no list")?, kind: UiEventKind::List(ListEvent::Activate(3)) };
    probe.panel(&mut app, "files", vec![activate])?;
    let inspector = format!("plugin.{PROBE_ID}.inspector");
    ensure(app.open_panels().contains(&inspector), || format!("a plugin asked for `{inspector}` and the app has {:?}", app.open_panels()))?;
    let drawn = probe.panel(&mut app, "inspector", Vec::new())?;
    let button = drawn.widgets.iter().find_map(|widget| if let Widget::Button { id, .. } = widget { Some(*id) } else { None });
    let close = UiEvent { id: button.ok_or("the probe's inspector panel drew no button")?, kind: UiEventKind::Click };
    probe.panel(&mut app, "inspector", vec![close])?;
    ensure(!app.open_panels().contains(&inspector), || format!("a plugin closed `{inspector}` and it is still open"))?;
    commands_receive_their_invoke(&probe, &mut app)
}

fn commands_receive_their_invoke<A: Subject>(probe: &Probe, app: &mut A) -> Result<(), String> {
    let context = app.context();
    ensure(!context.selected.is_empty(), || "the app selected nothing for a command to receive".into())?;
    for from in [Trigger::Menu, Trigger::Shortcut, Trigger::Automation] {
        let args = if from == Trigger::Automation { json!({"conformance": true}) } else { Value::Null };
        let mut received = None;
        app.run_command(from.clone(), args.clone(), &mut |host, invoke| {
            received = Some(invoke.clone());
            probe.plugin.run_command(host, "bump", invoke).map_err(text)
        })
        .map_err(|why| format!("a command run from {from:?} failed: {why}"))?;
        let wanted = Invoke { from, args, ..context.clone() };
        ensure(received.as_ref() == Some(&wanted), || format!("a command was to receive {wanted:?} and received {received:?}"))?;
    }
    Ok(())
}

fn answers<T>(answer: Option<T>, call: &str) -> Result<T, String> {
    answer.ok_or_else(|| format!("the app claims the profile of `{call}` and does not answer it"))
}

fn claimed_profiles<A: Subject>(kit: &Kit) -> Result<(), String> {
    let mut app = A::open()?;
    let probe = kit.probe("writer", &WRITER)?;
    if claims(app.adapter(), AppCap::Raster) {
        raster_calls(&probe, &mut app)?;
    }
    if claims(app.adapter(), AppCap::TimeReads) {
        time_calls(&probe, &mut app)?;
    }
    if claims(app.adapter(), AppCap::Scene) {
        scene_calls(&probe, &mut app)?;
    }
    if claims(app.adapter(), AppCap::Doc) {
        doc_calls(&mut app)?;
    }
    for id in READING_EFFECTS {
        let spec = probe.effect(id)?;
        if spec.reads.iter().all(|read| offered(app.adapter(), read)) && claims(app.adapter(), AppCap::Raster) {
            probe.render(&mut app, &spec).map_err(|why| format!("`{id}` reads only what the app offers and did not render: {why}"))?;
        }
    }
    Ok(())
}

fn raster_calls<A: Subject>(probe: &Probe, app: &mut A) -> Result<(), String> {
    let spec = probe.effect("read-inputs")?;
    let masks = offered(app.adapter(), &Read::Masks);
    let channels = [Channel::Depth, Channel::Normal, Channel::Uv, Channel::ObjectId, Channel::MaterialId, Channel::Coverage, Channel::Background];
    let channels: Vec<Channel> = channels.into_iter().filter(|channel| offered(app.adapter(), &Read::Aux(channel.clone()))).collect();
    let mut host = answers(app.raster(PROBE_ID, &spec), "render")?;
    ensure(host.effect().id == spec.id, || format!("the render host of `{}` says it renders `{}`", spec.id, host.effect().id))?;
    let layer = answers(host.layer("matte"), "layer")?;
    ensure(layer.data.len() == layer.width as usize * layer.height as usize, || "a layer's pixels do not fill its size".into())?;
    if masks {
        ensure(!host.masks().is_empty(), || "the app offers masks and answers none for a layer that has one".into())?;
        answers(host.mask_coverage(None, None, None)?, "mask_coverage")?;
    }
    for channel in channels {
        let found = answers(host.aux(std::slice::from_ref(&channel), None, None)?, "aux")?;
        ensure(found.planes.iter().any(|(held, _)| *held == channel), || format!("the app offers {channel:?} and sent no plane of it"))?;
    }
    let table = ParamRef("table".into());
    if offered(app.adapter(), &Read::File(table.clone())) {
        let mut host = answers(app.raster(PROBE_ID, &probe.effect("reads-file")?), "render")?;
        host.file(&table.0).map_err(|why| format!("the app offers file reads and did not answer one: {why}"))?;
    }
    Ok(())
}

fn time_calls<A: Subject>(probe: &Probe, app: &mut A) -> Result<(), String> {
    let spec = probe.effect("read-inputs")?;
    let frames = offered(app.adapter(), &Read::OtherFrames);
    let history = frames || offered(app.adapter(), &Read::ParamHistory);
    let audio = offered(app.adapter(), &Read::Audio(ParamRef("source".into())));
    if let Some(mut host) = app.raster(PROBE_ID, &spec) {
        let time = answers(host.time(), "time reads in a render")?;
        if frames {
            answers(time.layer_at("matte", 0.0), "layer_at")?;
            answers(time.source(0.0), "source")?;
        }
        if history {
            answers(time.params_at(0.0), "params_at")?;
        }
    }
    let mut host = app.core(PROBE_ID);
    let time = answers(host.time(), "time reads in a command")?;
    time.frame(&FrameRequest { scale: 1.0, ..FrameRequest::default() }).map_err(|why| format!("`frame` was not answered: {why}"))?;
    if audio {
        let request = AudioRequest { duration: 0.1, rate: 8000, ..AudioRequest::default() };
        time.audio(&request).map_err(|why| format!("`audio` was not answered: {why}"))?;
    }
    Ok(())
}

fn scene_calls<A: Subject>(probe: &Probe, app: &mut A) -> Result<(), String> {
    let spec = probe.effect("placed")?;
    let offers_scene = offered(app.adapter(), &Read::Scene);
    let mut host = answers(app.raster(PROBE_ID, &spec), "the scene, which a render reads")?;
    let scene = answers(host.scene(), "the scene")?;
    if offers_scene {
        answers(scene.scene(), "scene")?;
        answers(scene.scene_at(1.0), "scene_at")?;
        answers(scene.placement("other", None), "placement")?;
        answers(scene.placement("other", Some(1.0)), "placement at a time")?;
    }
    Ok(())
}

fn doc_calls<A: Subject>(app: &mut A) -> Result<(), String> {
    let node = app.node();
    let mut host = app.core(PROBE_ID);
    let doc = answers(host.doc(), "the document")?;
    let kind = answers(doc.kind_of(node), "kind_of")?;
    let kinds = [CatalogueKind::Effect, CatalogueKind::Command, CatalogueKind::Preset, CatalogueKind::Transition];
    let mut reads = vec![
        DocRead::Root,
        DocRead::Active,
        DocRead::Own,
        DocRead::Selection,
        DocRead::Children { node },
        DocRead::Parent { node },
        DocRead::Get { node, props: Vec::new(), at: None },
        DocRead::Find { kind: None, under: None, where_: None },
        DocRead::Data { node: Some(node), key: "kept".into() },
        DocRead::Catalogue { kinds: kinds.into() },
    ];
    let keyed = doc.schema().kind(&kind).and_then(|kind| kind.props.iter().find(|prop| prop.animatable));
    if let Some(prop) = keyed.filter(|_| doc.schema().time.is_some()) {
        reads.push(DocRead::Keys { node, prop: PropPath(vec![Seg::Name(prop.name.clone())]) });
    }
    for read in reads {
        let checked = doc_check::check_read(doc.schema(), PROBE_ID, &read, |node| doc.kind_of(node))?;
        let answer = doc.read(std::slice::from_ref(&checked)).map_err(|why| format!("{read:?} was not answered: {why}"))?;
        ensure(matches!(answer.as_slice(), [only] if checked.answered_by(only)), || format!("{read:?} was answered with {answer:?}"))?;
    }
    Ok(())
}
