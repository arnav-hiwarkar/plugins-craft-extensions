use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::Value;

use crate::host::Ticket;

const RECHECK: Duration = Duration::from_millis(10);

/// The host calls an app answers later: it issues a [`Ticket`] for each one and answers it when the window
/// closes, and the plugin's lane thread waits for that answer. One table per [`crate::lifecycle::Lifecycle`].
#[derive(Clone, Default)]
pub struct Tickets(Arc<Table>);

#[derive(Default)]
struct Table {
    open: Mutex<Open>,
    answered: Condvar,
}

#[derive(Default)]
struct Open {
    next: u64,
    replies: HashMap<u64, Option<Result<Value, String>>>,
}

impl Tickets {
    fn open(&self) -> MutexGuard<'_, Open> {
        self.0.open.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A new ticket for a call the app will answer later.
    pub fn issue(&self) -> Ticket {
        let mut open = self.open();
        open.next += 1;
        let ticket = open.next;
        open.replies.insert(ticket, None);
        Ticket(ticket)
    }

    /// Answers `ticket`; an unknown or already answered ticket is ignored.
    pub fn answer(&self, ticket: Ticket, reply: Result<Value, String>) {
        if let Some(waiting @ None) = self.open().replies.get_mut(&ticket.0) {
            *waiting = Some(reply);
        }
        self.0.answered.notify_all();
    }

    /// Waits for the answer to `ticket` until `gone` says the plugin stopped or its project closed.
    pub(crate) fn wait(&self, ticket: Ticket, gone: &dyn Fn() -> bool) -> Result<Value, String> {
        let mut open = self.open();
        loop {
            match open.replies.get(&ticket.0) {
                None => return Err(format!("the app answered with ticket {}, which it never issued", ticket.0)),
                Some(Some(_)) => return open.replies.remove(&ticket.0).flatten().unwrap_or_else(|| Err("cancelled".into())),
                Some(None) if gone() => {
                    open.replies.remove(&ticket.0);
                    return Err("cancelled".into());
                }
                Some(None) => {
                    open = self.0.answered.wait_timeout(open, RECHECK).map_or_else(|poisoned| poisoned.into_inner().0, |(open, _)| open);
                }
            }
        }
    }
}
