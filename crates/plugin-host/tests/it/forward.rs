use craft_plugin::{CoreCall, RasterCall};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft_plugin::{Call, RasterCx, ToolEvent, ToolEventKind};
use craft_plugin_host::MAX_BACKLOG;
use craft_plugin_host::forward::{AppQueue, Bound, Lanes, Live, Queued, Waker, merges};

const PATIENCE: Duration = Duration::from_secs(20);

struct Load {
    id: String,
    stopped: AtomicBool,
}

impl Load {
    fn new(id: &str) -> Arc<Load> {
        Arc::new(Load { id: id.into(), stopped: AtomicBool::new(false) })
    }
}

impl Live for Load {
    fn plugin(&self) -> &str {
        &self.id
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

struct Request {
    key: u32,
    bound: Bound<Load>,
    call: Call,
    edit: u32,
}

impl Queued for Request {
    type Loaded = Load;
    type Key = u32;

    fn key(&self) -> &u32 {
        &self.key
    }

    fn call(&self) -> &Call {
        &self.call
    }

    fn bound(&self) -> &Bound<Load> {
        &self.bound
    }

    fn replaces(&self, queued: &Self) -> bool {
        merges(queued.call(), self.call()) && queued.edit == self.edit
    }
}

fn signal() -> (Waker, Receiver<()>) {
    let (wake, woken) = channel();
    let wake = Mutex::new(wake);
    let waker: Waker = Arc::new(move || {
        let _ = wake.lock().unwrap().send(());
    });
    (waker, woken)
}

struct Rig {
    lanes: Lanes<Request, Call>,
    project: Arc<AtomicBool>,
    surface: Arc<()>,
    gate: Option<Sender<()>>,
    started: Receiver<()>,
    woken: Receiver<()>,
}

impl Rig {
    fn new() -> Rig {
        let (gate, held) = channel::<()>();
        let (start, started) = channel();
        let (held, start) = (Mutex::new(held), Mutex::new(start));
        let run = Arc::new(move |request: &Request| {
            let _ = start.lock().unwrap().send(());
            let _ = held.lock().unwrap().recv();
            Ok(request.call.clone())
        });
        let (waker, woken) = signal();
        Rig { lanes: Lanes::new(run, waker), project: Arc::default(), surface: Arc::new(()), gate: Some(gate), started, woken }
    }

    fn post(&mut self, load: &Arc<Load>, key: u32, edit: u32, call: Call) {
        let bound = Bound::new(load.clone(), self.project.clone(), Arc::downgrade(&self.surface));
        self.lanes.post(Request { key, bound, call, edit });
    }

    fn release(&mut self) -> Vec<(u32, Result<Call, String>)> {
        self.gate = None;
        let mut finished = Vec::new();
        loop {
            while let Some((request, reply)) = self.lanes.done() {
                finished.push((request.key, reply));
            }
            if self.lanes.idle() {
                return finished;
            }
            self.woken.recv_timeout(PATIENCE).expect("a worker answers");
        }
    }

    fn calls(&mut self) -> Vec<Call> {
        self.release().into_iter().map(|(_, reply)| reply.expect("the request ran")).collect()
    }
}

fn overlay(effect: &str) -> Call {
    Call::Raster(RasterCall::Overlay { effect: effect.into(), cx: RasterCx::default() })
}

fn drag(handle: &str, value: &str) -> Call {
    Call::Raster(RasterCall::Drag { effect: "e".into(), cx: RasterCx::default(), key: handle.into(), to: [0.0, 0.0], value: value.into() })
}

fn tool(kind: ToolEventKind, x: f64) -> Call {
    Call::Core(CoreCall::Tool { tool: "t".into(), event: ToolEvent { kind, comp: [x, 0.0], zoom: 1.0, ..Default::default() } })
}

fn labels(calls: &[Call]) -> Vec<String> {
    calls
        .iter()
        .map(|call| match call {
            Call::Raster(RasterCall::Overlay { effect, .. }) => effect.clone(),
            Call::Raster(RasterCall::Drag { key, value, .. }) => format!("{key}:{value}"),
            Call::Core(CoreCall::Tool { event, .. }) => format!("{:?}{}", event.kind, event.comp[0]),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_waiting_overlay_is_replaced_by_the_newest() {
    let mut rig = Rig::new();
    let load = Load::new("test.overlay");
    for effect in ["a", "b", "c"] {
        rig.post(&load, 1, 0, overlay(effect));
    }
    assert_eq!(labels(&rig.calls()), ["a", "c"]);
}

#[test]
fn a_waiting_drag_merges_only_with_the_same_handle_and_edit() {
    let mut rig = Rig::new();
    let load = Load::new("test.drag");
    for (handle, edit, value) in [("h", 1, "0"), ("h", 1, "1"), ("h", 1, "2"), ("h", 2, "3"), ("h", 2, "4"), ("g", 2, "5")] {
        rig.post(&load, 1, edit, drag(handle, value));
    }
    assert_eq!(labels(&rig.calls()), ["h:0", "h:2", "h:4", "g:5"]);
}

#[test]
fn a_key_is_busy_from_its_first_posted_request_until_its_last_is_done() {
    let mut rig = Rig::new();
    let load = Load::new("test.busy");
    assert!(!rig.lanes.busy(&1));
    rig.post(&load, 1, 0, overlay("a"));
    rig.post(&load, 1, 0, drag("h", "0"));
    assert!(rig.lanes.busy(&1));
    assert!(!rig.lanes.busy(&2), "another key stays free");
    let finish_one = |rig: &mut Rig| {
        rig.gate.as_ref().unwrap().send(()).unwrap();
        rig.woken.recv_timeout(PATIENCE).expect("a worker answers");
        assert!(rig.lanes.done().is_some());
    };
    finish_one(&mut rig);
    assert!(rig.lanes.busy(&1), "the second request is still to be done");
    finish_one(&mut rig);
    assert!(!rig.lanes.busy(&1));
}

#[test]
fn consecutive_waiting_tool_moves_merge_and_other_events_stay() {
    use ToolEventKind::{Down, Move, Up};
    let mut rig = Rig::new();
    let load = Load::new("test.tool");
    for (kind, x) in [(Down, 0.0), (Move, 1.0), (Move, 2.0), (Up, 3.0), (Move, 4.0), (Move, 5.0)] {
        rig.post(&load, 1, 0, tool(kind, x));
    }
    assert_eq!(labels(&rig.calls()), ["Down0", "Move2", "Up3", "Move5"]);
}

#[test]
fn a_tool_lane_past_its_bound_drops_its_oldest_moves_and_keeps_every_key() {
    let mut rig = Rig::new();
    let load = Load::new("test.backlog");
    let posted = [(ToolEventKind::Down, 0.0)]
        .into_iter()
        .chain((0..50).flat_map(|x| [(ToolEventKind::Move, f64::from(x)), (ToolEventKind::Key, f64::from(x))]));
    for (kind, x) in posted {
        rig.post(&load, 1, 0, tool(kind, x));
    }
    let ran = rig.calls();
    let of = |wanted: ToolEventKind| -> Vec<f64> {
        ran.iter()
            .filter_map(|call| match call {
                Call::Core(CoreCall::Tool { event, .. }) if event.kind == wanted => Some(event.comp[0]),
                _ => None,
            })
            .collect()
    };
    let moves = of(ToolEventKind::Move);
    assert_eq!(of(ToolEventKind::Key).len(), 50);
    assert!(ran.len() <= 1 + MAX_BACKLOG);
    assert!(moves.len() < 50 && moves.windows(2).all(|pair| pair[0] < pair[1]) && moves.last() == Some(&49.0), "{moves:?}");
}

#[test]
fn a_request_waiting_for_a_stopped_load_is_dropped_and_the_new_load_gets_its_own_worker() {
    let mut rig = Rig::new();
    let first = Load::new("test.reloaded");
    let command = || Call::Core(CoreCall::Command { command: "none".into(), invoke: Default::default() });
    rig.post(&first, 1, 0, command());
    rig.post(&first, 1, 0, command());
    rig.started.recv_timeout(PATIENCE).expect("the first request starts");
    first.stopped.store(true, Ordering::SeqCst);
    let second = Load::new("test.reloaded");
    rig.post(&second, 2, 0, command());
    let mut finished = rig.release();
    finished.sort_by_key(|(key, reply)| (*key, reply.is_err()));
    let outcome: Vec<(u32, bool)> = finished.iter().map(|(key, reply)| (*key, reply.is_ok())).collect();
    assert_eq!(outcome, [(1, true), (1, false), (2, true)]);
    assert!(finished[1].1.as_ref().unwrap_err().contains("reloaded"));
}

#[test]
fn a_request_waiting_after_its_surface_closed_never_runs() {
    let mut rig = Rig::new();
    let load = Load::new("test.surface");
    rig.post(&load, 1, 0, overlay("a"));
    rig.post(&load, 1, 0, drag("h", "0"));
    rig.started.recv_timeout(PATIENCE).expect("the first request starts");
    rig.surface = Arc::new(());
    let outcome: Vec<bool> = rig.release().iter().map(|(_, reply)| reply.is_ok()).collect();
    assert_eq!(outcome, [true, false]);
}

fn bound_to(load: &Arc<Load>, project: &Arc<AtomicBool>, surface: &Arc<()>) -> Bound<Load> {
    Bound::new(load.clone(), project.clone(), Arc::downgrade(surface))
}

#[test]
fn a_serve_with_a_spent_budget_answers_one_job_and_the_next_serve_answers_the_rest() {
    let queue: Arc<AppQueue<usize>> = AppQueue::new();
    let (load, project, surface) = (Load::new("test.budget"), Arc::new(AtomicBool::new(false)), Arc::new(()));
    let (waker, woken) = signal();
    let askers: Vec<_> = (0..2)
        .map(|_| {
            let (queue, bound, waker) = (queue.clone(), bound_to(&load, &project, &surface), waker.clone());
            std::thread::spawn(move || queue.ask(&bound, &waker, |served: &mut usize| *served += 1))
        })
        .collect();
    for _ in 0..2 {
        woken.recv_timeout(PATIENCE).expect("each asker queues a job");
    }
    let mut served = 0;
    let first = queue.serve(&mut served, &project, Instant::now());
    let after_first = served;
    queue.serve(&mut served, &project, Instant::now() + PATIENCE);
    for asker in askers {
        asker.join().unwrap().expect("the app answered");
    }
    assert!(first);
    assert_eq!((after_first, served), (1, 2));
    assert!(!queue.serve(&mut served, &project, Instant::now() + PATIENCE));
}

#[test]
fn run_blocking_serves_the_app_jobs_its_call_asks_for() {
    let queue: Arc<AppQueue<Vec<&'static str>>> = AppQueue::new();
    let (load, project, surface) = (Load::new("test.run-blocking"), Arc::new(AtomicBool::new(false)), Arc::new(()));
    let bound = bound_to(&load, &project, &surface);
    let asking = (queue.clone(), bound.clone());
    let mut session = Vec::new();
    let answered = queue.run_blocking(&mut session, &bound, Instant::now() + PATIENCE, move || {
        let (queue, bound) = asking;
        let waker: Waker = Arc::new(|| {});
        queue.ask(&bound, &waker, |session: &mut Vec<&'static str>| {
            session.push("edited");
            session.len()
        })
    });
    assert_eq!(answered.expect("the call returned"), Ok(1));
    assert_eq!(session, ["edited"]);
}

fn blocked_call(bound: &Bound<Load>, deadline: Instant, before: impl FnOnce() + Send + 'static) -> Result<(), String> {
    let queue: Arc<AppQueue<()>> = AppQueue::new();
    let (release, held) = channel::<()>();
    let answered = queue.run_blocking(&mut (), bound, deadline, move || {
        before();
        let _ = held.recv();
    });
    drop(release);
    answered
}

#[test]
fn run_blocking_returns_at_its_deadline() {
    let (load, project, surface) = (Load::new("test.deadline"), Arc::new(AtomicBool::new(false)), Arc::new(()));
    let answered = blocked_call(&bound_to(&load, &project, &surface), Instant::now(), || {});
    assert!(answered.unwrap_err().contains("in time"));
}

#[test]
fn run_blocking_returns_when_the_project_closes() {
    let (load, project, surface) = (Load::new("test.close"), Arc::new(AtomicBool::new(false)), Arc::new(()));
    let closing = project.clone();
    let answered = blocked_call(&bound_to(&load, &project, &surface), Instant::now() + PATIENCE, move || closing.store(true, Ordering::SeqCst));
    assert!(answered.unwrap_err().contains("project closed"));
}

#[test]
fn run_blocking_returns_when_the_plugin_stops() {
    let (load, project, surface) = (Load::new("test.stop"), Arc::new(AtomicBool::new(false)), Arc::new(()));
    let stopping = load.clone();
    let answered =
        blocked_call(&bound_to(&load, &project, &surface), Instant::now() + PATIENCE, move || stopping.stopped.store(true, Ordering::SeqCst));
    assert!(answered.unwrap_err().contains("reloaded or turned off"));
}

#[test]
fn an_ask_for_a_closed_project_fails_without_running() {
    let queue: Arc<AppQueue<()>> = AppQueue::new();
    let (load, project, surface) = (Load::new("test.closed"), Arc::new(AtomicBool::new(true)), Arc::new(()));
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = ran.clone();
    let waker: Waker = Arc::new(|| {});
    let asked = queue.ask(&bound_to(&load, &project, &surface), &waker, move |_| counted.fetch_add(1, Ordering::SeqCst));
    assert!(asked.unwrap_err().contains("project closed"));
    assert!(!queue.serve(&mut (), &project, Instant::now()));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}
