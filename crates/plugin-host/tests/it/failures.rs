use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use craft_plugin::{Cx, Effect, EffectSpec, Frame, Layout, Pixel, RasterCx, host};
use craft_plugin_host::{Access, Limits, Plugin, PluginError};
use serde_json::json;

#[derive(Clone, Default)]
struct Stage {
    runs: Arc<AtomicUsize>,
    called_off: Arc<AtomicBool>,
}

impl Stage {
    fn runs(&self) -> usize {
        self.runs.load(Ordering::Relaxed)
    }
}

impl Stage {
    fn host_access(&self, _command: &str, _params: &serde_json::Value) -> Access {
        Access::Free
    }

    fn host_command(&mut self, _id: &str, _params: serde_json::Value) -> Result<serde_json::Value, String> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        Ok(serde_json::Value::Null)
    }

    fn host_cancel(&self) -> Option<Arc<AtomicBool>> {
        Some(self.called_off.clone())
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
        None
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

struct Dark;

impl Effect for Dark {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("dark", "Dark", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        host::command("ran", json!(null))?;
        if cx.time.unwrap_or_default().time < 1.0 {
            return Err("nothing to draw before the first second".into());
        }
        frame.pixels[0] = [1.0; 4];
        Ok(())
    }
}

fn load() -> (tempfile::TempDir, Plugin) {
    let dir = tempfile::tempdir().unwrap();
    let manifest =
        serde_json::from_value(json!({"id": "test.failures", "name": "Failures", "version": "1.0.0", "api": 3, "entry": {"wasm": "dark.wasm"}}))
            .unwrap();
    let plugin =
        Plugin::in_process(manifest, craft_plugin::Plugin::new().effect(Dark), dir.path().into(), dir.path().join("data"), Limits::default())
            .unwrap();
    (dir, plugin)
}

fn render(plugin: &Plugin, host: &Stage, time: f64, instance: u64, input: f32) -> Result<Vec<Pixel>, PluginError> {
    let cx = RasterCx { size: [1, 1], scale: 1.0, time: Some(craft_plugin::TimeCx { time, ..Default::default() }), instance, ..Default::default() };
    let mut pixels = vec![[input; 4]];
    plugin.render("dark", &cx, &Layout::pointwise(), None, &mut pixels, || host.clone()).map(|_| pixels)
}

#[test]
fn a_failed_render_is_not_retried_until_its_inputs_change() {
    let (_dir, plugin) = load();
    let host = Stage::default();

    let first = render(&plugin, &host, 0.0, 1, 0.0).unwrap_err();
    let once = host.runs();
    assert!(once > 0);
    assert_eq!(render(&plugin, &host, 0.0, 1, 0.0).unwrap_err(), first);
    assert_eq!(host.runs(), once, "the same render is answered without the plugin");

    render(&plugin, &host, 0.0, 1, 0.5).unwrap_err();
    let other_pixels = host.runs();
    assert!(other_pixels > once);
    render(&plugin, &host, 0.5, 1, 0.5).unwrap_err();
    let other_time = host.runs();
    assert!(other_time > other_pixels);
    render(&plugin, &host, 0.5, 2, 0.5).unwrap_err();
    let other_instance = host.runs();
    assert!(other_instance > other_time);
    render(&plugin, &host, 0.5, 1, 0.5).unwrap_err();
    assert_eq!(host.runs(), other_instance, "another instance's failure does not make this one run again");

    assert_eq!(render(&plugin, &host, 2.0, 1, 0.5).unwrap(), [[1.0; 4]]);
    render(&plugin, &host, 0.5, 1, 0.5).unwrap_err();
    assert!(host.runs() > other_instance + 1, "a good render forgets the failure");
}

#[test]
fn a_failing_render_shows_its_error_on_the_effect() {
    let (_dir, plugin) = load();
    let host = Stage::default();
    assert_eq!(plugin.render_error("dark", 7), None);

    let error = render(&plugin, &host, 0.0, 7, 0.0).unwrap_err();
    assert!(error.to_string().contains("before the first second"), "{error}");
    assert_eq!(plugin.render_error("dark", 7), Some(error.to_string()));
    assert_eq!(plugin.render_error("dark", 8), None, "another instance of the effect has none");

    render(&plugin, &host, 2.0, 7, 0.0).unwrap();
    assert_eq!(plugin.render_error("dark", 7), None, "a good render clears it");

    let stopped = Stage::default();
    stopped.called_off.store(true, Ordering::Relaxed);
    assert_eq!(render(&plugin, &stopped, 0.0, 7, 0.0), Err(PluginError::Cancelled));
    assert_eq!(plugin.render_error("dark", 7), None, "a render the app called off is not an error");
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
