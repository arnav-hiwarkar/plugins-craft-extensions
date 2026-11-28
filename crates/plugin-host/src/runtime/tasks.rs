use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use craft_plugin::{TaskState, TaskStatus};

use super::serve::Bulk;

pub(crate) const MAX_RUNNING: usize = 4;
pub(crate) const GRACE: Duration = Duration::from_millis(500);
const KEPT_FINISHED: usize = 16;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) type Project = Option<Arc<AtomicBool>>;

pub(crate) struct Slot {
    state: Mutex<TaskState>,
    cancelled_at: Mutex<Option<Instant>>,
    project: Project,
}

pub(crate) const PROJECT_CLOSED: &str = "the project this task started in was closed";

impl Slot {
    pub fn project(&self) -> Project {
        self.project.clone()
    }

    pub fn project_closed(&self) -> bool {
        self.project.as_ref().is_some_and(|closed| closed.load(Ordering::Acquire))
    }

    pub fn state(&self) -> TaskState {
        lock(&self.state).clone()
    }

    pub fn cancelled(&self) -> bool {
        lock(&self.cancelled_at).is_some()
    }

    pub fn overdue(&self) -> bool {
        lock(&self.cancelled_at).is_some_and(|at| at.elapsed() >= GRACE)
    }

    pub fn progress(&self, fraction: f64, message: String) -> Result<(), String> {
        if self.cancelled() {
            return Err("cancelled".into());
        }
        let mut state = lock(&self.state);
        state.progress = fraction.clamp(0.0, 1.0);
        state.message = message;
        Ok(())
    }

    pub fn finish(&self, outcome: Result<serde_json::Value, String>) {
        let cancelled = self.cancelled() || self.project_closed();
        let mut state = lock(&self.state);
        match outcome {
            _ if cancelled => state.status = TaskStatus::Cancelled,
            Ok(value) => {
                state.status = TaskStatus::Done;
                state.progress = 1.0;
                state.result = Some(value);
            }
            Err(error) => {
                state.status = TaskStatus::Failed;
                state.error = Some(error);
            }
        }
    }

    fn running(&self) -> bool {
        lock(&self.state).status == TaskStatus::Running
    }
}

pub(crate) struct Forwarded {
    pub task: Arc<Slot>,
    pub request: Vec<u8>,
    pub bulk: Vec<u8>,
    pub deadline: Option<Instant>,
    pub reply: Sender<(Vec<u8>, Bulk)>,
}

#[derive(Default)]
pub(crate) struct Tasks {
    known: Mutex<Vec<String>>,
    next: Mutex<u64>,
    slots: Mutex<BTreeMap<u64, Arc<Slot>>>,
    queue: Mutex<VecDeque<Forwarded>>,
    closed: AtomicBool,
}

const STOPPED: &str = "the plugin was stopped";

impl Tasks {
    pub fn know(&self, names: Vec<String>) {
        *lock(&self.known) = names;
    }

    pub fn add(&self, task: &str, project: Project) -> Result<(u64, Arc<Slot>), String> {
        if !lock(&self.known).iter().any(|known| known == task) {
            return Err(format!("this plugin has no task `{task}`"));
        }
        let mut slots = lock(&self.slots);
        if self.closed.load(Ordering::Acquire) {
            return Err(STOPPED.into());
        }
        if project.as_ref().is_some_and(|closed| closed.load(Ordering::Acquire)) {
            return Err(PROJECT_CLOSED.into());
        }
        if slots.values().filter(|slot| slot.running()).count() >= MAX_RUNNING {
            return Err(format!("this plugin already runs {MAX_RUNNING} tasks"));
        }
        let id = {
            let mut next = lock(&self.next);
            *next += 1;
            *next
        };
        let state = TaskState { id, task: task.to_string(), ..Default::default() };
        let slot = Arc::new(Slot { state: Mutex::new(state), cancelled_at: Mutex::new(None), project });
        slots.insert(id, slot.clone());
        let finished: Vec<u64> = slots.iter().filter(|(_, slot)| !slot.running()).map(|(id, _)| *id).collect();
        finished.iter().take(finished.len().saturating_sub(KEPT_FINISHED)).for_each(|old| {
            slots.remove(old);
        });
        Ok((id, slot))
    }

    pub fn get(&self, id: u64) -> Option<Arc<Slot>> {
        lock(&self.slots).get(&id).cloned()
    }

    pub fn list(&self) -> Vec<TaskState> {
        lock(&self.slots).values().map(|slot| slot.state()).collect()
    }

    pub fn running(&self) -> usize {
        lock(&self.slots).values().filter(|slot| slot.running()).count()
    }

    pub fn cancel(&self, id: u64) -> bool {
        let Some(slot) = self.get(id) else { return false };
        lock(&slot.cancelled_at).get_or_insert_with(Instant::now);
        lock(&self.queue).retain(|forwarded| !Arc::ptr_eq(&forwarded.task, &slot));
        true
    }

    pub fn cancel_orphans(&self) {
        let orphans: Vec<u64> = lock(&self.slots).iter().filter(|(_, slot)| slot.running() && slot.project_closed()).map(|(id, _)| *id).collect();
        orphans.into_iter().for_each(|id| {
            self.cancel(id);
        });
    }

    /// Whether the plugin has stopped, so nothing it waits on will be answered.
    pub fn stopped(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn cancel_all(&self) {
        {
            let mut queue = lock(&self.queue);
            self.closed.store(true, Ordering::Release);
            queue.clear();
        }
        let ids: Vec<u64> = lock(&self.slots).keys().copied().collect();
        ids.into_iter().for_each(|id| {
            self.cancel(id);
        });
    }

    pub fn forward(&self, task: &Arc<Slot>, request: &[u8], bulk: &[u8], deadline: Option<Instant>) -> Result<(Vec<u8>, Bulk), String> {
        let (reply, answer) = channel();
        {
            let mut queue = lock(&self.queue);
            if self.closed.load(Ordering::Acquire) {
                return Err(STOPPED.into());
            }
            if task.project_closed() {
                return Err(PROJECT_CLOSED.into());
            }
            if task.cancelled() {
                return Err("cancelled".into());
            }
            queue.push_back(Forwarded { task: task.clone(), request: request.to_vec(), bulk: bulk.to_vec(), deadline, reply });
        }
        match deadline {
            Some(deadline) => answer.recv_timeout(deadline.saturating_duration_since(Instant::now())).map_err(|e| e.to_string()),
            None => answer.recv().map_err(|_| "cancelled".into()),
        }
    }

    pub fn take_queue(&self) -> Vec<Forwarded> {
        lock(&self.queue).drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use craft_plugin::TaskStatus;

    use super::Tasks;

    #[test]
    fn a_task_whose_project_closed_is_cancelled_and_its_requests_fail_with_a_clear_error() {
        let tasks = Tasks::default();
        tasks.know(vec!["edit".into()]);
        let closed = Arc::new(AtomicBool::new(false));
        let (bound, slot) = tasks.add("edit", Some(closed.clone())).unwrap();
        let (free, _) = tasks.add("edit", None).unwrap();
        closed.store(true, Ordering::Release);
        assert_eq!(tasks.forward(&slot, b"{}", &[], None).err(), Some("the project this task started in was closed".to_string()));
        tasks.cancel_orphans();
        slot.finish(Ok(serde_json::Value::Null));
        let status = |id: u64| tasks.list().into_iter().find(|state| state.id == id).map(|state| state.status);
        assert_eq!(status(bound), Some(TaskStatus::Cancelled));
        assert_eq!(status(free), Some(TaskStatus::Running));
    }

    #[test]
    fn a_task_whose_project_closed_starts_no_child_and_does_not_finish_as_done_before_the_next_pump() {
        let tasks = Tasks::default();
        tasks.know(vec!["edit".into()]);
        let closed = Arc::new(AtomicBool::new(false));
        let (id, slot) = tasks.add("edit", Some(closed.clone())).unwrap();
        closed.store(true, Ordering::Release);
        assert_eq!(tasks.add("edit", slot.project()).err(), Some("the project this task started in was closed".to_string()));
        slot.finish(Ok(serde_json::json!({"edited": true})));
        let state = tasks.get(id).unwrap().state();
        assert_eq!((state.status, state.result), (TaskStatus::Cancelled, None));
        assert_eq!(tasks.list().len(), 1);
    }
}
