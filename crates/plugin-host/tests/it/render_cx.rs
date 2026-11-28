use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use craft_plugin::{Cx, Effect, EffectSpec, Frame, Layout, ParamsAt, PixelAspect, Primaries, RasterCx, TimeCx, Transfer, WorkingSpace, host};
use craft_plugin_host::{Access, Limits, Plugin};
use serde_json::json;

#[derive(Clone, Default)]
struct Stage {
    comp_time: Option<f64>,
    cancel: Arc<AtomicBool>,
}

impl Stage {
    fn host_access(&self, _command: &str, _params: &serde_json::Value) -> Access {
        Access::Free
    }

    fn host_command(&mut self, id: &str, _params: serde_json::Value) -> Result<serde_json::Value, String> {
        if id == "call-off" {
            self.cancel.store(true, Ordering::Relaxed);
        }
        Ok(serde_json::Value::Null)
    }

    fn host_params_at(&mut self, layer_time: f64) -> Option<ParamsAt> {
        Some(ParamsAt { comp_time: self.comp_time.map(|per_second| layer_time * per_second), ..ParamsAt::default() })
    }

    fn host_cancel(&self) -> Option<Arc<AtomicBool>> {
        Some(self.cancel.clone())
    }
}

impl craft_plugin_host::CoreHost for Stage {
    fn revision(&self) -> u64 {
        0
    }

    fn access(&self, _a_command: &str, _a_params: &serde_json::Value) -> craft_plugin_host::Access {
        self.host_access(_a_command, _a_params)
    }

    fn command(&mut self, _a_id: &str, _a_params: serde_json::Value) -> craft_plugin_host::Answer<serde_json::Value> {
        craft_plugin_host::Answer::from(self.host_command(_a_id, _a_params))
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
        self.host_cancel()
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

impl craft_plugin_host::RasterHost for Stage {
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

impl craft_plugin_host::TimeReadsHost for Stage {
    fn layer_at(&mut self, _a_param: &str, _a_comp_time: f64) -> Option<craft_plugin_host::Pixels> {
        None
    }

    fn source(&mut self, _a_layer_time: f64) -> Option<craft_plugin_host::Pixels> {
        None
    }

    fn params_at(&mut self, _a_layer_time: f64) -> Option<craft_plugin::ParamsAt> {
        self.host_params_at(_a_layer_time)
    }

    fn frame(&mut self, _a_request: &craft_plugin::FrameRequest) -> Result<craft_plugin_host::Pixels, String> {
        Err("frames are not available here".into())
    }

    fn audio(&mut self, _a_request: &craft_plugin::AudioRequest) -> Result<craft_plugin_host::Samples, String> {
        Err("audio is not available here".into())
    }
}

impl craft_plugin_host::SceneHost for Stage {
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

impl craft_plugin_host::CoreCallHost for Stage {
    fn doc(&mut self) -> Option<&mut dyn craft_plugin_host::DocHost> {
        None
    }

    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }
}

impl craft_plugin_host::RasterCallHost for Stage {
    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn craft_plugin_host::SceneHost> {
        Some(self)
    }
}

struct Later;

impl Effect for Later {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("later", "Later", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        let (now, later) = (cx.time.unwrap_or_default(), cx.at(cx.time.unwrap_or_default().time + 1.0).ok_or("no parameters a second later")?);
        frame.pixels[0] = [now.comp_time as f32, later.time.unwrap_or_default().comp_time as f32, 0.0, 1.0];
        Ok(())
    }
}

static SEEN: Mutex<Vec<bool>> = Mutex::new(Vec::new());

struct Long;

impl Effect for Long {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("long", "Long", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, _frame: &mut Frame) -> craft_plugin::Result<()> {
        let before = cx.cancelled();
        host::command("call-off", json!(null))?;
        let after = cx.cancelled();
        SEEN.lock().map_err(|_| "poisoned")?.extend([before, after]);
        Ok(())
    }
}

fn load(plugin: craft_plugin::Plugin) -> (tempfile::TempDir, Plugin) {
    let dir = tempfile::tempdir().unwrap();
    let manifest =
        serde_json::from_value(json!({"id": "test.render-cx", "name": "Render Cx", "version": "1.0.0", "api": 3, "entry": {"wasm": "cx.wasm"}}))
            .unwrap();
    let plugin = Plugin::in_process(manifest, plugin, dir.path().into(), dir.path().join("data"), Limits::default()).unwrap();
    (dir, plugin)
}

fn comp_times(plugin: &Plugin, host: Stage) -> [f32; 2] {
    let cx = RasterCx { size: [1, 1], scale: 1.0, time: Some(TimeCx { time: 3.0, comp_time: 10.0, ..Default::default() }), ..Default::default() };
    let mut pixels = vec![[0.0; 4]];
    plugin.render("later", &cx, &Layout::pointwise(), None, &mut pixels, || host.clone()).unwrap();
    [pixels[0][0], pixels[0][1]]
}

#[test]
fn cx_at_uses_the_hosts_comp_time_when_given() {
    let (_dir, plugin) = load(craft_plugin::Plugin::new().effect(Later));
    let [now, stretched] = comp_times(&plugin, Stage { comp_time: Some(2.0), ..Stage::default() });
    assert_eq!(stretched, 8.0);
    let [_, unstretched] = comp_times(&plugin, Stage::default());
    assert_eq!(unstretched, now + 1.0);
}

#[test]
fn cancelled_turns_true_after_the_host_cancels() {
    let (_dir, plugin) = load(craft_plugin::Plugin::new().effect(Long));
    let cx = RasterCx { size: [1, 1], scale: 1.0, ..Default::default() };
    let host = Stage::default();
    let _ = plugin.render("long", &cx, &Layout::pointwise(), None, &mut vec![[0.0; 4]], || host.clone());
    assert_eq!(*SEEN.lock().unwrap(), [false, true]);
}

#[test]
fn a_host_without_the_newer_context_fields_reads_defaults() {
    let bare = json!({"params": {}, "time": {"time": 1.0, "comp_time": 1.0, "frame_rate": 24.0}, "scale": 1.0, "layer_size": [4.0, 4.0], "offset": [0.0, 0.0], "size": [4, 4], "instance": 1});
    let cx: RasterCx = serde_json::from_value(bare.clone()).unwrap();
    let time = cx.time.unwrap_or_default();
    assert_eq!(
        (cx.seed, cx.pixel_aspect, cx.space, time.shutter, time.span, time.comp_duration, cx.adjustment),
        (0, PixelAspect(1.0), WorkingSpace::from(false), None, None, 0.0, false)
    );
    assert_eq!(RasterCx::default().pixel_aspect, PixelAspect(1.0));

    let mut wide = bare;
    wide["space"] = json!({"primaries": "p3", "transfer": "srgb"});
    let cx: RasterCx = serde_json::from_value(wide).unwrap();
    let p3 = WorkingSpace { primaries: Primaries::P3, transfer: Transfer::Srgb, hdr_white_nits: None };
    assert_eq!(cx.space, p3);
    assert_eq!(serde_json::from_value::<RasterCx>(serde_json::to_value(&cx).unwrap()).unwrap().space, p3);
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
