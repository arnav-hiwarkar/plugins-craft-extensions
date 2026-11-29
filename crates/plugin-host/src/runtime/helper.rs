use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use craft_plugin::Pixel;
use craft_plugin_helper::launch::{self, Launched};
use craft_plugin_helper::wire::{self, Kind};
use serde::de::DeserializeOwned;

use super::pixels::Pixels;
use super::serve::{self, HostCx};
use crate::cache::BUDGET;
use crate::plugin::{Io, PluginError};
use crate::registry::{Bundle, Refusal, Roots};

const CRASH_LIMIT: u8 = 4;
const QUARANTINED: &str = "its native helper stopped four times";
const CANCELLATION_POLL: Duration = Duration::from_millis(50);
static ZEROS: [u8; 1 << 16] = [0; 1 << 16];

pub(super) struct Helper {
    bundle: Bundle,
    run: Bundle,
    snapshot: Option<PathBuf>,
    data: PathBuf,
    protected: Vec<PathBuf>,
    state: Mutex<State>,
    available: Condvar,
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    crashes: u8,
    owner: Option<ThreadId>,
    task_waiting: bool,
}

impl Helper {
    /// A helper that runs the approved files. A leased registry bundle runs from its digest folder, which
    /// never changes and stays while the lease lives. Any other bundle (a development folder) runs from a
    /// private copy checked once against `digest`, so a restart never picks up later edits.
    pub fn new(bundle: &Bundle, digest: &str, data: &Path, protected: &[PathBuf]) -> Result<Self, PluginError> {
        static SNAPSHOTS: AtomicU64 = AtomicU64::new(0);
        let load = |error: crate::registry::BundleError| PluginError::Load(error.to_string());
        let (run, snapshot) = if bundle.leased() {
            let found = bundle.digest().map_err(load)?;
            if found != digest {
                let why = format!("approved {digest:.12}, found {} {found:.12}", bundle.manifest.version);
                return Err(PluginError::Refused(Refusal::Changed(why)));
            }
            (bundle.clone(), None)
        } else {
            let unique = format!("{}-{}-{}", std::process::id(), SNAPSHOTS.fetch_add(1, Ordering::Relaxed), &digest[..digest.len().min(16)]);
            let into = std::env::temp_dir().join(format!("craft-plugin-{}-{unique}", bundle.manifest.id));
            let copy = bundle.snapshot(&into, digest).map_err(|error| match error {
                crate::registry::BundleError::Refused(_, refusal) => PluginError::Refused(refusal),
                other => load(other),
            })?;
            (copy, Some(into))
        };
        Ok(Self {
            bundle: bundle.clone(),
            run,
            snapshot,
            data: data.to_path_buf(),
            protected: protected.to_vec(),
            state: Mutex::default(),
            available: Condvar::new(),
        })
    }

    /// The folder the helper runs from.
    pub fn dir(&self) -> &Path {
        &self.run.dir
    }

    pub fn failure(&self) -> Option<String> {
        (self.state.lock().ok()?.crashes >= CRASH_LIMIT).then(|| Refusal::Quarantined(QUARANTINED.into()).to_string())
    }

    pub fn call(
        &self,
        request: &[u8],
        pixels: Io<'_>,
        cx: &mut HostCx<'_, '_>,
        budget: Duration,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Result<Vec<u8>, PluginError> {
        let deadline = Instant::now().checked_add(budget).ok_or_else(|| PluginError::Protocol("invalid helper deadline".into()))?;
        let mut lease = self.acquire(cancelled, deadline, cx.on_task_thread)?;
        let result = (|| {
            if lease.process.is_none() {
                let mut process = self.spawn()?;
                let warning = process.ready(deadline, cancelled)?;
                if let Some(warning) = warning {
                    cx.plugin.journal.push(craft_plugin::LogLevel::Warn, warning);
                }
                lease.process = Some(process);
            }
            let process = lease.process.as_mut().ok_or_else(|| PluginError::Trap("the helper is unavailable".into()))?;
            process.exchange(request, pixels, cx, deadline, cancelled, self)
        })();
        if let Err(error) = &result {
            lease.process.take();
            lease.crashed = matches!(error, PluginError::Trap(_));
        }
        result
    }

    fn acquire(&self, cancelled: Option<&dyn Fn() -> bool>, deadline: Instant, on_task_thread: bool) -> Result<Lease<'_>, PluginError> {
        let owner = thread::current().id();
        let mut state = self.state.lock().map_err(|_| stopped())?;
        loop {
            if cancelled.is_some_and(|check| check()) {
                return Err(PluginError::Cancelled);
            }
            if state.crashes >= CRASH_LIMIT {
                return Err(PluginError::Refused(Refusal::Quarantined(QUARANTINED.into())));
            }
            match state.owner {
                None => {
                    state.owner = Some(owner);
                    return Ok(Lease { helper: self, process: state.process.take(), crashed: false });
                }
                Some(active) if active == owner => return Err(PluginError::Failed("the native plugin is already serving this thread".into())),
                Some(_) if state.task_waiting && !on_task_thread => {
                    return Err(PluginError::Failed("the native plugin's task is waiting for the app".into()));
                }
                Some(_) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(PluginError::Failed("the native plugin is busy".into()));
                    }
                    let wait = if cancelled.is_some() { left.min(CANCELLATION_POLL) } else { left };
                    state = self.available.wait_timeout(state, wait).map_err(|_| stopped())?.0;
                }
            }
        }
    }

    fn spawn(&self) -> Result<Process, PluginError> {
        crate::measure::add(|live| &live.helper_spawns, 1);
        let entry = self.run.entry_path().map_err(|error| PluginError::Load(error.to_string()))?;
        let (entry, bundle, data) = paths(&entry, &self.run.dir, &self.data, &self.protected, self.bundle.roots()).map_err(load_error)?;
        let helper = executable()?;
        let (socket, child_socket) = UnixStream::pair().map_err(load_error)?;
        let mut command = sandboxed_command(&helper, &bundle, &data);
        command
            .arg("--craft-plugin-helper")
            .args([&entry, &bundle, &data])
            .arg(std::process::id().to_string())
            .env_clear()
            .current_dir(&data)
            .stdin(Stdio::from(OwnedFd::from(child_socket)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = launch::spawn(command).map_err(|error| PluginError::Load(format!("{}: {error}", helper.display())))?;
        Ok(Process { socket, child })
    }

    fn waiting_for_task_host(&self, waiting: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.task_waiting = waiting;
            self.available.notify_all();
        }
    }
}

fn paths(entry: &Path, bundle: &Path, data: &Path, protected: &[PathBuf], roots: Option<&Roots>) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    std::fs::create_dir_all(data)?;
    let (entry, bundle, data) = (entry.canonicalize()?, bundle.canonicalize()?, data.canonicalize()?);
    if !entry.starts_with(&bundle) || bundle.starts_with(&data) || data.starts_with(&bundle) {
        return Err(wire::invalid("the helper needs a library inside its bundle and a separate data folder"));
    }
    let plugins = roots.map(|roots| serve::canonical_target(&roots.plugins)).transpose()?;
    for protected in protected {
        let protected = serve::canonical_target(protected)?;
        let below = |path: &Path, root: &Path| path != root && path.starts_with(root);
        let kept = |path: &Path| plugins.as_ref().is_some_and(|plugins| *plugins == protected && below(path, plugins));
        let (data_kept, bundle_kept) = (kept(&data), kept(&bundle));
        let overlaps = |path: &Path| path.starts_with(&protected) || protected.starts_with(path);
        if (!data_kept && overlaps(&data)) || (protected != bundle && !bundle_kept && overlaps(&bundle)) {
            return Err(wire::invalid("the native helper's folders overlap a protected app path"));
        }
    }
    Ok((entry, bundle, data))
}

fn executable() -> Result<PathBuf, PluginError> {
    let exe = std::env::current_exe().map_err(load_error)?;
    let path = helper_path(std::env::var_os("CRAFT_PLUGIN_HELPER"), cfg!(feature = "helper-override"), &exe);
    path.canonicalize().map_err(|error| PluginError::Load(format!("{}: {error}", path.display())))
}

/// The helper beside `exe`, unless this build lets `over` name another one.
fn helper_path(over: Option<OsString>, allowed: bool, exe: &Path) -> PathBuf {
    over.filter(|_| allowed).map_or_else(|| exe.with_file_name("craft-plugin-helper"), PathBuf::from)
}

#[cfg(target_os = "linux")]
fn sandboxed_command(helper: &Path, _: &Path, _: &Path) -> Command {
    Command::new(helper)
}

#[cfg(target_os = "macos")]
const PROFILE: &str = r#"
(version 1)
(deny default)
(allow sysctl-read)
(allow file-read* (literal "/"))
(allow process-exec (literal (param "HELPER")))
(allow file-read* file-map-executable (literal (param "HELPER")))
(allow file-read* file-map-executable (subpath "/usr/lib") (subpath "/System/Library") (subpath (param "BUNDLE")))
(allow file-read* file-write* (subpath (param "DATA")))
"#;

#[cfg(target_os = "macos")]
fn sandboxed_command(helper: &Path, bundle: &Path, data: &Path) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command.args(["-p", PROFILE]);
    for (key, path) in [("HELPER=", helper), ("BUNDLE=", bundle), ("DATA=", data)] {
        let mut param = OsString::from(key);
        param.push(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
        command.arg("-D").arg(param);
    }
    command.arg(helper);
    command
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.state.get_mut().unwrap_or_else(PoisonError::into_inner).process.take();
        if let Some(snapshot) = &self.snapshot {
            let _ = std::fs::remove_dir_all(snapshot);
        }
    }
}

struct Lease<'a> {
    helper: &'a Helper,
    process: Option<Process>,
    crashed: bool,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut state = self.helper.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.owner = None;
        state.task_waiting = false;
        if self.crashed {
            state.crashes += 1;
            if state.crashes == CRASH_LIMIT
                && let Err(error) = self.helper.bundle.quarantine(QUARANTINED)
            {
                log::error!("could not quarantine plugin {}: {error}", self.helper.bundle.manifest.id);
            }
        }
        if !thread::panicking() {
            state.process = self.process.take();
        }
        self.helper.available.notify_all();
    }
}

struct Process {
    socket: UnixStream,
    child: Launched,
}

impl Process {
    fn ready(&mut self, deadline: Instant, cancelled: Option<&dyn Fn() -> bool>) -> Result<Option<String>, PluginError> {
        let mut socket = Timed { socket: &self.socket, deadline, cancelled };
        let header = wire::read_header(&mut socket).map_err(call_error)?;
        if header.bulk != 0 {
            return Err(call_error(wire::invalid("unexpected startup data")));
        }
        let body = wire::read_bytes(&mut socket, header.json).map_err(call_error)?;
        match header.kind {
            Kind::Ready => decode(&body),
            Kind::LoadError => Err(PluginError::Load(decode(&body)?)),
            _ => Err(call_error(wire::invalid("expected a helper startup reply"))),
        }
    }

    fn exchange(
        &mut self,
        request: &[u8],
        pixels: Io<'_>,
        cx: &mut HostCx<'_, '_>,
        deadline: Instant,
        cancelled: Option<&dyn Fn() -> bool>,
        helper: &Helper,
    ) -> Result<Vec<u8>, PluginError> {
        let mut socket = Timed { socket: &self.socket, deadline, cancelled };
        let mut pixels = Pixels::from(pixels);
        let (parts, blank) = pixels.parts(true);
        let zeros = (0..blank).step_by(ZEROS.len()).map(|at| &ZEROS[..(blank - at).min(ZEROS.len())]);
        let payload: Vec<&[u8]> = parts.map(bytemuck::cast_slice::<Pixel, u8>).into_iter().chain(zeros).collect();
        let result: usize = payload.iter().map(|part| part.len()).sum();
        wire::write_message(&mut socket, Kind::Call, request, &payload).map_err(call_error)?;
        loop {
            let header = wire::read_header(&mut socket).map_err(call_error)?;
            match header.kind {
                Kind::Reply if header.bulk == result => {
                    let reply = wire::read_bytes(&mut socket, header.json).map_err(call_error)?;
                    receive_pixels(&mut socket, result, pixels.written(&reply)).map_err(call_error)?;
                    return Ok(reply);
                }
                Kind::HostCall if header.bulk <= BUDGET => Self::answer_host(&mut socket, header, cx, helper).map_err(call_error)?,
                _ => return Err(call_error(wire::invalid("unexpected reply from the native helper"))),
            }
        }
    }

    fn answer_host(socket: &mut Timed<'_>, header: wire::Header, cx: &mut HostCx<'_, '_>, helper: &Helper) -> io::Result<()> {
        let request = wire::read_bytes(&mut *socket, header.json)?;
        let (reply, bulk) = match serve::refuse_oversized(&request, header.bulk) {
            Some(refusal) => {
                discard(socket, header.bulk)?;
                refusal
            }
            None => {
                let bulk = wire::read_bytes(&mut *socket, header.bulk)?;
                helper.waiting_for_task_host(cx.on_task_thread);
                cx.deadline = Some(socket.deadline);
                let answer = serve::guarded(cx, &request, &bulk);
                helper.waiting_for_task_host(false);
                socket.deadline =
                    socket.deadline.checked_add(std::mem::take(&mut cx.paused)).ok_or_else(|| wire::invalid("invalid helper deadline"))?;
                answer
            }
        };
        wire::write_message(socket, Kind::HostReply, &reply, &[bulk.bytes()])
    }

    fn kill(&mut self) {
        self.child.kill();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}

fn receive_pixels(socket: &mut impl Read, total: usize, written: Option<(usize, &mut [Pixel])>) -> io::Result<()> {
    let Some((first, output)) = written else { return discard(socket, total) };
    let start = first * size_of::<Pixel>();
    let output = bytemuck::cast_slice_mut(output);
    let tail = total.checked_sub(start + output.len()).ok_or_else(|| wire::invalid("the helper's reply is missing pixels"))?;
    discard(socket, start)?;
    let staged = wire::read_bytes(&mut *socket, output.len())?;
    discard(socket, tail)?;
    output.copy_from_slice(&staged);
    Ok(())
}

fn discard(socket: &mut impl Read, len: usize) -> io::Result<()> {
    if io::copy(&mut socket.take(len as u64), &mut io::sink())? != len as u64 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

struct Timed<'a> {
    socket: &'a UnixStream,
    deadline: Instant,
    cancelled: Option<&'a dyn Fn() -> bool>,
}

impl Timed<'_> {
    fn attempt<T>(&self, mut op: impl FnMut(&UnixStream, Duration) -> io::Result<T>) -> io::Result<T> {
        loop {
            if self.cancelled.is_some_and(|check| check()) {
                return Err(io::Error::other(Cancelled));
            }
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let timeout = if self.cancelled.is_some() { left.min(CANCELLATION_POLL) } else { left };
            match op(self.socket, timeout) {
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => {}
                result => return result,
            }
        }
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.attempt(|mut socket, timeout| {
            socket.set_read_timeout(Some(timeout))?;
            socket.read(bytes)
        })
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.attempt(|mut socket, timeout| {
            socket.set_write_timeout(Some(timeout))?;
            socket.write(bytes)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("the native plugin call was cancelled")]
struct Cancelled;

fn call_error(error: io::Error) -> PluginError {
    if error.get_ref().is_some_and(|error| error.is::<Cancelled>()) {
        PluginError::Cancelled
    } else if error.kind() == io::ErrorKind::TimedOut {
        PluginError::Trap("the native helper exceeded its time limit".into())
    } else {
        PluginError::Trap(format!("the native helper disconnected: {error}"))
    }
}

fn load_error(error: io::Error) -> PluginError {
    PluginError::Load(error.to_string())
}

fn stopped() -> PluginError {
    PluginError::Trap("the native helper state is unavailable".into())
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, PluginError> {
    serde_json::from_slice(bytes).map_err(|_| call_error(wire::invalid("malformed helper startup reply")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_build_ignores_the_helper_override() {
        let exe = Path::new("/opt/app/editor");
        let set = || Some(OsString::from("/tmp/another-helper"));
        let beside = Path::new("/opt/app/craft-plugin-helper");
        assert_eq!(helper_path(set(), false, exe), beside);
        assert_eq!(helper_path(set(), true, exe), Path::new("/tmp/another-helper"));
        assert_eq!(helper_path(None, true, exe), beside);
    }

    #[test]
    fn only_the_designated_roots_may_hold_the_helper_folders() {
        let suite = tempfile::tempdir().unwrap();
        let (plugins, apps) = (suite.path().join("plugins"), suite.path().join("apps"));
        let roots = Roots { plugins: plugins.clone() };
        let bundle = plugins.join("glow").join("ab".repeat(32));
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("glow.so"), b"").unwrap();
        let entry = bundle.join("glow.so");
        let data = plugins.join(".data/glow");
        let protected = [plugins.clone(), apps.clone()];
        assert!(paths(&entry, &bundle, &data, &protected, Some(&roots)).is_ok());
        let refused = "the native helper's folders overlap a protected app path";
        assert_eq!(paths(&entry, &bundle, &data, &protected, None).unwrap_err().to_string(), refused);
        let ancestor = paths(&entry, &bundle, &data, &[suite.path().to_path_buf()], Some(&roots)).unwrap_err();
        assert_eq!(ancestor.to_string(), refused);
        let in_apps = paths(&entry, &bundle, &apps.join("effectcraft/data"), &protected, Some(&roots)).unwrap_err();
        assert_eq!(in_apps.to_string(), refused);
        let elsewhere = apps.join("effectcraft/glow");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("glow.so"), b"").unwrap();
        let outside = paths(&elsewhere.join("glow.so"), &elsewhere, &data, &protected, Some(&roots)).unwrap_err();
        assert_eq!(outside.to_string(), refused);
    }
}
