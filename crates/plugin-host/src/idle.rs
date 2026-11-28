use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use craft_plugin::{MIN_TIMER_MS, Timer};

struct Slot {
    name: String,
    interval: Duration,
    due: Option<Duration>,
}

#[derive(Default)]
pub(crate) struct Idle {
    slots: Mutex<Vec<Slot>>,
    running: Mutex<BTreeSet<String>>,
}

pub(crate) struct Running<'a> {
    idle: &'a Idle,
    name: String,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Ok(mut running) = self.idle.running.lock() {
            running.remove(&self.name);
        }
    }
}

impl Idle {
    pub(crate) fn new(timers: &[Timer]) -> Idle {
        let slots = timers
            .iter()
            .map(|timer| Slot { name: timer.name.clone(), interval: Duration::from_millis(u64::from(timer.ms.max(MIN_TIMER_MS))), due: None })
            .collect();
        Idle { slots: Mutex::new(slots), running: Mutex::default() }
    }

    pub(crate) fn next_due(&self) -> Option<Duration> {
        let slots = self.slots.lock().ok()?;
        slots.iter().map(|slot| slot.due.unwrap_or(Duration::ZERO)).min()
    }

    pub(crate) fn due(&self, now: Duration) -> Vec<String> {
        let (Ok(mut slots), Ok(running)) = (self.slots.lock(), self.running.lock()) else { return Vec::new() };
        let mut fired = Vec::new();
        for slot in slots.iter_mut() {
            match slot.due {
                None => slot.due = Some(now + slot.interval),
                Some(due) if due <= now => {
                    let missed = (now - due).as_nanos() / slot.interval.as_nanos().max(1) + 1;
                    slot.due = Some(due + slot.interval * u32::try_from(missed).unwrap_or(u32::MAX));
                    if !running.contains(&slot.name) {
                        fired.push(slot.name.clone());
                    }
                }
                Some(_) => {}
            }
        }
        fired
    }

    pub(crate) fn declared(&self, name: &str) -> bool {
        self.slots.lock().is_ok_and(|slots| slots.iter().any(|slot| slot.name == name))
    }

    pub(crate) fn start(&self, name: &str) -> Option<Running<'_>> {
        let mut running = self.running.lock().ok()?;
        running.insert(name.to_string()).then(|| Running { idle: self, name: name.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn a_timer_fires_once_however_many_ticks_it_missed_and_not_while_it_runs() {
        let idle = Idle::new(&[Timer { name: "save".into(), ms: 100, repeat: true }]);
        assert_eq!(idle.due(ms(0)), Vec::<String>::new());
        assert_eq!(idle.due(ms(99)), Vec::<String>::new());
        assert_eq!(idle.due(ms(1050)), ["save"]);
        assert!(idle.next_due() > Some(ms(1050)));
        let running = idle.start("save");
        assert!(running.is_some() && idle.start("save").is_none());
        assert_eq!(idle.due(ms(1200)), Vec::<String>::new());
        drop(running);
        assert_eq!(idle.due(ms(1300)), ["save"]);
    }
}
