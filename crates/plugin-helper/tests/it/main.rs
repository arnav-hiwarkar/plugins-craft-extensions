#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use craft_plugin::{Call, Layout, RenderCx, native_target};
use craft_plugin_host::{ApprovedBundle, Host, Limits, Plugin, PluginError, Rect, Refusal, Registry};
use serde_json::json;

const FIXTURE: &str = "CRAFT_NATIVE_PROBE_CASE";
const BINARY: &str = env!("CARGO_BIN_EXE_craft-plugin-helper");

struct NoHost;

impl Host for NoHost {}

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

fn native_probe(into: &Path, serial: bool) -> String {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native-probe");
    let target = fixture.join(if serial { "target/serial" } else { "target" });
    std::fs::create_dir_all(&target).unwrap();
    let lock = std::fs::File::create(fixture.join("target").join("probe-build.lock")).unwrap();
    lock.lock().unwrap();
    let success = Command::new(env!("CARGO"))
        .args(["build", "-p", "native-probe", "--quiet", "--manifest-path"])
        .arg(fixture.join("Cargo.toml"))
        .args(serial.then_some(["--features", "serial"]).into_iter().flatten())
        .env("CARGO_TARGET_DIR", &target)
        .env("RUSTC", Path::new(env!("CARGO")).with_file_name("rustc"))
        .status()
        .unwrap();
    assert!(success.success());
    let name = format!("{}native_probe{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    std::fs::copy(target.join("debug").join(&name), into.join(&name)).unwrap();
    name
}

struct Probe {
    plugin: Plugin,
    root: tempfile::TempDir,
    data: PathBuf,
}

impl Probe {
    fn start(work: Duration) -> Self {
        Self::built(work, false)
    }

    fn built(work: Duration, serial: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("bundle");
        std::fs::create_dir(&bundle).unwrap();
        let name = native_probe(&bundle, serial);
        let manifest = json!({
            "id": "test.native-helper", "name": "Native probe", "version": "1.0.0",
            "entry": {"native": {native_target(): name}}, "permissions": ["files.write"]
        });
        std::fs::write(bundle.join("plugin.json"), manifest.to_string()).unwrap();
        std::fs::write(bundle.join("amount"), [3]).unwrap();
        let mut registry = Registry::for_app(&root.path().join("suite"), "effectcraft");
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
        self.plugin.call(&Call::Command { command: command.into() }, None, &mut NoHost)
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
        let cx = RenderCx { size: [64, 64], ..RenderCx::default() };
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
fn native_helper_serves_calls_from_two_threads_at_the_same_time() {
    with_helper("native_helper_serves_calls_from_two_threads_at_the_same_time", || {
        let probe = Probe::start(Duration::from_secs(2));
        let met = std::thread::scope(|scope| {
            let calls = [scope.spawn(|| probe.command("meet")), scope.spawn(|| probe.command("meet"))];
            calls.map(|call| call.join().unwrap())
        });
        assert_eq!(met, [Ok(()), Ok(())]);
    });
}

/// Holds the probe's `hold` command inside its host call until the test lets it go, and cancels a render as soon as
/// the render reports that it is running.
struct Gate<'a> {
    held: &'a std::sync::Barrier,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Host for Gate<'_> {
    fn notify(&mut self, message: &str) {
        match message {
            "hold" => {
                self.held.wait();
                self.held.wait();
            }
            _ => self.cancel.store(true, std::sync::atomic::Ordering::SeqCst),
        }
    }

    fn cancel(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.cancel.clone())
    }
}

#[test]
fn cancelling_a_native_call_leaves_the_calls_beside_it_running() {
    with_helper("cancelling_a_native_call_leaves_the_calls_beside_it_running", || {
        let probe = Probe::start(Duration::from_secs(2));
        let started = probe.pid();
        let held = std::sync::Barrier::new(2);
        let gate = || Gate { held: &held, cancel: Default::default() };
        let cx = RenderCx { size: [8, 8], ..RenderCx::default() };
        let (cancelled, beside) = std::thread::scope(|scope| {
            let beside = scope.spawn(|| probe.plugin.call::<()>(&Call::Command { command: "hold".into() }, None, &mut gate()));
            held.wait();
            let mut pixels = vec![[0.25, 0.5, 0.75, 1.0]; 64];
            let cancelled = probe.plugin.render("announce", &cx, &Layout::pointwise(), None, &mut pixels, gate);
            held.wait();
            (cancelled, beside.join().unwrap())
        });
        assert_eq!(cancelled, Err(PluginError::Cancelled));
        assert_eq!(beside, Ok(()), "the call beside the cancelled one finishes");
        assert_eq!(probe.pid(), started, "the helper keeps running");
        let mut pixels = vec![[0.25, 0.5, 0.75, 1.0]; 64];
        probe.plugin.render("announce", &cx, &Layout::pointwise(), None, &mut pixels, || NoHost).unwrap();
        assert_eq!(pixels, vec![[0.75, 0.5, 0.25, 1.0]; 64], "the drained lane serves the next call");
    });
}

#[test]
fn a_native_library_without_the_concurrency_declaration_gets_one_call_at_a_time() {
    with_helper("a_native_library_without_the_concurrency_declaration_gets_one_call_at_a_time", || {
        let probe = Probe::built(Duration::from_secs(4), true);
        let met = std::thread::scope(|scope| {
            let calls = [scope.spawn(|| probe.command("meet")), scope.spawn(|| probe.command("meet"))];
            calls.map(|call| call.join().unwrap())
        });
        assert_eq!(met.iter().filter(|call| call.is_ok()).count(), 1, "the second call starts only after the first ended alone: {met:?}");
    });
}

/// Kills the helper process the moment a render reports that it is running.
struct Killer(u32);

impl Host for Killer {
    fn notify(&mut self, _: &str) {
        assert!(Command::new("kill").args(["-KILL", &self.0.to_string()]).status().unwrap().success());
    }
}

#[test]
fn a_helper_killed_mid_render_restarts_for_the_next_render_and_keeps_no_shared_memory_of_the_old_one() {
    with_helper("a_helper_killed_mid_render_restarts_for_the_next_render_and_keeps_no_shared_memory_of_the_old_one", || {
        use craft_plugin_helper::shared::Shared;
        let probe = Probe::start(Duration::from_secs(2));
        let cx = RenderCx { size: [8, 8], ..RenderCx::default() };
        let source = vec![[0.25, 0.5, 0.75, 1.0]; 64];
        let mut pixels = source.clone();
        probe.plugin.render("announce", &cx, &Layout::pointwise(), None, &mut pixels, || NoHost).unwrap();
        let mapped = Shared::live();
        assert!(mapped > 0, "the render's pixels went through shared memory");
        let killed = probe.pid();
        let mut pixels = source.clone();
        let crashed = probe.plugin.render("announce", &cx, &Layout::pointwise(), None, &mut pixels, || Killer(killed));
        assert!(matches!(crashed, Err(PluginError::Trap(_))), "{crashed:?}");
        let mut pixels = source.clone();
        probe.plugin.render("announce", &cx, &Layout::pointwise(), None, &mut pixels, || NoHost).unwrap();
        assert_eq!(pixels, vec![[0.75, 0.5, 0.25, 1.0]; 64]);
        assert_ne!(probe.pid(), killed);
        assert_eq!(Shared::live(), mapped, "the killed helper's memory was released, not kept beside the new helper's");
        drop(probe);
        assert_eq!(Shared::live(), 0, "unloading the plugin releases every mapping");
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
        let running = Registry::for_app(&suite, "effectcraft").bundle("test.native-helper").unwrap().dir;
        std::fs::write(source.join("amount"), [1]).unwrap();
        let manifest = std::fs::read_to_string(source.join("plugin.json")).unwrap().replace("1.0.0", "1.0.1");
        std::fs::write(source.join("plugin.json"), manifest).unwrap();
        let newer = Registry::for_app(&suite, "photocraft").install(&source).unwrap();
        Registry::for_app(&suite, "effectcraft").approve(&newer).unwrap();
        assert!(running.is_dir(), "the running helper's lease keeps the folder it loaded");
        assert!(matches!(probe.command("crash"), Err(PluginError::Trap(_))));
        let mut pixels = vec![[0.125, 0.25, 0.5, 1.0]];
        let cx = RenderCx { size: [1, 1], ..RenderCx::default() };
        probe.plugin.render("invert", &cx, &Layout::pointwise(), None, &mut pixels, || NoHost).unwrap();
        assert_eq!(pixels, [[0.625, 0.5, 0.25, 1.0]], "the restarted helper runs the approved files");
        drop(probe.plugin);
        Registry::for_app(&suite, "photocraft").install(&source).unwrap();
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
        let restarted = Registry::for_app(&suite, "effectcraft");
        let bundle = restarted.bundles().pop().unwrap().unwrap();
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

#[test]
fn shared_memory_keeps_its_size_whatever_the_helper_does_with_its_descriptor() {
    let mut shared = craft_plugin_helper::shared::Shared::create(1 << 20).unwrap();
    let handed = std::fs::File::from(shared.fd().try_clone_to_owned().unwrap());
    assert!(handed.set_len(4096).is_err(), "the memory cannot shrink under the app's mapping");
    assert!(handed.set_len(2 << 20).is_err(), "the memory cannot grow");
    let last = shared.len() - 4;
    shared.write(last, &[1, 2, 3, 4]).unwrap();
    let mut back = [0; 4];
    shared.read(last, &mut back).unwrap();
    assert_eq!(back, [1, 2, 3, 4]);
    assert!(shared.read(last + 1, &mut back).is_err(), "reads stay inside the mapping");
    let mut mapped = craft_plugin_helper::shared::Shared::map(handed.into()).unwrap();
    assert_eq!(mapped.len(), shared.len());
    assert_eq!(&mapped.bytes()[last..], [1, 2, 3, 4], "both mappings see the same memory");
}
