use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use craft_plugin::{Call, Layout, Pixel, Rect, RenderCx, Value};
use craft_plugin_host::testing::probe_dir;
use craft_plugin_host::{Bundle, Counters, Host, Limits, Plugin, kernels};
use serde_json::{Map, json};

struct NoHost;
impl Host for NoHost {
    fn finish_writes(&self) -> bool {
        false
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
    native: bool,
}

const CASES: &[Case] = &[
    Case { name: "pointwise-1080p", effect: "invert", size: [1920, 1080], threads: 1, params: &[("amount", 1.0)], run: Run::Frame, native: false },
    Case { name: "neighbourhood-bands-1080p", effect: "shift-down", size: [1920, 1080], threads: 4, params: &[], run: Run::Frame, native: false },
    Case {
        name: "host-blur-1080p",
        effect: "host-kernels",
        size: [1920, 1080],
        threads: 1,
        params: &[("kernel", 0.0), ("mode", 0.0)],
        run: Run::Frame,
        native: false,
    },
    Case {
        name: "fused-plan-1080p",
        effect: "host-kernels",
        size: [1920, 1080],
        threads: 1,
        params: &[("kernel", 14.0), ("mode", 0.0)],
        run: Run::Lowered,
        native: false,
    },
    Case {
        name: "sparse-generator-4k",
        effect: "sprite",
        size: [3840, 2160],
        threads: 1,
        params: &[("whole", 0.0), ("drawn", 1.0), ("fails", 0.0)],
        run: Run::Frame,
        native: false,
    },
    Case { name: "host-calls-1000", effect: "host-calls", size: [8, 8], threads: 1, params: &[("calls", 1000.0)], run: Run::Frame, native: false },
    Case { name: "instantiate-cold", effect: "invert", size: [64, 64], threads: 1, params: &[("amount", 1.0)], run: Run::Cold, native: false },
    Case { name: "instantiate-warm", effect: "invert", size: [64, 64], threads: 1, params: &[("amount", 1.0)], run: Run::Warm, native: false },
    Case { name: "plan-passes-1080p", effect: "plan-soften", size: [1920, 1080], threads: 4, params: &[], run: Run::Frame, native: false },
    Case {
        name: "native-pointwise-1080p",
        effect: "invert",
        size: [1920, 1080],
        threads: 1,
        params: &[("amount", 1.0)],
        run: Run::Frame,
        native: true,
    },
    Case {
        name: "native-neighbourhood-bands-1080p",
        effect: "shift-down",
        size: [1920, 1080],
        threads: 4,
        params: &[],
        run: Run::Frame,
        native: true,
    },
    Case { name: "native-plan-passes-1080p", effect: "plan-soften", size: [1920, 1080], threads: 4, params: &[], run: Run::Frame, native: true },
    Case {
        name: "native-host-calls-1000",
        effect: "host-calls",
        size: [8, 8],
        threads: 1,
        params: &[("calls", 1000.0)],
        run: Run::Frame,
        native: true,
    },
];

const TIMED_ROUNDS: usize = 5;

fn probe_wasm() -> PathBuf {
    let manifest = probe_dir().join("Cargo.toml");
    cargo_build(&["--target", "wasm32-unknown-unknown", "--manifest-path", manifest.to_str().unwrap()], &probe_dir().join("target"));
    probe_dir().join("target/wasm32-unknown-unknown/release/probe.wasm")
}

fn cargo_build(args: &[&str], target: &Path) {
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--quiet"])
        .args(args)
        .env("CARGO_TARGET_DIR", target)
        .env("RUSTC", Path::new(env!("CARGO")).with_file_name("rustc"))
        .status()
        .expect("cargo runs");
    assert!(status.success(), "cargo build {args:?} succeeds");
}

fn probe_native() -> PathBuf {
    let manifest = probe_dir().join("Cargo.toml");
    cargo_build(&["--manifest-path", manifest.to_str().unwrap()], &probe_dir().join("target"));
    probe_dir().join("target/release").join(format!("{}probe{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX))
}

fn place_helper() {
    let here = std::env::current_exe().unwrap();
    let target = here.parent().and_then(Path::parent).and_then(Path::parent).expect("the suite runs from <target>/release/examples");
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    cargo_build(&["--locked", "-p", "craft-plugin-helper", "--bin", "craft-plugin-helper", "--manifest-path", workspace.to_str().unwrap()], target);
    std::fs::copy(target.join("release/craft-plugin-helper"), here.with_file_name("craft-plugin-helper")).unwrap();
}

fn bundle(scratch: &Path, name: &str, library: &Path, entry: serde_json::Value) -> PathBuf {
    let dir = scratch.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(library, dir.join(library.file_name().unwrap())).unwrap();
    let manifest = json!({"id": "bench.probe", "name": "Probe", "version": "1.0.0", "entry": entry});
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    dir
}

struct Bundles {
    wasm: PathBuf,
    native: PathBuf,
}

impl Bundles {
    fn build(scratch: &Path) -> Self {
        let wasm = bundle(scratch, "probe", &probe_wasm(), json!({"wasm": "probe.wasm"}));
        place_helper();
        let library = probe_native();
        let name = library.file_name().unwrap().to_str().unwrap().to_string();
        let native = bundle(scratch, "probe-native", &library, json!({"native": {craft_plugin::native_target(): name}}));
        Self { wasm, native }
    }

    fn of(&self, case: &Case) -> &Path {
        if case.native { &self.native } else { &self.wasm }
    }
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
    let mut cx =
        RenderCx { size, scale: 1.0, time: 1.25, frame_rate: 24.0, layer_size: [f64::from(size[0]), f64::from(size[1])], ..Default::default() };
    cx.params = case.params.iter().map(|(id, value)| (id.to_string(), Value::Number(*value))).collect();
    let layout: Layout = plugin.call(&Call::Layout { effect: case.effect.into(), cx: cx.clone() }, None, &mut NoHost).unwrap();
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

fn measure(case: &Case, bundles: &Bundles, scratch: &Path) -> Measured {
    let bundle = bundles.of(case);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(case.threads).build().unwrap();
    pool.install(|| match case.run {
        Run::Frame | Run::Lowered => {
            let plugin = load(bundle, &scratch.join(if case.native { "native/data" } else { "shared/data" }));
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
    for (case, got) in measured.iter().filter(|(case, _)| case.native) {
        let twin = case.name.trim_start_matches("native-");
        match measured.iter().find(|(other, _)| other.name == twin) {
            Some((_, wasm)) if wasm.pixels != got.pixels => {
                failures.push(format!("{}: pixels {} differ from {twin}'s {}", case.name, got.pixels, wasm.pixels))
            }
            Some(_) => {}
            None => failures.push(format!("{}: no sandboxed case {twin} to compare with", case.name)),
        }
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
    let bundles = Bundles::build(scratch.path());
    let chosen: Vec<&str> = args.windows(2).filter(|pair| pair[0] == "--case").map(|pair| pair[1].as_str()).collect();
    let measured: Vec<(&Case, Measured)> = CASES
        .iter()
        .filter(|case| chosen.is_empty() || chosen.contains(&case.name))
        .map(|case| (case, measure(case, &bundles, scratch.path())))
        .collect();
    println!(
        "{:<34} {:>8} {:>10} {:>12} {:>12} {:>9} {:>12} {:>17}",
        "case", "threads", "ms", "to plugin", "from plugin", "messages", "socket", "pixels"
    );
    for (case, got) in &measured {
        let counters = &got.counters;
        println!(
            "{:<34} {:>8} {:>10.3} {:>12} {:>12} {:>9} {:>12} {:>17}",
            case.name,
            case.threads,
            got.ms,
            counters.bytes_to_plugin,
            counters.bytes_from_plugin,
            counters.helper_messages,
            counters.helper_bytes,
            got.pixels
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
