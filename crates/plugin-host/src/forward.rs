use craft_plugin::{CoreCall, RasterCall};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::mem::discriminant;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use craft_plugin::{Call, ToolEventKind};

use crate::panel::MAX_BACKLOG;

const POLL: Duration = Duration::from_micros(500);
const RECHECK: Duration = Duration::from_millis(10);

/// Wakes the app's thread so it serves forwarded work soon.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// One running load of a plugin, as the app holds it. A reload or stop makes a new load, so the old one reports `stopped`.
pub trait Live: Send + Sync + 'static {
    fn plugin(&self) -> &str;
    fn stopped(&self) -> bool;
}

#[cfg(not(target_family = "wasm"))]
impl Live for crate::lifecycle::Loaded {
    fn plugin(&self) -> &str {
        &self.bundle.manifest.id
    }

    fn stopped(&self) -> bool {
        crate::lifecycle::Loaded::stopped(self)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Job<S> {
    project: Arc<AtomicBool>,
    run: Box<dyn FnOnce(&mut S) + Send>,
}

/// Work plugin threads hand to the app's thread, which owns the session `S`.
pub struct AppQueue<S> {
    jobs: Mutex<Vec<Job<S>>>,
    ready: Condvar,
}

impl<S: 'static> AppQueue<S> {
    pub fn new() -> Arc<AppQueue<S>> {
        Arc::new(AppQueue { jobs: Mutex::new(Vec::new()), ready: Condvar::new() })
    }

    /// Runs `run` on the app's thread and waits for its answer, giving up as soon as `bound` goes stale.
    pub fn ask<L: Live, T: Send + 'static>(
        &self,
        bound: &Bound<L>,
        wake: &Waker,
        run: impl FnOnce(&mut S) -> T + Send + 'static,
    ) -> Result<T, String> {
        bound.check()?;
        let (reply, answer) = channel();
        let checked = bound.clone();
        let job = Box::new(move |session: &mut S| {
            let answered = checked.check().map(|()| run(session));
            if let Err(error) = &answered {
                log::info!("plugin `{}`: {error}", checked.plugin());
            }
            let _ = reply.send(answered);
        });
        lock(&self.jobs).push(Job { project: bound.project.clone(), run: job });
        self.notify();
        wake();
        let answered = loop {
            match answer.recv_timeout(RECHECK) {
                Ok(answered) => break answered,
                Err(RecvTimeoutError::Timeout) => bound.check()?,
                Err(RecvTimeoutError::Disconnected) => return Err("the app closed before it answered".into()),
            }
        };
        bound.check()?;
        answered
    }

    /// Serves jobs for `project`, and jobs whose project closed, until none is left or `budget` passes. At least one is served
    /// when any is waiting. True when it served any.
    pub fn serve(&self, session: &mut S, project: &Arc<AtomicBool>, budget: Instant) -> bool {
        let mut any = false;
        while let Some(job) = self.take(project) {
            (job.run)(session);
            any = true;
            if Instant::now() >= budget {
                break;
            }
        }
        any
    }

    fn take(&self, project: &Arc<AtomicBool>) -> Option<Job<S>> {
        let mut jobs = lock(&self.jobs);
        let mine = jobs.iter().position(|job| Arc::ptr_eq(&job.project, project) || job.project.load(Ordering::SeqCst));
        mine.map(|at| jobs.remove(at))
    }

    /// Blocks for at most `timeout` while no job is waiting.
    pub fn wait(&self, timeout: Duration) {
        let jobs = lock(&self.jobs);
        if jobs.is_empty() {
            let _ = self.ready.wait_timeout(jobs, timeout);
        }
    }

    /// Ends a [`AppQueue::wait`] early, for example when a reply arrives on another channel.
    pub fn notify(&self) {
        self.ready.notify_all();
    }

    /// Runs `call` on its own thread and serves this queue for the bound project until it returns. Gives up at `deadline`, or
    /// as soon as `bound` goes stale; the call's thread then finishes on its own and its answer is dropped.
    pub fn run_blocking<L: Live, T: Send + 'static>(
        &self,
        session: &mut S,
        bound: &Bound<L>,
        deadline: Instant,
        call: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        let (reply, answer) = channel();
        std::thread::Builder::new()
            .name(format!("craft-plugin-call-{}", bound.plugin()))
            .spawn(move || {
                let _ = reply.send(call());
            })
            .map_err(|error| error.to_string())?;
        loop {
            match answer.try_recv() {
                Ok(answered) => return Ok(answered),
                Err(TryRecvError::Disconnected) => return Err(format!("the plug-in `{}` panicked", bound.plugin())),
                Err(TryRecvError::Empty) => {}
            }
            bound.check()?;
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("the plug-in `{}` did not finish in time", bound.plugin()));
            }
            if !self.serve(session, &bound.project, now) {
                self.wait(POLL.min(deadline - now));
            }
        }
    }
}

/// A request's ties: the plugin load that answers it, the project it is for, and the surface that asked.
pub struct Bound<L> {
    pub loaded: Arc<L>,
    project: Arc<AtomicBool>,
    surface: Weak<()>,
}

impl<L> Clone for Bound<L> {
    fn clone(&self) -> Self {
        Bound { loaded: self.loaded.clone(), project: self.project.clone(), surface: self.surface.clone() }
    }
}

impl<L: Live> Bound<L> {
    pub fn new(loaded: Arc<L>, project: Arc<AtomicBool>, surface: Weak<()>) -> Bound<L> {
        Bound { loaded, project, surface }
    }

    pub fn project(&self) -> &Arc<AtomicBool> {
        &self.project
    }

    pub fn plugin(&self) -> &str {
        self.loaded.plugin()
    }

    pub fn asked_by(&self, surface: &Arc<()>) -> bool {
        std::ptr::eq(self.surface.as_ptr(), Arc::as_ptr(surface))
    }

    pub fn same(&self, other: &Bound<L>) -> bool {
        Weak::ptr_eq(&self.surface, &other.surface)
    }

    pub fn from(&self, loaded: &Arc<L>, project: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.loaded, loaded) && Arc::ptr_eq(&self.project, project)
    }

    /// Fails with the reason once the project closed, the asking surface closed, or the load stopped.
    pub fn check(&self) -> Result<(), String> {
        let why = match () {
            _ if self.project.load(Ordering::SeqCst) => "its project closed",
            _ if self.surface.strong_count() == 0 => "the panel, overlay, tool or menu that asked for it closed",
            _ if self.loaded.stopped() => "its plugin was reloaded or turned off",
            _ => return Ok(()),
        };
        Err(format!("the app dropped this request because {why}"))
    }
}

/// The worker thread a call runs on. Each plugin has one per lane, so a slow command does not hold up its panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    Ui,
    Viewer,
    Command,
}

impl Lane {
    pub fn of(call: &Call) -> Lane {
        match call {
            Call::Raster(RasterCall::Overlay { .. }) | Call::Raster(RasterCall::Drag { .. }) | Call::Core(CoreCall::Tool { .. }) => Lane::Viewer,
            Call::Core(CoreCall::Command { .. }) => Lane::Command,
            _ => Lane::Ui,
        }
    }
}

/// Whether `next` may replace `queued` while both wait: overlays always, drags of one handle, and tool moves.
pub fn merges(queued: &Call, next: &Call) -> bool {
    match (queued, next) {
        (Call::Raster(RasterCall::Overlay { .. }), Call::Raster(RasterCall::Overlay { .. })) => true,
        (Call::Raster(RasterCall::Drag { key: handle, .. }), Call::Raster(RasterCall::Drag { key, .. })) => handle == key,
        (Call::Core(CoreCall::Tool { event: last, .. }), Call::Core(CoreCall::Tool { event, .. })) => {
            last.kind == ToolEventKind::Move && event.kind == ToolEventKind::Move
        }
        _ => false,
    }
}

fn motion(call: &Call) -> bool {
    match call {
        Call::Core(CoreCall::Tool { event, .. }) => event.kind == ToolEventKind::Move,
        Call::Raster(RasterCall::Drag { .. }) => true,
        _ => false,
    }
}

/// A request the app posts to [`Lanes`].
pub trait Queued: Send + 'static {
    type Loaded: Live;
    type Key: Clone + Eq + Hash;
    fn key(&self) -> &Self::Key;
    fn call(&self) -> &Call;
    fn bound(&self) -> &Bound<Self::Loaded>;
    fn replaces(&self, queued: &Self) -> bool {
        merges(queued.call(), self.call())
    }
}

type Run<Q, R> = Arc<dyn Fn(&Q) -> Result<R, String> + Send + Sync>;

struct Done<Q, R> {
    request: Q,
    reply: Result<R, String>,
    posted: bool,
}

struct Worker<Q: Queued> {
    loaded: Arc<Q::Loaded>,
    requests: Sender<(Q, bool)>,
}

fn worker<Q: Queued, R: Send + 'static>(
    loaded: &Arc<Q::Loaded>,
    lane: Lane,
    run: Run<Q, R>,
    done: Sender<Done<Q, R>>,
    wake: Waker,
) -> std::io::Result<Worker<Q>> {
    let (requests, queue) = channel::<(Q, bool)>();
    std::thread::Builder::new().name(format!("craft-plugin-{}-{lane:?}", loaded.plugin())).spawn(move || {
        for (request, posted) in queue {
            let reply = request.bound().check().and_then(|()| run(&request));
            let _ = done.send(Done { request, reply, posted });
            wake();
        }
    })?;
    Ok(Worker { loaded: loaded.clone(), requests })
}

/// Per-plugin worker threads and the waiting requests per key, with the merge and backlog rules.
pub struct Lanes<Q: Queued, R: Send + 'static> {
    waiting: HashMap<Q::Key, VecDeque<Q>>,
    workers: HashMap<(String, Lane), Worker<Q>>,
    run: Run<Q, R>,
    wake: Waker,
    finished: Sender<Done<Q, R>>,
    inbox: Receiver<Done<Q, R>>,
}

impl<Q: Queued, R: Send + 'static> Lanes<Q, R> {
    pub fn new(run: Run<Q, R>, wake: Waker) -> Lanes<Q, R> {
        let (finished, inbox) = channel();
        Lanes { waiting: HashMap::new(), workers: HashMap::new(), run, wake, finished, inbox }
    }

    /// Sends `request` to its worker now, outside any key's queue.
    pub fn send(&mut self, request: Q) {
        self.dispatch(request, false);
    }

    /// Queues `request` behind its key's request in flight, merging it into a waiting one it replaces.
    pub fn post(&mut self, request: Q) {
        let Some(waiting) = self.waiting.get_mut(request.key()) else {
            self.waiting.insert(request.key().clone(), VecDeque::new());
            return self.dispatch(request, true);
        };
        let kind = discriminant(request.call());
        let latest = waiting.iter().rposition(|queued| discriminant(queued.call()) == kind);
        match latest.filter(|at| request.replaces(&waiting[*at])) {
            Some(at) => waiting[at] = request,
            None => waiting.push_back(request),
        }
        while waiting.len() > MAX_BACKLOG
            && let Some(oldest) = waiting.iter().position(|queued| motion(queued.call()))
        {
            waiting.remove(oldest);
        }
    }

    /// The next finished request and its reply; a posted one starts the next request of its key.
    pub fn done(&mut self) -> Option<(Q, Result<R, String>)> {
        let Done { request, reply, posted } = self.inbox.try_recv().ok()?;
        if posted {
            self.advance(request.key());
        }
        Some((request, reply))
    }

    /// True when no posted request is in flight or waiting.
    pub fn idle(&self) -> bool {
        self.waiting.is_empty()
    }

    /// True while a posted request of `key` is in flight or waiting.
    pub fn busy(&self, key: &Q::Key) -> bool {
        self.waiting.contains_key(key)
    }

    /// Ends the workers of loads `live` no longer keeps.
    pub fn retain(&mut self, live: impl Fn(&Arc<Q::Loaded>) -> bool) {
        self.workers.retain(|_, worker| live(&worker.loaded));
    }

    fn advance(&mut self, key: &Q::Key) {
        match self.waiting.get_mut(key).and_then(VecDeque::pop_front) {
            Some(next) => self.dispatch(next, true),
            None => {
                self.waiting.remove(key);
            }
        }
    }

    fn dispatch(&mut self, request: Q, posted: bool) {
        let done = self.finished.clone();
        let fail = |request, error: String| {
            let _ = done.send(Done { request, reply: Err(error), posted });
        };
        if let Err(error) = request.bound().check() {
            return fail(request, error);
        }
        let lane = (request.bound().plugin().to_string(), Lane::of(request.call()));
        let worker = match self.workers.entry(lane.clone()) {
            Entry::Occupied(found) if Arc::ptr_eq(&found.get().loaded, &request.bound().loaded) => found.into_mut(),
            entry => match worker(&request.bound().loaded, lane.1, self.run.clone(), done.clone(), self.wake.clone()) {
                Ok(started) => entry.insert_entry(started).into_mut(),
                Err(error) => return fail(request, error.to_string()),
            },
        };
        if let Err(unsent) = worker.requests.send((request, posted)) {
            self.workers.remove(&lane);
            fail(unsent.0.0, "the plugin's worker stopped".into());
        }
    }
}
