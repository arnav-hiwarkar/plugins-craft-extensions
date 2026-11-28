use serde::{Deserialize, Serialize};

use crate::wire::{AppEvent, Context, MIN_TIMER_MS, Timer};

/// Why the app called a command, listener or timer, and what the user had in front of them at that moment.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Invoke {
    pub from: Trigger,
    pub comp: Option<CompId>,
    pub layers: Vec<LayerId>,
    pub keys: Vec<KeyRef>,
    pub time: f64,
    pub args: serde_json::Value,
}

/// What started a call: a menu, a context menu over one part of the app, a shortcut, the toolbar, automation
/// passing `args`, an app event a listener asked for, or one of the plugin's timers.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    #[default]
    Menu,
    Context(Context),
    Shortcut,
    Toolbar,
    Automation,
    Event(AppEvent),
    Timer(String),
}

/// A composition, numbered by the app.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct CompId(pub u64);

/// A layer, numbered by the app; the number stays the same when the layer moves or is renamed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(transparent)]
pub struct LayerId(pub u64);

/// Something that exists already, or the result of an earlier step of the same edit (`{"made": step}`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum Ref<T> {
    Id(T),
    Made { made: u32 },
}

/// A property of a layer.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropRef {
    pub layer: Ref<LayerId>,
    pub path: PropPath,
}

/// Steps from a layer down to one property: ids such as `transform` and `opacity`, stable effect uids, or the nth child.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[serde(transparent)]
pub struct PropPath(pub Vec<PropSeg>);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum PropSeg {
    Id(String),
    Uid(u64),
    Nth(u32),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KeyRef {
    pub prop: PropRef,
    pub index: u32,
}

impl Timer {
    pub(crate) fn check_plugin_timer(&self) -> Result<(), String> {
        match (self.name.is_empty(), self.ms < MIN_TIMER_MS) {
            (true, _) => Err("a timer declared with .every(..) needs a name".into()),
            (_, true) => Err(format!(
                "timer `{}` runs every {} ms; the app runs timers at most every {MIN_TIMER_MS} ms, so ask for {MIN_TIMER_MS} or more",
                self.name, self.ms
            )),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Plugin;
    use crate::wire::MIN_TIMER_MS;

    #[test]
    fn a_timer_below_the_minimum_is_refused() {
        let every = |ms| Plugin::new().every("autosave", ms, |_| Ok(())).contributions().check();
        assert_eq!(every(MIN_TIMER_MS), Ok(()));
        let refused = every(MIN_TIMER_MS - 1).unwrap_err();
        assert!(refused.contains("autosave") && refused.contains(&MIN_TIMER_MS.to_string()), "{refused}");
        assert!(Plugin::new().every("", MIN_TIMER_MS, |_| Ok(())).contributions().check().is_err());
    }
}
