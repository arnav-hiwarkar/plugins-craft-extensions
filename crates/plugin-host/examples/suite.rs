use craft_plugin::RasterCall;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use craft_plugin::{Call, Layout, Pixel, RasterCx, Rect, Value};
use craft_plugin_host::testing::probe_dir;
use craft_plugin_host::{Bundle, Counters, Limits, Plugin, kernels};
use serde_json::{Map, json};

struct NoHost;
impl NoHost {
    fn host_finish_writes(&self) -> bool {
        false
    }
}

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
        self.host_finish_writes()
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

#[derive(Clone, Copy, PartialEq)]
enum Run {
    Frame,
    Lowered,
    Cold,
    Warm,
}

struct Case {
    name: &'static str,
    effect: &'static str,
    size: [u32; 2],
    threads: usize,
    params: &'static [(&'static str, f64)],
    run: Run,
}

const CASES: &[Case] = &[
    Case { name: "pointwise-1080p", effect: "invert", size: [1920, 1080], threads: 1, params: &[("amount", 1.0)], run: Run::Frame },
    Case { name: "neighbourhood-bands-1080p", effect: "shift-down", size: [1920, 1080], threads: 4, params: &[], run: Run::Frame },
    Case {
        name: "host-blur-1080p",
        effect: "host-kernels",
        size: [1920, 1080],
        threads: 1,
        params: &[("kernel", 0.0), ("mode", 0.0)],
        run: Run::Frame,
    },
    Case {
        name: "fused-plan-1080p",
        effect: "host-kernels",
        size: [1920, 1080],
        threads: 1,
        params: &[("kernel", 14.0), ("mode", 0.0)],
        run: Run::Lowered,
    },
    Case {
        name: "sparse-generator-4k",
        effect: "sprite",
        size: [3840, 2160],
        threads: 1,
        params: &[("whole", 0.0), ("drawn", 1.0), ("fails", 0.0)],
        run: Run::Frame,
    },
    Case { name: "host-calls-1000", effect: "host-calls", size: [8, 8], threads: 1, params: &[("calls", 1000.0)], run: Run::Frame },
    Case { name: "instantiate-cold", effect: "invert", size: [64, 64], threads: 1, params: &[("amount", 1.0)], run: Run::Cold },
    Case { name: "instantiate-warm", effect: "invert", size: [64, 64], threads: 1, params: &[("amount", 1.0)], run: Run::Warm },
];

const TIMED_ROUNDS: usize = 5;

fn probe_wasm() -> PathBuf {
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--quiet", "--target", "wasm32-unknown-unknown", "--manifest-path"])
        .arg(probe_dir().join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", probe_dir().join("target"))
        .status()
        .expect("cargo runs");
    assert!(status.success(), "the probe plugin builds");
    probe_dir().join("target/wasm32-unknown-unknown/release/probe.wasm")
}

fn bundle(scratch: &Path, wasm: &Path) -> PathBuf {
    let dir = scratch.join("probe");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(wasm, dir.join("probe.wasm")).unwrap();
    let manifest = json!({"id": "bench.probe", "name": "Probe", "version": "1.0.0", "api": 3, "entry": {"wasm": "probe.wasm"}});
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    dir
}

fn load(bundle: &Path, data: &Path) -> Plugin {
    Plugin::load(&Bundle::open(bundle).unwrap(), Default::default(), data.to_path_buf(), Limits::default()).unwrap()
}

fn source(size: [u32; 2]) -> Vec<Pixel> {
    let (width, height) = (size[0] as usize, size[1] as usize);
    (0..width * height)
        .map(|i| {
            let (x, y) = ((i % width) as f32 / width as f32, (i / width) as f32 / height as f32);
            [x, y, 0.5 * (x + y), 1.0]
        })
        .collect()
}

fn padded(pixels: &[Pixel], size: [u32; 2], padding: [u32; 4]) -> Vec<Pixel> {
    let [left, top, right, bottom] = padding.map(|side| side as usize);
    let width = size[0] as usize;
    let wide = left + width + right;
    let mut out = vec![[0.0; 4]; wide * (top + size[1] as usize + bottom)];
    for (y, row) in pixels.chunks_exact(width).enumerate() {
        let at = (y + top) * wide + left;
        out[at..at + width].copy_from_slice(row);
    }
    out
}

fn frame(plugin: &Plugin, case: &Case) -> (Rect, Vec<Pixel>) {
    let size = case.size;
    let mut cx = RasterCx {
        size,
        scale: 1.0,
        time: Some(craft_plugin::TimeCx { time: 1.25, frame_rate: 24.0, ..Default::default() }),
        layer_size: [f64::from(size[0]), f64::from(size[1])],
        ..Default::default()
    };
    cx.params = case.params.iter().map(|(id, value)| (id.to_string(), Value::Number(*value))).collect();
    let layout: Layout = plugin
        .call(
            &Call::Raster(RasterCall::Layout { effect: case.effect.into(), cx: cx.clone() }),
            None,
            craft_plugin_host::CallHost::Raster(&mut NoHost),
        )
        .unwrap();
    let mut pixels = padded(&source(size), size, layout.padding);
    let [left, top, right, bottom] = layout.padding;
    cx.size = [size[0] + left + right, size[1] + top + bottom];
    cx.offset = [f64::from(left), f64::from(top)];
    match layout.gpu.as_ref().filter(|plan| layout.cpu && plan.runs_on_cpu()) {
        Some(plan) => {
            if case.run == Run::Lowered {
                kernels::lower(plan, cx.size);
            }
            plugin.run_passes(case.effect, &cx, plan, &mut pixels, || NoHost).unwrap();
            (Rect::of_size(cx.size), pixels)
        }
        None => (plugin.render(case.effect, &cx, &layout, None, &mut pixels, || NoHost).unwrap(), pixels),
    }
}

fn digest((drawn, pixels): &(Rect, Vec<Pixel>)) -> String {
    let words = [drawn.left, drawn.top, drawn.right, drawn.bottom].map(|side| side as u32);
    let hash = words
        .into_iter()
        .chain(pixels.iter().flatten().map(|value| value.to_bits()))
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, word| (hash ^ u64::from(word)).wrapping_mul(0x100_0000_01b3));
    format!("{hash:016x}")
}

fn median_ms(mut run: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..TIMED_ROUNDS)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[TIMED_ROUNDS / 2]
}

struct Measured {
    counters: Counters,
    pixels: String,
    ms: f64,
}

fn measure(case: &Case, bundle: &Path, scratch: &Path) -> Measured {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(case.threads).build().unwrap();
    pool.install(|| match case.run {
        Run::Frame | Run::Lowered => {
            let plugin = load(bundle, &scratch.join("shared/data"));
            frame(&plugin, case);
            Counters::reset();
            let pixels = digest(&frame(&plugin, case));
            let counters = Counters::snapshot();
            let ms = median_ms(|| {
                frame(&plugin, case);
            });
            Measured { counters, pixels, ms }
        }
        Run::Cold | Run::Warm => {
            let data = scratch.join("instantiate/data");
            if case.run == Run::Warm {
                drop(load(bundle, &data));
            }
            Counters::reset();
            let start = Instant::now();
            let plugin = load(bundle, &data);
            let pixels = digest(&frame(&plugin, case));
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            Measured { counters: Counters::snapshot(), pixels, ms }
        }
    })
}

fn flat(counters: &Counters) -> BTreeMap<String, u64> {
    let serde_json::Value::Object(fields) = serde_json::to_value(counters).unwrap() else { unreachable!("counters serialise as an object") };
    let mut flat = BTreeMap::new();
    for (name, value) in fields {
        match value {
            serde_json::Value::Object(kinds) => {
                flat.extend(kinds.into_iter().map(|(kind, count)| (format!("{name}.{kind}"), count.as_u64().unwrap_or(0))));
            }
            count => {
                flat.insert(name, count.as_u64().unwrap_or(0));
            }
        }
    }
    flat
}

fn ungated(case: &Case, counter: &str) -> bool {
    case.threads > 1 && counter == "instantiations"
}

fn risen(case: &Case, want: &Counters, got: &Counters) -> Vec<String> {
    let (want, have) = (flat(want), flat(got));
    let mut risen = Vec::new();
    for counter in want.keys().chain(have.keys()).collect::<std::collections::BTreeSet<_>>() {
        let (was, now) = (want.get(counter).copied().unwrap_or(0), have.get(counter).copied().unwrap_or(0));
        if ungated(case, counter) || now == was {
            continue;
        }
        if now > was {
            risen.push(format!("{}: {counter} rose from {was} to {now}", case.name));
        } else {
            println!("{}: {counter} fell from {was} to {now}; lower the baseline to keep the gain", case.name);
        }
    }
    risen
}

fn check(baseline: &serde_json::Value, measured: &[(&Case, Measured)]) -> Vec<String> {
    let empty = Map::new();
    let expected = baseline.get("cases").and_then(serde_json::Value::as_object).unwrap_or(&empty);
    let mut failures: Vec<String> = expected
        .keys()
        .filter(|name| !measured.iter().any(|(case, _)| case.name == name.as_str()))
        .map(|name| format!("{name}: in the baseline but not in the suite; remove it from the baseline"))
        .collect();
    for (case, got) in measured {
        let Some(entry) = expected.get(case.name) else {
            failures.push(format!("{}: not in the baseline; add it with \"pending\": true", case.name));
            continue;
        };
        if entry.get("pending").and_then(serde_json::Value::as_bool) == Some(true) {
            println!("{}: pending in the baseline; measured values are in the printed baseline below", case.name);
            continue;
        }
        if entry.get("pixels").and_then(serde_json::Value::as_str) != Some(got.pixels.as_str()) {
            failures.push(format!("{}: pixels {} differ from the baseline's {}", case.name, got.pixels, entry["pixels"]));
        }
        let want: Counters = serde_json::from_value(entry.get("counters").cloned().unwrap_or_default()).unwrap_or_default();
        failures.extend(risen(case, &want, &got.counters));
    }
    failures
}

fn report(measured: &[(&Case, Measured)]) -> serde_json::Value {
    let cases: Map<String, serde_json::Value> = measured
        .iter()
        .map(|(case, got)| (case.name.to_string(), json!({"threads": case.threads, "pixels": got.pixels, "counters": got.counters})))
        .collect();
    let ms: Map<String, serde_json::Value> = measured.iter().map(|(case, got)| (case.name.to_string(), json!(got.ms))).collect();
    json!({"cases": cases, "ms": ms})
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let option = |name: &str| args.iter().position(|arg| arg == name).and_then(|at| args.get(at + 1)).map(PathBuf::from);
    let scratch = tempfile::tempdir().unwrap();
    let bundle = bundle(scratch.path(), &probe_wasm());
    let measured: Vec<(&Case, Measured)> = CASES.iter().map(|case| (case, measure(case, &bundle, scratch.path()))).collect();
    println!("{:<28} {:>8} {:>10} {:>12} {:>12} {:>17}", "case", "threads", "ms", "to plugin", "from plugin", "pixels");
    for (case, got) in &measured {
        println!(
            "{:<28} {:>8} {:>10.3} {:>12} {:>12} {:>17}",
            case.name, case.threads, got.ms, got.counters.bytes_to_plugin, got.counters.bytes_from_plugin, got.pixels
        );
    }
    let report = report(&measured);
    let text = serde_json::to_string_pretty(&report).unwrap();
    if let Some(path) = option("--json") {
        std::fs::write(&path, format!("{text}\n")).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    }
    let Some(path) = option("--check") else {
        println!("{text}");
        return ExitCode::SUCCESS;
    };
    let baseline: serde_json::Value = std::fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let failures = check(&baseline, &measured);
    println!("measured baseline (copy over {} to accept):\n{text}", path.display());
    if failures.is_empty() {
        println!("bench check passed against {}", path.display());
        return ExitCode::SUCCESS;
    }
    failures.iter().for_each(|failure| eprintln!("bench check failed: {failure}"));
    ExitCode::FAILURE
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
