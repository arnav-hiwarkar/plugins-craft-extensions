use craft_plugin::RasterCall;
use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::path::Path;
use std::time::Instant;

use craft_plugin::{Call, Layout, Pixel, RasterCx, Value, native_target};
use craft_plugin_host::{Bundle, Limits, Plugin};
use serde_json::json;

struct NoHost;
impl craft_plugin_host::CoreHost for NoHost {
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

impl craft_plugin_host::RasterHost for NoHost {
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

impl craft_plugin_host::TimeReadsHost for NoHost {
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

impl craft_plugin_host::SceneHost for NoHost {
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

impl craft_plugin_host::CoreCallHost for NoHost {
    fn doc(&mut self) -> Option<&mut dyn craft_plugin_host::DocHost> {
        None
    }

    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }
}

impl craft_plugin_host::RasterCallHost for NoHost {
    fn time(&mut self) -> Option<&mut dyn craft_plugin_host::TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn craft_plugin_host::SceneHost> {
        Some(self)
    }
}

const EFFECT: &str = "host-calls";
const SIZE: [u32; 2] = [8, 8];

fn plugin(wasm: bool) -> Plugin {
    let dir = std::env::temp_dir().join("craft-host-calls").join(if wasm { "wasm" } else { "native" });
    std::fs::create_dir_all(&dir).unwrap();
    let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/probe/target");
    let (from, file) = match wasm {
        true => (built.join("wasm32-unknown-unknown/release"), "probe.wasm".to_string()),
        false => (built.join("release"), format!("{DLL_PREFIX}probe{DLL_SUFFIX}")),
    };
    let _ = std::fs::remove_file(dir.join(&file));
    std::fs::copy(from.join(&file), dir.join(&file)).unwrap();
    let entry = if wasm { json!({"wasm": file}) } else { json!({"native": {native_target(): file}}) };
    let manifest = json!({"id": "bench.host-calls", "name": "Host Calls", "version": "1.0.0", "api": 3, "entry": entry});
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    Plugin::load(&Bundle::open(&dir).unwrap(), Default::default(), dir.with_extension("data"), Limits::default()).unwrap()
}

fn render_ms(plugin: &Plugin, calls: u64) -> f64 {
    let mut cx = RasterCx {
        size: SIZE,
        scale: 1.0,
        time: Some(craft_plugin::TimeCx { frame_rate: 24.0, ..Default::default() }),
        layer_size: [8.0, 8.0],
        ..Default::default()
    };
    cx.params.insert("calls".into(), Value::Number(calls as f64));
    let layout: Layout = plugin
        .call(&Call::Raster(RasterCall::Layout { effect: EFFECT.into(), cx: cx.clone() }), None, craft_plugin_host::CallHost::Raster(&mut NoHost))
        .unwrap();
    let mut pixels: Vec<Pixel> = vec![[0.5; 4]; 64];
    let start = Instant::now();
    plugin.render(EFFECT, &cx, &layout, None, &mut pixels, || NoHost).unwrap();
    start.elapsed().as_secs_f64() * 1000.0
}

fn minimum(plugin: &Plugin, calls: u64, reps: usize) -> f64 {
    (0..reps).map(|_| render_ms(plugin, calls)).fold(f64::MAX, f64::min)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let reps: usize = args.first().and_then(|a| a.parse().ok()).unwrap_or(30);
    if let [_, mode, calls] = &args[..] {
        let plugin = plugin(mode == "wasm");
        let calls: u64 = calls.parse().unwrap();
        (0..reps).for_each(|_| {
            render_ms(&plugin, calls);
        });
        return;
    }
    println!("one render of the probe's host-calls effect (8x8); `calls` cache_has host calls inside it; minimum of {reps}");
    println!("{:<7} {:>7} {:>11} {:>12} {:>12}", "mode", "calls", "render ms", "ns per call", "net ns/call");
    for (name, wasm) in [("wasm", true), ("native", false)] {
        let plugin = plugin(wasm);
        let base = minimum(&plugin, 0, reps);
        println!("{name:<7} {:>7} {base:>11.4}", 0);
        for calls in [1u64, 100, 10_000] {
            let ms = minimum(&plugin, calls, reps);
            println!("{name:<7} {calls:>7} {ms:>11.4} {:>12.0} {:>12.0}", ms * 1e6 / calls as f64, (ms - base) * 1e6 / calls as f64);
        }
    }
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
