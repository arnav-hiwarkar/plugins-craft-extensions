use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use craft_plugin::Pixel;
use craft_plugin_helper::launch::{self, Launched};
use craft_plugin_helper::shared::Shared;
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
const MAX_LANES: usize = 16;
const SOCKET_BUFFER: usize = 4 << 20;
const SHARED_STEP: usize = 4 << 20;
const SHARED_BUDGET: usize = 2 << 30;

pub(super) struct Helper {
    bundle: Bundle,
    run: Bundle,
    snapshot: Option<PathBuf>,
    data: PathBuf,
    protected: Vec<PathBuf>,
    life: Arc<Life>,
}

#[derive(Default)]
struct Life {
    state: Mutex<State>,
    available: Condvar,
    mapped: Arc<AtomicUsize>,
}

/// A lane's shared memory, counted against its helper's [`SHARED_BUDGET`] while it lives.
struct Region {
    shared: Shared,
    mapped: Arc<AtomicUsize>,
}

impl Region {
    fn new(len: usize, mapped: &Arc<AtomicUsize>) -> Option<Self> {
        mapped.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| used.checked_add(len).filter(|&used| used <= SHARED_BUDGET)).ok()?;
        match Shared::create(len) {
            Ok(shared) => Some(Self { shared, mapped: Arc::clone(mapped) }),
            Err(_) => {
                mapped.fetch_sub(len, Ordering::SeqCst);
                None
            }
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        self.mapped.fetch_sub(self.shared.len(), Ordering::SeqCst);
    }
}

/// Where the helper process is in its life. Each start has its own generation: only the call that began a start
/// can finish or abandon it, and a lane of an earlier process is never handed out again.
#[derive(Default)]
enum Process {
    #[default]
    Stopped,
    Starting(u64),
    Running {
        _child: Launched,
        generation: u64,
        lanes: usize,
    },
}

/// One helper process serves up to [`MAX_LANES`] calls at once, each on its own socket (lane), so the bands of a
/// render run in parallel as they do in sandboxed plugins.
#[derive(Default)]
struct State {
    process: Process,
    starts: u64,
    free: Vec<Lane>,
    busy: Vec<ThreadId>,
    hung: Option<u64>,
    task_waiting: usize,
    crashes: u8,
}

impl State {
    fn running(&self) -> Option<u64> {
        match self.process {
            Process::Running { generation, .. } => Some(generation),
            _ => None,
        }
    }

    fn begin_start(&mut self) -> u64 {
        self.starts += 1;
        self.process = Process::Starting(self.starts);
        self.starts
    }

    fn abandon_start(&mut self, start: u64) {
        if matches!(self.process, Process::Starting(starting) if starting == start) {
            self.process = Process::Stopped;
        }
    }

    fn publish(&mut self, start: u64, child: Launched, lanes: Lanes) -> Option<Lane> {
        if !matches!(self.process, Process::Starting(starting) if starting == start) {
            return None;
        }
        let count = lanes.len();
        let mut lanes = lanes.into_iter().map(|socket| Lane { socket, shared: None, generation: start });
        let first = lanes.next()?;
        self.free = lanes.collect();
        self.process = Process::Running { _child: child, generation: start, lanes: count };
        Some(first)
    }

    fn stop(&mut self, generation: u64) {
        if self.running() == Some(generation) {
            self.process = Process::Stopped;
            self.free.clear();
        }
    }

    fn lose_lane(&mut self, generation: u64) {
        if let Process::Running { generation: running, lanes, .. } = &mut self.process
            && *running == generation
        {
            *lanes -= 1;
            if *lanes == 0 {
                self.stop(generation);
            }
        }
    }

    /// Stops a process whose cancelled call overran its deadline, once no other call is using it.
    fn reap(&mut self) {
        if let Some(generation) = self.hung
            && self.busy.is_empty()
        {
            self.hung = None;
            self.stop(generation);
        }
    }

    fn lend(&mut self) -> Option<Lane> {
        if self.hung.is_some_and(|hung| self.running() == Some(hung)) {
            return None;
        }
        self.free.pop()
    }
}

type Lanes = Vec<UnixStream>;

struct Lane {
    socket: UnixStream,
    shared: Option<Region>,
    generation: u64,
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
        Ok(Self { bundle: bundle.clone(), run, snapshot, data: data.to_path_buf(), protected: protected.to_vec(), life: Arc::default() })
    }

    /// The folder the helper runs from.
    pub fn dir(&self) -> &Path {
        &self.run.dir
    }

    pub fn failure(&self) -> Option<String> {
        (self.life.state.lock().ok()?.crashes >= CRASH_LIMIT).then(|| Refusal::Quarantined(QUARANTINED.into()).to_string())
    }

    pub fn call(
        &self,
        request: &[u8],
        pixels: Io<'_>,
        cx: &mut HostCx<'_>,
        budget: Duration,
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> Result<Vec<u8>, PluginError> {
        let deadline = Instant::now().checked_add(budget).ok_or_else(|| PluginError::Protocol("invalid helper deadline".into()))?;
        let mut lease = self.acquire(cancelled, deadline, cx.on_task_thread)?;
        let result = (|| {
            if let Some(start) = lease.start {
                let (child, mut lanes) = self.spawn(deadline)?;
                let (warning, concurrent) = ready(&lanes[0], deadline, cancelled)?;
                if !concurrent {
                    lanes.truncate(1);
                }
                if let Some(warning) = warning {
                    cx.plugin.journal.push(craft_plugin::LogLevel::Warn, warning);
                }
                let mut state = self.life.state.lock().map_err(|_| stopped())?;
                let lane = state.publish(start, child, lanes).ok_or_else(|| PluginError::Trap("the helper has no lanes".into()))?;
                lease.start = None;
                lease.lane = Some(lane);
                self.life.available.notify_all();
            }
            let lane = lease.lane.as_mut().ok_or_else(|| PluginError::Trap("the helper is unavailable".into()))?;
            exchange(lane, request, pixels, cx, deadline, cancelled, self)
        })();
        lease.end = match &result {
            Ok(_) => End::Done,
            Err(PluginError::Cancelled) => End::Cancelled(deadline),
            Err(error) => End::Failed { crashed: matches!(error, PluginError::Trap(_)) },
        };
        result
    }

    fn acquire(&self, cancelled: Option<&dyn Fn() -> bool>, deadline: Instant, on_task_thread: bool) -> Result<Lease<'_>, PluginError> {
        let owner = thread::current().id();
        let mut state = self.life.state.lock().map_err(|_| stopped())?;
        loop {
            if cancelled.is_some_and(|check| check()) {
                return Err(PluginError::Cancelled);
            }
            if state.crashes >= CRASH_LIMIT {
                return Err(PluginError::Refused(Refusal::Quarantined(QUARANTINED.into())));
            }
            if state.busy.contains(&owner) {
                return Err(PluginError::Failed("the native plugin is already serving this thread".into()));
            }
            let lease = |lane, start| Lease { helper: self, lane, owner, start, end: End::Done };
            if let Some(lane) = state.lend() {
                state.busy.push(owner);
                return Ok(lease(Some(lane), None));
            }
            if matches!(state.process, Process::Stopped) {
                let start = state.begin_start();
                state.busy.push(owner);
                return Ok(lease(None, Some(start)));
            }
            if state.task_waiting > 0 && !on_task_thread {
                return Err(PluginError::Failed("the native plugin's task is waiting for the app".into()));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(PluginError::Failed("the native plugin is busy".into()));
            }
            let wait = if cancelled.is_some() { left.min(CANCELLATION_POLL) } else { left };
            state = self.life.available.wait_timeout(state, wait).map_err(|_| stopped())?.0;
        }
    }

    fn spawn(&self, deadline: Instant) -> Result<(Launched, Lanes), PluginError> {
        crate::measure::add(|live| &live.helper_spawns, 1);
        let entry = self.run.entry_path().map_err(|error| PluginError::Load(error.to_string()))?;
        let (entry, bundle, data) = paths(&entry, &self.run.dir, &self.data, &self.protected, self.bundle.roots()).map_err(load_error)?;
        let helper = executable()?;
        let count = std::thread::available_parallelism().map_or(1, |count| count.get()).clamp(1, MAX_LANES);
        let (mut lanes, mut ends) = (Vec::with_capacity(count), Vec::with_capacity(count));
        for _ in 0..count {
            let (socket, child_socket) = UnixStream::pair().map_err(load_error)?;
            launch::widen(&socket, SOCKET_BUFFER);
            launch::widen(&child_socket, SOCKET_BUFFER);
            lanes.push(socket);
            ends.push(OwnedFd::from(child_socket));
        }
        let first = ends.remove(0);
        let mut command = sandboxed_command(&helper, &bundle, &data);
        command
            .arg("--craft-plugin-helper")
            .args([&entry, &bundle, &data])
            .arg(std::process::id().to_string())
            .arg(count.to_string())
            .env_clear()
            .current_dir(&data)
            .stdin(Stdio::from(first))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        launch::pass_fds(&mut command, ends);
        let child = launch::spawn(command, deadline).map_err(|error| match error.kind() {
            io::ErrorKind::TimedOut => PluginError::Failed("the native helper did not start within the call's time limit".into()),
            _ => PluginError::Load(format!("{}: {error}", helper.display())),
        })?;
        Ok((child, lanes))
    }

    /// Takes the shared memory of every idle lane, telling each lane's helper thread to drop it too.
    fn release_idle_memory(&self) {
        let mut state = self.life.state.lock().unwrap_or_else(PoisonError::into_inner);
        let deadline = Instant::now().checked_add(CANCELLATION_POLL).unwrap_or_else(Instant::now);
        let mut lost = Vec::new();
        for mut lane in std::mem::take(&mut state.free) {
            if lane.shared.take().is_some() && wire::write_message(Timed { socket: &lane.socket, deadline }, Kind::Release, &[], &[]).is_err() {
                lost.push(lane.generation);
                continue;
            }
            state.free.push(lane);
        }
        lost.into_iter().for_each(|generation| state.lose_lane(generation));
    }

    fn waiting_for_task_host(&self, on_task_thread: bool, waiting: bool) {
        if !on_task_thread {
            return;
        }
        if let Ok(mut state) = self.life.state.lock() {
            state.task_waiting = if waiting { state.task_waiting + 1 } else { state.task_waiting.saturating_sub(1) };
            self.life.available.notify_all();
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
    let path = match std::env::var_os("CRAFT_PLUGIN_HELPER") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe().map_err(load_error)?.with_file_name("craft-plugin-helper"),
    };
    path.canonicalize().map_err(|error| PluginError::Load(format!("{}: {error}", path.display())))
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
    use std::ffi::OsString;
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
        let mut state = self.life.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.free.clear();
        state.process = Process::Stopped;
        drop(state);
        if let Some(snapshot) = &self.snapshot {
            let _ = std::fs::remove_dir_all(snapshot);
        }
    }
}

#[derive(Clone, Copy)]
enum End {
    Done,
    Cancelled(Instant),
    Failed { crashed: bool },
}

struct Lease<'a> {
    helper: &'a Helper,
    lane: Option<Lane>,
    owner: ThreadId,
    start: Option<u64>,
    end: End,
}

impl Lease<'_> {
    fn crashed(&self, state: &mut State) {
        state.crashes += 1;
        if state.crashes == CRASH_LIMIT
            && let Err(error) = self.helper.bundle.quarantine(QUARANTINED)
        {
            log::error!("could not quarantine plugin {}: {error}", self.helper.bundle.manifest.id);
        }
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let life = &self.helper.life;
        let mut state = life.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.busy.retain(|owner| *owner != self.owner);
        if let Some(start) = self.start.take() {
            state.abandon_start(start);
        }
        let end = if thread::panicking() { End::Failed { crashed: false } } else { self.end };
        let running = state.running();
        match (self.lane.take(), end) {
            (Some(lane), End::Done) if running == Some(lane.generation) => state.free.push(lane),
            (Some(lane), End::Cancelled(deadline)) if running == Some(lane.generation) => {
                let generation = lane.generation;
                let draining = Arc::clone(life);
                let spawned = thread::Builder::new().name("craft-plugin-drain".into()).spawn(move || drain(&draining, lane, deadline));
                if spawned.is_err() {
                    state.lose_lane(generation);
                }
            }
            (Some(lane), End::Failed { crashed }) if running == Some(lane.generation) => {
                state.stop(lane.generation);
                if crashed {
                    self.crashed(&mut state);
                }
            }
            (None, End::Failed { crashed: true }) => self.crashed(&mut state),
            _ => {}
        }
        state.reap();
        life.available.notify_all();
    }
}

/// Reads a cancelled call's messages until its reply, refusing its host calls, then lends the lane again, so
/// cancelling one call never stops the calls running beside it. A call still running at its deadline marks the
/// process hung; it is stopped once no other call uses it.
fn drain(life: &Life, lane: Lane, deadline: Instant) {
    let drained = (|| {
        let mut socket = Timed { socket: &lane.socket, deadline };
        loop {
            let header = wire::read_header(&mut socket)?;
            match header.kind {
                Kind::Reply => return discard(&mut socket, header.json + header.bulk),
                Kind::HostCall => {
                    discard(&mut socket, header.json + header.bulk)?;
                    let (reply, bulk) = serve::refusal("the call was cancelled");
                    wire::write_message(&mut socket, Kind::HostReply, &reply, &[bulk.bytes()])?;
                }
                _ => return Err(wire::invalid("unexpected reply from the native helper")),
            }
        }
    })();
    let mut state = life.state.lock().unwrap_or_else(PoisonError::into_inner);
    let current = state.running() == Some(lane.generation);
    match drained {
        Ok(()) if current => state.free.push(lane),
        Err(_) if current => state.hung = Some(lane.generation),
        _ => {}
    }
    state.reap();
    life.available.notify_all();
}

fn ready(socket: &UnixStream, deadline: Instant, cancelled: Option<&dyn Fn() -> bool>) -> Result<(Option<String>, bool), PluginError> {
    next_message(socket, deadline, cancelled).map_err(call_error)?;
    let mut socket = Timed { socket, deadline };
    let header = received(wire::read_header(&mut socket).map_err(call_error)?);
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
    Lane { socket, shared, .. }: &mut Lane,
    request: &[u8],
    pixels: Io<'_>,
    cx: &mut HostCx<'_>,
    deadline: Instant,
    cancelled: Option<&dyn Fn() -> bool>,
    helper: &Helper,
) -> Result<Vec<u8>, PluginError> {
    const PIXEL: usize = size_of::<Pixel>();
    let mut socket = Timed { socket, deadline };
    let mut pixels = Pixels::from(pixels);
    let (parts, blank) = pixels.parts(true);
    let payload = parts.map(bytemuck::cast_slice::<Pixel, u8>);
    let returned = pixels.returned();
    let sent_bytes = payload.iter().map(|part| part.len()).sum();
    let mut staging = wire::Staging { shared: false, sent: sent_bytes, blank, returned: returned.start * PIXEL..returned.end * PIXEL };
    let fresh = staging.total() > 0 && map_for(&mut socket, shared, staging.total(), helper).map_err(call_error)?;
    let shared = shared.as_mut().map(|region| &mut region.shared);
    staging.shared = shared.as_ref().is_some_and(|region| staging.total() <= region.len());
    let [to_helper, from_helper] = staging.on_socket();
    sent(wire::STAGING + request.len(), to_helper);
    let mut shared = shared.filter(|_| staging.shared);
    match shared.as_mut() {
        Some(region) => {
            let mut at = 0;
            for part in payload {
                region.write(at, part).map_err(call_error)?;
                at += part.len();
            }
            let head = wire::call_head(request, 0, &staging).map_err(call_error)?;
            match fresh {
                true => send_with_fd(&mut socket, &head, region.fd()).map_err(call_error)?,
                false => socket.write_all(&head).map_err(call_error)?,
            }
        }
        None => wire::write_call(&mut socket, request, &payload, &staging).map_err(call_error)?,
    }
    loop {
        next_message(socket.socket, socket.deadline, cancelled).map_err(call_error)?;
        let header = received(wire::read_header(&mut socket).map_err(call_error)?);
        match header.kind {
            Kind::Reply if header.bulk == from_helper => {
                let reply = wire::read_bytes(&mut socket, header.json).map_err(call_error)?;
                match shared.as_mut() {
                    Some(region) => copy_out(region, staging.total(), pixels.written(&reply)).map_err(call_error)?,
                    None => receive_pixels(&mut socket, returned.start, header.bulk, pixels.written(&reply)).map_err(call_error)?,
                }
                return Ok(reply);
            }
            Kind::HostCall if header.bulk <= BUDGET => answer_host(&mut socket, header, cx, helper).map_err(call_error)?,
            _ => return Err(call_error(wire::invalid("unexpected reply from the native helper"))),
        }
    }
}

fn answer_host(socket: &mut Timed<'_>, header: wire::Header, cx: &mut HostCx<'_>, helper: &Helper) -> io::Result<()> {
    let request = wire::read_bytes(&mut *socket, header.json)?;
    let (reply, bulk) = match serve::refuse_oversized(&request, header.bulk) {
        Some(refusal) => {
            discard(socket, header.bulk)?;
            refusal
        }
        None => {
            let bulk = wire::read_bytes(&mut *socket, header.bulk)?;
            let waits = cx.on_task_thread;
            helper.waiting_for_task_host(waits, true);
            cx.deadline = Some(socket.deadline);
            let answer = serve::guarded(cx, &request, &bulk);
            helper.waiting_for_task_host(waits, false);
            socket.deadline = socket.deadline.checked_add(std::mem::take(&mut cx.paused)).ok_or_else(|| wire::invalid("invalid helper deadline"))?;
            answer
        }
    };
    sent(reply.len(), bulk.bytes().len());
    wire::write_message(socket, Kind::HostReply, &reply, &[bulk.bytes()])
}

fn sent(json: usize, bulk: usize) {
    crate::measure::add(|live| &live.helper_messages, 1);
    crate::measure::add(|live| &live.helper_bytes, (wire::HEADER + json + bulk) as u64);
}

fn received(header: wire::Header) -> wire::Header {
    sent(header.json, header.bulk);
    header
}

/// Gives the lane memory for a call of `total` bytes, keeping what it has when that fits. True when the memory is
/// new, so the call must hand its descriptor to the helper. When the helper's budget has no room, idle lanes give
/// theirs up first; without memory the call stages on the socket, and the helper is told to drop the lane's old one.
fn map_for(socket: &mut Timed<'_>, shared: &mut Option<Region>, total: usize, helper: &Helper) -> io::Result<bool> {
    if shared.as_ref().is_some_and(|region| total <= region.shared.len()) {
        return Ok(false);
    }
    let had = shared.take().is_some();
    let mapped = &helper.life.mapped;
    let len = total.checked_next_multiple_of(SHARED_STEP).ok_or_else(|| wire::invalid("helper message is too large"))?;
    *shared = Region::new(len, mapped).or_else(|| {
        helper.release_idle_memory();
        Region::new(len, mapped)
    });
    if had && shared.is_none() {
        wire::write_message(&mut *socket, Kind::Release, &[], &[])?;
    }
    Ok(shared.is_some())
}

fn send_with_fd(socket: &mut Timed<'_>, head: &[u8], fd: std::os::fd::BorrowedFd<'_>) -> io::Result<()> {
    let first = socket.attempt(|socket, timeout| {
        socket.set_write_timeout(Some(timeout))?;
        craft_plugin_helper::shared::send_with_fd(socket, head, fd)
    })?;
    socket.write_all(&head[first..])
}

fn copy_out(region: &Shared, total: usize, written: Option<(usize, &mut [Pixel])>) -> io::Result<()> {
    let Some((first, output)) = written else { return Ok(()) };
    let output: &mut [u8] = bytemuck::cast_slice_mut(output);
    let start = first * size_of::<Pixel>();
    if start.checked_add(output.len()).is_none_or(|end| end > total) {
        return Err(wire::invalid("the helper's reply is missing pixels"));
    }
    region.read(start, output)
}

fn receive_pixels(socket: &mut impl Read, from: usize, total: usize, written: Option<(usize, &mut [Pixel])>) -> io::Result<()> {
    let Some((first, output)) = written else { return discard(socket, total) };
    let missing = || wire::invalid("the helper's reply is missing pixels");
    let start = first.checked_sub(from).ok_or_else(missing)? * size_of::<Pixel>();
    let output: &mut [u8] = bytemuck::cast_slice_mut(output);
    let tail = total.checked_sub(start + output.len()).ok_or_else(missing)?;
    discard(socket, start)?;
    socket.read_exact(output)?;
    discard(socket, tail)
}

fn discard(socket: &mut impl Read, len: usize) -> io::Result<()> {
    if io::copy(&mut socket.take(len as u64), &mut io::sink())? != len as u64 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Waits until the next message starts to arrive. Cancellation is noticed only here, between messages, so a
/// cancelled lane is never left in the middle of one.
fn next_message(socket: &UnixStream, deadline: Instant, cancelled: Option<&dyn Fn() -> bool>) -> io::Result<()> {
    let Some(cancelled) = cancelled else { return Ok(()) };
    loop {
        if cancelled() {
            return Err(io::Error::other(Cancelled));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if craft_plugin_helper::shared::readable(socket, left.min(CANCELLATION_POLL))? {
            return Ok(());
        }
    }
}

/// A socket whose reads and writes give up at `deadline`.
struct Timed<'a> {
    socket: &'a UnixStream,
    deadline: Instant,
}

impl Timed<'_> {
    fn attempt<T>(&self, mut op: impl FnMut(&UnixStream, Duration) -> io::Result<T>) -> io::Result<T> {
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match op(self.socket, left) {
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
    fn an_abandoned_start_cannot_end_the_start_that_followed_it() {
        let mut state = State::default();
        let first = state.begin_start();
        state.abandon_start(first);
        let second = state.begin_start();
        state.abandon_start(first);
        assert!(matches!(state.process, Process::Starting(start) if start == second));
        state.abandon_start(second);
        assert!(matches!(state.process, Process::Stopped));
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
