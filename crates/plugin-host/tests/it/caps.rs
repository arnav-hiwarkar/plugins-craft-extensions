use craft_plugin::{CoreCall, RasterCall};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_plugin::{Cx, Effect, EffectSpec, Frame, HookKind, HookReply, Layout, Param, RasterCx, Value};
use craft_plugin_host::{Limits, Plugin, PluginError};
use serde_json::json;

struct Quiet;
impl craft_plugin_host::CoreHost for Quiet {
    fn revision(&self) -> u64 {
        0
    }

    fn access(&self, _a_command: &str, _a_params: &serde_json::Value) -> craft_plugin_host::Access {
        craft_plugin_host::Access::Refused("commands are not available here".into())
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

impl craft_plugin_host::RasterHost for Quiet {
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

impl craft_plugin_host::TimeReadsHost for Quiet {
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

impl craft_plugin_host::SceneHost for Quiet {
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

impl craft_plugin_host::CoreCallHost for Quiet {
    fn doc(&mut self) -> Option<&mut dyn craft_plugin_host::DocHost> {
        None
    }

    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }
}

impl craft_plugin_host::RasterCallHost for Quiet {
    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn craft_plugin_host::SceneHost> {
        Some(self)
    }
}

fn load(manifest: serde_json::Value, plugin: craft_plugin::Plugin, files: &[(&str, &str)]) -> (tempfile::TempDir, Result<Plugin, PluginError>) {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let manifest = serde_json::from_value(manifest).unwrap();
    let loaded = Plugin::in_process(manifest, plugin, dir.path().into(), dir.path().join("data"), Limits::default());
    (dir, loaded)
}

fn manifest(id: &str) -> serde_json::Value {
    json!({"id": id, "name": "Caps", "version": "1.0.0", "api": 3, "entry": {"wasm": "caps.wasm"}})
}

#[test]
fn a_declared_hook_answers_and_an_undeclared_one_continues_without_a_call() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let plugin = craft_plugin::Plugin::new().hook(HookKind::BeforeExport, |path| {
        ASKED.fetch_add(1, Ordering::SeqCst);
        Ok(if path.ends_with(".gif") { HookReply::Veto { reason: "GIF has no alpha".into() } } else { HookReply::Continue })
    });
    let (_dir, loaded) = load(manifest("test.hooks"), plugin, &[]);
    let plugin = loaded.unwrap();
    assert_eq!(plugin.contributions().hooks, [HookKind::BeforeExport]);
    assert_eq!(plugin.hook(&mut Quiet, HookKind::BeforeExport, "/out/a.gif"), Ok(HookReply::Veto { reason: "GIF has no alpha".into() }));
    assert_eq!(plugin.hook(&mut Quiet, HookKind::BeforeExport, "/out/a.mov"), Ok(HookReply::Continue));
    assert_eq!(ASKED.load(Ordering::SeqCst), 2);
    assert_eq!(plugin.hook(&mut Quiet, HookKind::BeforeSave, "/p.ec"), Ok(HookReply::Continue));
    assert_eq!(ASKED.load(Ordering::SeqCst), 2);
}

#[test]
fn a_failing_hook_is_an_error_the_app_sees() {
    let plugin = craft_plugin::Plugin::new().hook(HookKind::BeforeSave, |_| Err("disk table missing".into()));
    let (_dir, loaded) = load(manifest("test.hookfail"), plugin, &[]);
    let error = loaded.unwrap().hook(&mut Quiet, HookKind::BeforeSave, "/p.ec").unwrap_err();
    assert_eq!(error, PluginError::Failed("disk table missing".into()));
}

static DARKENED: AtomicUsize = AtomicUsize::new(0);

struct Darken;

impl Effect for Darken {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("darken", "Darken", "Test")
            .param(Param::slider("amount", "Amount", 1.0, 0.0..=1.0))
            .identity_when([("amount", Value::Number(0.0))])
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        DARKENED.fetch_add(1, Ordering::SeqCst);
        let keep = 1.0 - cx.f("amount") as f32;
        frame.pixels.iter_mut().for_each(|pixel| pixel[..3].iter_mut().for_each(|c| *c *= keep));
        Ok(())
    }
}

fn darken(plugin: &Plugin, amount: f64) -> (craft_plugin::Rect, Vec<craft_plugin::Pixel>) {
    let cx = RasterCx { params: BTreeMap::from([("amount".to_string(), Value::Number(amount))]), size: [4, 2], scale: 1.0, ..Default::default() };
    let mut pixels = vec![[0.8, 0.6, 0.4, 1.0]; 8];
    let rect = plugin.render("darken", &cx, &Layout::pointwise(), None, &mut pixels, || Quiet).unwrap();
    (rect, pixels)
}

#[test]
fn an_identity_rule_passes_the_input_through_without_calling_the_plugin() {
    let (_dir, loaded) = load(manifest("test.identity"), craft_plugin::Plugin::new().effect(Darken), &[]);
    let plugin = loaded.unwrap();
    let (rect, pixels) = darken(&plugin, 0.0);
    assert_eq!(DARKENED.load(Ordering::SeqCst), 0);
    assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (0, 0, 4, 2));
    assert_eq!(pixels, vec![[0.8, 0.6, 0.4, 1.0]; 8]);
    assert!(plugin.passes_through("darken", &BTreeMap::from([("amount".to_string(), Value::Number(0.0))])));
    assert!(!plugin.passes_through("other", &BTreeMap::from([("amount".to_string(), Value::Number(0.0))])));

    let (_, pixels) = darken(&plugin, 0.5);
    assert!(DARKENED.load(Ordering::SeqCst) > 0);
    assert_eq!(pixels[0], [0.4, 0.3, 0.2, 1.0]);
}

struct Labelled;

impl Effect for Labelled {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("glow", "@glow", "@light").param(Param::slider("amount", "@amount", 1.0, 0.0..=1.0))
    }
}

fn labels(locale: &str, files: &[(&str, &str)], strings: serde_json::Value) -> (Vec<String>, Vec<String>) {
    craft_plugin_host::set_locale(locale);
    let mut manifest = manifest("test.locali");
    manifest["strings"] = strings;
    let (_dir, loaded) = load(manifest, craft_plugin::Plugin::new().effect(Labelled).command("hello", "@hello", || Ok(())), files);
    let plugin = loaded.unwrap();
    let effect = &plugin.contributions().effects[0];
    let shown = vec![effect.name.clone(), effect.category.clone(), effect.params[0].name.clone(), plugin.contributions().commands[0].title.clone()];
    (shown, plugin.logs(0).into_iter().map(|line| line.message).collect())
}

const EN: &str = r#"{"glow": "Glow", "light": "Light", "amount": "Amount", "hello": "Say hello"}"#;
const DE: &str = r#"{"glow": "Leuchten", "amount": "Stärke"}"#;

#[test]
fn localised_labels_use_the_app_locale_then_its_language_then_english_then_the_key() {
    let files = [("strings/en.json", EN), ("strings/de.json", DE)];
    let both = json!({"en": "strings/en.json", "de": "strings/de.json"});
    assert_eq!(labels("de", &files, both.clone()).0, ["Leuchten", "Light", "Stärke", "Say hello"]);
    assert_eq!(labels("de-AT", &files, both.clone()).0, ["Leuchten", "Light", "Stärke", "Say hello"]);
    assert_eq!(labels("fr", &files, both).0, ["Glow", "Light", "Amount", "Say hello"]);
    assert_eq!(labels("de", &files, json!({"de": "strings/de.json"})).0, ["Leuchten", "light", "Stärke", "hello"]);
    let (shown, logs) = labels("en", &[("strings/en.json", "{not json")], json!({"en": "strings/en.json"}));
    assert_eq!(shown, ["glow", "light", "amount", "hello"]);
    assert!(logs.iter().any(|line| line.starts_with("string table `strings/en.json` was not read: ")), "{logs:?}");
}

struct Marked;

impl Effect for Marked {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("marked", "@glow", "@light")
    }

    fn overlay(&self, _cx: &Cx, overlay: &mut craft_plugin::Overlay) {
        overlay.text([0.0, 0.0], "@mark").text([0.0, 1.0], "@ash");
    }
}

#[derive(Default)]
struct Settings {
    answered: Option<String>,
}

impl craft_plugin::Panel for Settings {
    fn ui(&mut self, ui: &mut craft_plugin::Ui) {
        ui.label(&craft_plugin::tr("count", &[&3, &"Ash"]));
        ui.label(&craft_plugin::host::locale());
        if ui.button("@go") {
            let form = craft_plugin::Form::new("@settings").field(Param::choice("mode", "@mode", &[("fast", "@fast"), ("ash", "@ash")], "fast"));
            self.answered = Some(format!("{:?}", craft_plugin::host::form(form)));
        }
    }
}

#[derive(Default)]
struct Forms {
    shown: Vec<craft_plugin::Form>,
}

impl Forms {
    fn host_form(&mut self, form: &craft_plugin::Form) -> Result<Option<BTreeMap<String, Value>>, String> {
        self.shown.push(form.clone());
        Ok(None)
    }
}

impl craft_plugin_host::CoreHost for Forms {
    fn revision(&self) -> u64 {
        0
    }

    fn access(&self, _a_command: &str, _a_params: &serde_json::Value) -> craft_plugin_host::Access {
        craft_plugin_host::Access::Refused("commands are not available here".into())
    }

    fn command(&mut self, _a_id: &str, _a_params: serde_json::Value) -> craft_plugin_host::Answer<serde_json::Value> {
        craft_plugin_host::Answer::Refused("commands are not available here".into())
    }

    fn notify(&mut self, _a_message: &str) {}

    fn pick_file(&mut self, _a_request: &craft_plugin::PickFile) -> craft_plugin_host::Answer<Option<std::path::PathBuf>> {
        craft_plugin_host::Answer::Refused("a file dialog is not available here".into())
    }

    fn form(&mut self, _a_form: &craft_plugin::Form) -> craft_plugin_host::Answer<Option<std::collections::BTreeMap<String, craft_plugin::Value>>> {
        craft_plugin_host::Answer::from(self.host_form(_a_form))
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

impl craft_plugin_host::RasterHost for Forms {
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

impl craft_plugin_host::TimeReadsHost for Forms {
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

impl craft_plugin_host::SceneHost for Forms {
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

impl craft_plugin_host::CoreCallHost for Forms {
    fn doc(&mut self) -> Option<&mut dyn craft_plugin_host::DocHost> {
        None
    }

    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }
}

impl craft_plugin_host::RasterCallHost for Forms {
    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn craft_plugin_host::SceneHost> {
        Some(self)
    }
}

#[test]
fn a_form_shows_its_labels_from_the_plugins_string_table() {
    craft_plugin_host::set_locale("de");
    let mut manifest = manifest("test.localform");
    manifest["strings"] = json!({"de": "strings/de.json"});
    let ask = || {
        let form = craft_plugin::Form::new("@title")
            .field(Param::choice("mode", "@mode", &[("soft", "@soft"), ("hard", "Hard")], "soft"))
            .field(Param::slider("size", "@size", 1.0, 0.0..=2.0));
        craft_plugin::host::form(form).map(drop)
    };
    let table = r#"{"title": "Einstellungen", "mode": "Modus", "soft": "Weich"}"#;
    let (_dir, loaded) = load(manifest, craft_plugin::Plugin::new().command("ask", "Ask", ask), &[("strings/de.json", table)]);
    let mut asked = Forms::default();
    loaded
        .unwrap()
        .call::<()>(
            &craft_plugin::Call::Core(craft_plugin::CoreCall::Command { command: "ask".into(), invoke: Default::default() }),
            None,
            craft_plugin_host::CallHost::Core(&mut asked),
        )
        .unwrap();
    let form = &asked.shown[0];
    assert_eq!(form.title, "Einstellungen");
    assert_eq!(
        [form.fields[0].name.as_str(), form.fields[1].name.as_str()],
        ["Modus", "@size"],
        "a key no table has stays as written, as kit forms do"
    );
    assert!(
        matches!(&form.fields[0].kind, craft_plugin::ParamKind::Choice { options, .. } if options.iter().map(|o| o.label.as_str()).eq(["Weich", "Hard"]))
    );
    assert_eq!([form.fields[0].id.as_str(), form.fields[1].id.as_str()], ["mode", "size"], "ids stay as the plugin wrote them");
}

const MARKED_EN: &str =
    r#"{"go": "Go", "count": "{0} items for {1}", "mark": "Centre", "settings": "Settings", "mode": "Mode", "fast": "Fast", "late": "Too late"}"#;
const MARKED_DE: &str =
    r#"{"go": "Los", "count": "{1}: {0} Dinge", "mark": "Mitte", "settings": "Einstellungen", "mode": "Modus", "fast": "Schnell"}"#;

struct Shown {
    texts: Vec<String>,
    go: u64,
    form: craft_plugin::Form,
    marks: Vec<String>,
    veto: HookReply,
}

fn shown(locale: &str) -> Shown {
    use craft_plugin::{Call, PanelReply, Shape, UiEvent, UiEventKind, UiInput, Widget};
    craft_plugin_host::set_locale(locale);
    let mut manifest = manifest("test.replies");
    manifest["strings"] = json!({"en": "strings/en.json", "de": "strings/de.json"});
    let plugin = craft_plugin::Plugin::new()
        .effect(Marked)
        .panel("settings", "@settings", Settings::default())
        .hook(HookKind::BeforeExport, |_| Ok(HookReply::Veto { reason: "@late".into() }));
    let (_dir, loaded) = load(manifest, plugin, &[("strings/en.json", MARKED_EN), ("strings/de.json", MARKED_DE)]);
    let plugin = loaded.unwrap();
    let mut host = Forms::default();
    let panel = |input: UiInput, host: &mut Forms| -> PanelReply {
        plugin.call(&Call::Core(CoreCall::Panel { panel: "settings".into(), input }), None, craft_plugin_host::CallHost::Core(host)).unwrap()
    };
    let first = panel(UiInput::default(), &mut host);
    let mut texts = Vec::new();
    let mut go = 0;
    for widget in &first.widgets {
        match widget {
            Widget::Label { text, .. } => texts.push(text.clone()),
            Widget::Button { id, text, .. } => {
                go = *id;
                texts.push(text.clone());
            }
            _ => {}
        }
    }
    panel(UiInput { events: vec![UiEvent { id: go, kind: UiEventKind::Click }], ..Default::default() }, &mut host);
    let overlay: craft_plugin::Overlay = plugin
        .call(
            &Call::Raster(RasterCall::Overlay { effect: "marked".into(), cx: RasterCx::default() }),
            None,
            craft_plugin_host::CallHost::Raster(&mut Quiet),
        )
        .unwrap();
    let marks = overlay.marks.iter().filter_map(|mark| if let Shape::Text { text, .. } = &mark.shape { Some(text.clone()) } else { None }).collect();
    let veto = plugin.hook(&mut Quiet, HookKind::BeforeExport, "/out/a.gif").unwrap();
    Shown { texts, go, form: host.shown.pop().expect("the click opened a form"), marks, veto }
}

#[test]
fn a_panel_form_and_overlay_from_the_plugin_show_german_text_under_de() {
    let (en, de) = (shown("en"), shown("de"));
    assert_eq!(en.texts, ["3 items for Ash", "en", "Go"]);
    assert_eq!(de.texts, ["Ash: 3 Dinge", "de", "Los"]);
    assert_eq!(en.go, de.go, "a localised button keeps its id in every language");
    let fields = |form: &craft_plugin::Form| {
        let craft_plugin::ParamKind::Choice { options, .. } = &form.fields[0].kind else { panic!("a choice") };
        (form.title.clone(), form.fields[0].name.clone(), options.iter().map(|o| o.label.clone()).collect::<Vec<_>>())
    };
    assert_eq!(fields(&de.form), ("Einstellungen".into(), "Modus".into(), vec!["Schnell".to_string(), "@ash".into()]));
    assert_eq!(fields(&en.form).0, "Settings");
    assert_eq!(de.marks, ["Mitte", "@ash"]);
    assert_eq!(en.veto, HookReply::Veto { reason: "Too late".into() });
    assert_eq!(de.veto, HookReply::Veto { reason: "Too late".into() }, "a key the locale lacks falls back to English");
}

#[test]
fn host_locale_returns_the_app_locale() {
    assert_eq!(shown("pt-BR").texts[1], "pt-BR");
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
