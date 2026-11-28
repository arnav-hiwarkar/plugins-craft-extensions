use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::args::Flags;
use crate::{Result, bundle};

const DEFAULT_BRIDGE: u16 = 9877;
const POLL: Duration = Duration::from_secs(1);
const ANSWER_WAIT: Duration = Duration::from_secs(60);
const UNWATCHED: [&str; 4] = ["target", ".git", "frames", "fixtures"];

type Stamps = BTreeMap<PathBuf, (u64, SystemTime)>;

fn source_stamps(dir: &Path) -> Stamps {
    let mut stamps = Stamps::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            if kind.is_dir() {
                if !UNWATCHED.iter().any(|skipped| name == *skipped) {
                    folders.push(entry.path());
                }
            } else if name != "Cargo.lock"
                && let Ok(meta) = entry.metadata()
                && let Ok(modified) = meta.modified()
            {
                stamps.insert(entry.path(), (meta.len(), modified));
            }
        }
    }
    stamps
}

enum Failure {
    NoApp(String),
    Refused(String),
}

/// The app's control bridge: one JSON request and one JSON reply per line.
struct Control {
    port: u16,
    stream: Option<BufReader<TcpStream>>,
    next: u64,
}

impl Control {
    fn execute(&mut self, command: &str, params: Value) -> std::result::Result<Value, Failure> {
        let answered = self.exchange(command, params);
        if matches!(answered, Err(Failure::NoApp(_))) {
            self.stream = None;
        }
        answered
    }

    fn exchange(&mut self, command: &str, params: Value) -> std::result::Result<Value, Failure> {
        let lost = |error: std::io::Error| Failure::NoApp(error.to_string());
        let stream = match &mut self.stream {
            Some(stream) => stream,
            none => {
                let stream = TcpStream::connect(("127.0.0.1", self.port)).map_err(lost)?;
                stream.set_read_timeout(Some(ANSWER_WAIT)).map_err(lost)?;
                none.insert(BufReader::new(stream))
            }
        };
        self.next += 1;
        let request = json!({ "id": self.next, "method": "engine.execute", "params": { "command": command, "params": params } });
        writeln!(stream.get_mut(), "{request}").map_err(lost)?;
        let mut line = String::new();
        if stream.read_line(&mut line).map_err(lost)? == 0 {
            return Err(Failure::NoApp("the app closed the connection".into()));
        }
        let reply: Value = serde_json::from_str(&line).map_err(|error| Failure::Refused(format!("the app sent a line that is not JSON: {error}")))?;
        match reply["ok"].as_bool() {
            Some(true) => Ok(reply["result"].clone()),
            _ => Err(Failure::Refused(reply["error"].as_str().unwrap_or("no reason given").to_string())),
        }
    }
}

struct Built {
    bundle: PathBuf,
    id: String,
    seconds: f64,
}

struct Dev {
    control: Control,
    waiting: Option<Built>,
    told: bool,
    running: Option<String>,
    after: u64,
    load: Option<u64>,
}

impl Dev {
    fn new(port: u16) -> Dev {
        Dev { control: Control { port, stream: None, next: 0 }, waiting: None, told: false, running: None, after: 0, load: None }
    }

    fn rebuild(&mut self, dir: &Path, out: &Path, printed: &mut impl Write) {
        match staged(dir, out) {
            Ok(built) => self.waiting = Some(built),
            Err(error) => {
                let _ = writeln!(printed, "not reloaded: {error}");
            }
        }
    }

    fn reload(&mut self, out: &mut impl Write) {
        if self.waiting.is_none() {
            return;
        }
        self.print_log(out);
        let Some(built) = &self.waiting else { return };
        match self.control.execute("plugin.load", json!({ "path": built.bundle })) {
            Ok(_) => {
                let _ = writeln!(out, "reloaded {}: built in {:.1} s", built.id, built.seconds);
                (self.running, self.told, self.waiting) = (Some(built.id.clone()), false, None);
            }
            Err(Failure::Refused(why)) => {
                let _ = writeln!(out, "the app did not load {}: {why}", built.id);
                self.waiting = None;
            }
            Err(Failure::NoApp(why)) if !self.told => {
                let port = self.control.port;
                let _ = writeln!(out, "waiting for the app on port {port}: {why}. Start the app with `--control {port}`");
                self.told = true;
            }
            Err(Failure::NoApp(_)) => {}
        }
    }

    fn print_log(&mut self, out: &mut impl Write) {
        let Some(id) = &self.running else { return };
        let Ok(page) = self.control.execute("plugin.log", json!({ "id": id, "after": self.after, "load": self.load })) else { return };
        if self.load != page["load"].as_u64() {
            (self.load, self.after) = (page["load"].as_u64(), 0);
        }
        let missed = page["missed"].as_u64().unwrap_or_default();
        if missed > 0 {
            let _ = writeln!(out, "[warn] {missed} log lines were dropped before they were read");
        }
        for line in page["lines"].as_array().into_iter().flatten() {
            self.after = self.after.max(line["seq"].as_u64().unwrap_or_default());
            let _ = writeln!(out, "[{}] {}", line["level"].as_str().unwrap_or("info"), line["message"].as_str().unwrap_or_default());
        }
    }
}

/// Builds `dir` beside the live bundle under `out` and replaces the live one only when the build succeeded.
fn staged(dir: &Path, out: &Path) -> Result<Built> {
    let started = Instant::now();
    let staging = out.join(".staging");
    remove(&staging)?;
    fs::create_dir_all(&staging)?;
    let manifest = bundle::stage(dir, &staging, false)?;
    let live = out.join(&manifest.id);
    remove(&live)?;
    fs::rename(&staging, &live)?;
    Ok(Built { bundle: live, id: manifest.id, seconds: started.elapsed().as_secs_f64() })
}

fn remove(folder: &Path) -> Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {error}", folder.display()).into()),
        _ => Ok(()),
    }
}

pub(crate) fn run(args: &[OsString]) -> Result<()> {
    let flags = Flags::parse(args, &["--bridge"], &[])?;
    let dir = flags.directory.canonicalize().map_err(|error| format!("{}: {error}", flags.directory.display()))?;
    let port = flags.number("--bridge", DEFAULT_BRIDGE)?;
    let out = dir.join("target").join("craft-dev");
    let mut stdout = std::io::stdout();
    writeln!(stdout, "watching {} and loading it into the app on port {port}; Ctrl-C stops", dir.display())?;
    let mut dev = Dev::new(port);
    let mut seen = None;
    loop {
        let stamps = source_stamps(&dir);
        if seen.as_ref() != Some(&stamps) {
            seen = Some(stamps);
            dev.rebuild(&dir, &out, &mut stdout);
        }
        dev.reload(&mut stdout);
        dev.print_log(&mut stdout);
        std::thread::sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::TcpListener;
    use std::path::PathBuf;

    use super::{Built, Dev, source_stamps};

    #[test]
    fn a_renamed_file_is_a_change_and_a_lock_file_or_a_stored_frame_is_not() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "a").unwrap();
        let before = source_stamps(dir.path());
        fs::write(dir.path().join("Cargo.lock"), "version = 4").unwrap();
        fs::create_dir_all(dir.path().join("fixtures/white")).unwrap();
        fs::write(dir.path().join("fixtures/white/actual.png"), "png").unwrap();
        assert_eq!(source_stamps(dir.path()), before);
        fs::rename(dir.path().join("a.txt"), dir.path().join("b.txt")).unwrap();
        assert_ne!(source_stamps(dir.path()), before);
    }

    #[test]
    fn a_failed_build_keeps_the_live_bundle_and_a_missing_app_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        fs::create_dir_all(out.join("test.live")).unwrap();
        fs::write(out.join("test.live/kept"), "running").unwrap();
        let unused = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut dev = Dev::new(unused.local_addr().unwrap().port());
        drop(unused);
        let mut printed = Vec::new();
        dev.rebuild(dir.path(), &out, &mut printed);
        assert!(dev.waiting.is_none());
        assert_eq!(fs::read_to_string(out.join("test.live/kept")).unwrap(), "running");
        dev.waiting = Some(Built { bundle: PathBuf::from("/dist/x"), id: "test.x".into(), seconds: 1.0 });
        dev.reload(&mut printed);
        dev.reload(&mut printed);
        let printed = String::from_utf8(printed).unwrap();
        assert!(printed.starts_with("not reloaded: "), "{printed}");
        assert_eq!(printed.matches("waiting for the app").count(), 1, "{printed}");
        assert!(dev.waiting.is_some());
    }
}
