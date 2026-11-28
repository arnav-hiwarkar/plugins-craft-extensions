use std::sync::mpsc;
use std::time::Duration;

use craft_plugin::invoke::LayerId;
use craft_plugin::{AppEvent, Context, Invoke, Topic, Trigger};
use craft_plugin_host::{Host, Limits, Plugin};
use serde_json::json;

use crate::{Kind, Recorder, load};

fn in_process(id: &str, plugin: craft_plugin::Plugin) -> (tempfile::TempDir, Plugin) {
    let dir = tempfile::tempdir().unwrap();
    let manifest = serde_json::from_value(json!({"id": id, "name": "Idle", "version": "1.0.0", "api": 2, "entry": {"wasm": "idle.wasm"}})).unwrap();
    let plugin = Plugin::in_process(manifest, plugin, dir.path().into(), dir.path().join("data"), Limits::default()).unwrap();
    (dir, plugin)
}

#[derive(Default)]
struct Notes(Vec<String>);

impl Host for Notes {
    fn notify(&mut self, message: &str) {
        self.0.push(message.to_string());
    }
}

#[test]
fn a_command_receives_the_clicked_layers_and_args_and_returns_its_value() {
    let loaded = load(Kind::Wasm, &[]);
    let invoke = Invoke {
        from: Trigger::Context(Context::Layers),
        layers: vec![LayerId(7), LayerId(3)],
        time: 2.5,
        args: json!({"strength": 40}),
        ..Invoke::default()
    };
    let reply = loaded.plugin.run_command(&mut Recorder::default(), "clicked", invoke).unwrap();
    assert_eq!(reply, json!({"from": {"context": "layers"}, "layers": [7, 3], "strength": 40, "time": 2.5}));
    let plain = loaded.plugin.run_command(&mut Recorder::default(), "clicked", Invoke::default()).unwrap();
    assert_eq!(plain, json!({"from": "menu", "layers": [], "strength": null, "time": 0.0}));
}

#[test]
fn a_listener_gets_only_its_topics() {
    let topic = |invoke: &Invoke| match &invoke.from {
        Trigger::Event(event) => format!("{:?}", event.topic()),
        other => format!("{other:?}"),
    };
    let plugin = craft_plugin::Plugin::new()
        .on(&[Topic::Selection], move |invoke| {
            craft_plugin::host::notify(format!("picks {}", topic(invoke)));
            Ok(())
        })
        .on(&[Topic::Time, Topic::Selection], move |invoke| {
            craft_plugin::host::notify(format!("clock {}", topic(invoke)));
            Ok(())
        });
    let (_dir, plugin) = in_process("test.listen", plugin);
    assert_eq!(plugin.contributions().listens, [Topic::Selection, Topic::Time]);
    let mut notes = Notes::default();
    plugin.event(&mut notes, AppEvent::Comp { comp: Some(1) }, Invoke::default()).unwrap();
    assert!(notes.0.is_empty(), "{:?}", notes.0);
    plugin.event(&mut notes, AppEvent::Selection { layers: vec![2], properties: vec![], keyframes: 0 }, Invoke::default()).unwrap();
    plugin.event(&mut notes, AppEvent::Time { comp: 1, time: 0.5 }, Invoke::default()).unwrap();
    assert_eq!(notes.0, ["picks Selection", "clock Selection", "clock Time"]);
}

struct Held {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl Host for Held {
    fn notify(&mut self, _message: &str) {
        let _ = self.entered.send(());
        let _ = self.release.recv();
    }
}

#[test]
fn a_slow_timer_never_runs_twice_at_once_and_drops_ticks() {
    let plugin = craft_plugin::Plugin::new().every("slow", 100, |invoke| {
        craft_plugin::host::notify(format!("{:?}", invoke.from));
        Ok(())
    });
    let (_dir, plugin) = in_process("test.timer", plugin);
    assert_eq!(plugin.due_timers(Duration::ZERO), Vec::<String>::new());
    assert_eq!(plugin.due_timers(Duration::from_secs(1)), ["slow"]);
    let (entered, entered_rx) = mpsc::channel();
    let (release, release_rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| plugin.timer(&mut Held { entered, release: release_rx }, "slow", Invoke::default()));
        entered_rx.recv().unwrap();
        let mut notes = Notes::default();
        assert_eq!(plugin.timer(&mut notes, "slow", Invoke::default()), Ok(false));
        assert_eq!(plugin.due_timers(Duration::from_secs(10)), Vec::<String>::new());
        assert!(notes.0.is_empty());
        release.send(()).unwrap();
        assert_eq!(slow.join().unwrap(), Ok(true));
    });
    assert_eq!(plugin.due_timers(Duration::from_secs(20)), ["slow"]);
    let mut notes = Notes::default();
    assert_eq!(plugin.timer(&mut notes, "slow", Invoke::default()), Ok(true));
    assert_eq!(notes.0, [format!("{:?}", Trigger::Timer("slow".into()))]);
    assert!(plugin.timer(&mut notes, "fast", Invoke::default()).is_err());
}
