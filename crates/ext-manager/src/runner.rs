use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use crate::{Action, Backend, Effect, Job, JobResult, Model, Outcome};

/// How long the job thread waits for a job before it looks for a change to the store.
const POLL: Duration = Duration::from_secs(1);

enum Event {
    Finished(Outcome),
    Changed,
}

/// Runs a [`Model`]'s jobs on one thread that owns the backend, and watches the store for changes made elsewhere.
///
/// A host applies its own actions and the view's to the model, adds [`Runner::advance`]'s effects each time it
/// draws, and passes them all through [`Runner::run`], which keeps the jobs and returns what the host must do.
/// Dropping the runner lets the jobs already started finish and discards their results.
pub struct Runner {
    jobs: Sender<Job>,
    events: Receiver<Event>,
}

impl Runner {
    /// Starts the job thread. `wake` is called from it whenever [`Runner::advance`] has something new to apply.
    pub fn start(mut backend: Box<dyn Backend + Send>, wake: impl Fn() + Send + 'static) -> Result<Runner, String> {
        let (jobs, queue) = channel::<Job>();
        let (done, events) = channel();
        let work = move || {
            let mut seen = backend.generation();
            loop {
                let event = match queue.recv_timeout(POLL) {
                    Ok(job) => {
                        if job == Job::Load {
                            seen = backend.generation();
                        }
                        Event::Finished(execute(job, backend.as_mut()))
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let now = backend.generation();
                        if now == seen {
                            continue;
                        }
                        seen = now;
                        Event::Changed
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if done.send(event).is_ok() {
                    wake();
                }
            }
        };
        let spawned = std::thread::Builder::new().name("plugin-store-jobs".into()).spawn(work);
        spawned.map_err(|error| format!("the plugin job thread could not start: {error}"))?;
        Ok(Runner { jobs, events })
    }

    /// Applies every job finished since the last call, then a refresh if the store changed elsewhere, and returns
    /// the effects of both.
    pub fn advance(&self, model: &mut Model) -> Vec<Effect> {
        let (mut effects, mut changed) = (Vec::new(), false);
        for event in self.events.try_iter() {
            match event {
                Event::Finished(outcome) => effects.extend(model.apply(Action::Finished(outcome))),
                Event::Changed => changed = true,
            }
        }
        if changed {
            effects.extend(model.apply(Action::Refresh));
        }
        effects
    }

    /// Queues every [`Effect::Work`] for the job thread, in order, and returns the other effects for the host.
    pub fn run(&self, effects: Vec<Effect>) -> Vec<Effect> {
        let host = |effect| match effect {
            Effect::Work(job) => self.jobs.send(job).err().map(|_| Effect::Notice("The plugin job could not start".into())),
            other => Some(other),
        };
        effects.into_iter().filter_map(host).collect()
    }
}

/// Runs `job`, ending it with a failure if the backend panics, so the model stops waiting for it.
fn execute(job: Job, backend: &mut dyn Backend) -> Outcome {
    let asked = job.clone();
    catch_unwind(AssertUnwindSafe(|| job.execute(backend)))
        .unwrap_or_else(|_| Outcome { job: asked, result: JobResult::Done(Err("The plugin job stopped unexpectedly".into())) })
}
