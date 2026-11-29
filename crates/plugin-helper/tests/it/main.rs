#![cfg(any(target_os = "linux", target_os = "macos"))]

use craft_plugin::CoreCall;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use craft_plugin::{Call, Layout, RasterCx, native_target};
use craft_plugin_host::{ApprovedBundle, Limits, Plugin, PluginError, Rect, Refusal, Registry};
use serde_json::json;

fn app(id: &str) -> craft_plugin_host::App {
    craft_plugin_host::App::new(id, id, "1.0.0")
}

const FIXTURE: &str = "CRAFT_NATIVE_PROBE_CASE";
const BINARY: &str = env!("CARGO_BIN_EXE_craft-plugin-helper");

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

fn with_helper(case: &str, run: impl FnOnce()) {
    if std::env::var(FIXTURE).as_deref() == Ok(case) {
        run();
        return;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", case, "--nocapture"])
        .env(FIXTURE, case)
        .env("CRAFT_PLUGIN_HELPER", BINARY)
        .output()
        .unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

fn native_probe() -> PathBuf {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native-probe");
    let target = fixture.join("target");
    let success = Command::new(env!("CARGO"))
        .args(["build", "-p", "native-probe", "--quiet", "--manifest-path"])
        .arg(fixture.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target)
        .status()
        .unwrap();
    assert!(success.success());
    target.join("debug").join(format!("{}native_probe{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX))
}

struct Probe {
    plugin: Plugin,
    root: tempfile::TempDir,
    data: PathBuf,
}

impl Probe {
    fn start(work: Duration) -> Self {
        let source = native_probe();
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("bundle");
        std::fs::create_dir(&bundle).unwrap();
        let name = source.file_name().unwrap().to_str().unwrap();
        std::fs::copy(&source, bundle.join(name)).unwrap();
        let manifest = json!({
            "id": "test.native-helper", "name": "Native probe", "version": "1.0.0", "api": 3,
            "entry": {"native": {native_target(): name}}, "permissions": ["files.write"]
        });
        std::fs::write(bundle.join("plugin.json"), manifest.to_string()).unwrap();
        std::fs::write(bundle.join("amount"), [3]).unwrap();
        let mut registry = Registry::for_app(&root.path().join("suite"), &app("effectcraft"));
        let installed = registry.install(&bundle).unwrap();
        registry.approve(&installed).unwrap();
        let data = registry.data_dir(&installed.manifest.id);
        let ApprovedBundle { bundle, digest, grants } = registry.approved(&installed).unwrap();
        let limits = Limits { interactive: Duration::from_secs(2), work };
        let started = Instant::now();
        let plugin = Plugin::open(&bundle, &digest, grants, data.clone(), limits).unwrap();
        eprintln!("native helper spawn plus describe: {:?}", started.elapsed());
        Self { plugin, root, data }
    }

    fn command(&self, command: &str) -> Result<(), PluginError> {
        self.plugin.call(
            &Call::Core(CoreCall::Command { command: command.into(), invoke: Default::default() }),
            None,
            craft_plugin_host::CallHost::Core(&mut NoHost),
        )
    }

    fn pid(&self) -> u32 {
        self.command("pid").unwrap();
        std::fs::read_to_string(self.data.join("pid")).unwrap().parse().unwrap()
    }

    fn check_sandbox(&self) {
        let protected = self.root.path().join("suite/store.json");
        let before = std::fs::read(&protected).unwrap();
        std::fs::write(self.data.join("target"), protected.to_str().unwrap()).unwrap();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        std::fs::write(self.data.join("port"), listener.local_addr().unwrap().port().to_string()).unwrap();
        self.command("sandbox").unwrap();
        assert_eq!(std::fs::read(self.data.join("access")).unwrap(), [0, 0, 0, 0, 1]);
        assert_eq!(std::fs::read(self.data.join("inside")).unwrap(), b"inside");
        assert_eq!(std::fs::read(&protected).unwrap(), before);
        assert!(self.command("proxy").unwrap_err().to_string().contains("that folder belongs to the app"));
    }
}

#[test]
fn native_helper_renders_exact_pixels_and_proxies_host_bulk() {
    with_helper("native_helper_renders_exact_pixels_and_proxies_host_bulk", || {
        let probe = Probe::start(Duration::from_secs(2));
        let original = [0.125, 0.25, 0.5, 1.0];
        let mut pixels = vec![original; 64 * 64];
        let cx = RasterCx { size: [64, 64], ..RasterCx::default() };
        let started = Instant::now();
        let rect = probe.plugin.render("invert", &cx, &Layout::pointwise(), None, &mut pixels, || NoHost).unwrap();
        eprintln!("native helper 64x64 render round-trip: {:?}", started.elapsed());
        assert_eq!(rect, Rect::of_size([64, 64]));
        assert_eq!(pixels, vec![[0.625, 0.5, 0.25, 1.0]; 64 * 64]);
        assert_eq!(probe.plugin.cached("probe-rendered").as_deref(), Some(&b"rendered"[..]));
        assert_ne!(probe.pid(), std::process::id());
    });
}

#[test]
fn native_helper_kills_a_hung_call_and_restarts_for_the_next_call() {
    with_helper("native_helper_kills_a_hung_call_and_restarts_for_the_next_call", || {
        let probe = Probe::start(Duration::from_millis(250));
        let first = probe.pid();
        assert_eq!(probe.command("hang"), Err(PluginError::Trap("the native helper exceeded its time limit".into())));
        #[cfg(target_os = "linux")]
        assert!(!Path::new("/proc").join(first.to_string()).exists());
        assert_ne!(probe.pid(), first);
    });
}

#[test]
fn native_helper_outlives_the_thread_that_started_it() {
    with_helper("native_helper_outlives_the_thread_that_started_it", || {
        let probe = Probe::start(Duration::from_secs(2));
        let started = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    assert!(matches!(probe.command("crash"), Err(PluginError::Trap(_))));
                    probe.pid()
                })
                .join()
                .unwrap()
        });
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(probe.pid(), started, "the helper started on a finished thread keeps serving");
        assert_eq!(probe.plugin.failure(), None);
    });
}

#[test]
fn native_helper_restarts_from_its_leased_digest_folder_after_the_app_moves_to_a_new_version() {
    with_helper("native_helper_restarts_from_its_leased_digest_folder_after_the_app_moves_to_a_new_version", || {
        let probe = Probe::start(Duration::from_secs(2));
        let (source, suite) = (probe.root.path().join("bundle"), probe.root.path().join("suite"));
        let running = Registry::for_app(&suite, &app("effectcraft")).bundle("test.native-helper").unwrap().unwrap().dir;
        std::fs::write(source.join("amount"), [1]).unwrap();
        let manifest = std::fs::read_to_string(source.join("plugin.json")).unwrap().replace("1.0.0", "1.0.1");
        std::fs::write(source.join("plugin.json"), manifest).unwrap();
        let newer = Registry::for_app(&suite, &app("photocraft")).install(&source).unwrap();
        Registry::for_app(&suite, &app("effectcraft")).approve(&newer).unwrap();
        assert!(running.is_dir(), "the running helper's lease keeps the folder it loaded");
        assert!(matches!(probe.command("crash"), Err(PluginError::Trap(_))));
        let mut pixels = vec![[0.125, 0.25, 0.5, 1.0]];
        let cx = RasterCx { size: [1, 1], ..RasterCx::default() };
        probe.plugin.render("invert", &cx, &Layout::pointwise(), None, &mut pixels, || NoHost).unwrap();
        assert_eq!(pixels, [[0.625, 0.5, 0.25, 1.0]], "the restarted helper runs the approved files");
        drop(probe.plugin);
        Registry::for_app(&suite, &app("photocraft")).install(&source).unwrap();
        assert!(!running.exists(), "once unloaded, the old version is collected");
    });
}

#[test]
fn native_helper_quarantines_after_four_crashes() {
    with_helper("native_helper_quarantines_after_four_crashes", || {
        let probe = Probe::start(Duration::from_secs(2));
        let mut pids = BTreeSet::new();
        for _ in 0..4 {
            assert!(pids.insert(probe.pid()));
            assert!(matches!(probe.command("crash"), Err(PluginError::Trap(_))));
        }
        assert!(matches!(probe.command("pid"), Err(PluginError::Refused(Refusal::Quarantined(_)))));
        assert_eq!(probe.plugin.failure().as_deref(), Some("it was turned off because its native helper stopped four times"));
        let suite = probe.root.path().join("suite");
        drop(probe.plugin);
        let restarted = Registry::for_app(&suite, &app("effectcraft"));
        let bundle = restarted.bundles().unwrap().pop().unwrap().unwrap();
        assert!(matches!(
            restarted.approved(&bundle),
            Err(Refusal::Quarantined(reason)) if reason == "its native helper stopped four times"
        ));
    });
}

#[cfg(target_os = "linux")]
#[test]
fn native_helper_linux_denies_network_and_writes_outside_data() {
    with_helper("native_helper_linux_denies_network_and_writes_outside_data", || Probe::start(Duration::from_secs(2)).check_sandbox());
}

#[cfg(target_os = "macos")]
#[test]
fn native_helper_macos_denies_network_and_writes_outside_data() {
    with_helper("native_helper_macos_denies_network_and_writes_outside_data", || Probe::start(Duration::from_secs(2)).check_sandbox());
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
