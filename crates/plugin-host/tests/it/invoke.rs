use std::time::Duration;

use craft_plugin::{AppEvent, Context, Invoke, NodeRef, Topic, Trigger};
use craft_plugin_host::testing::TestPlugin;
use serde_json::json;

fn host(plugin: fn() -> craft_plugin::Plugin) -> TestPlugin {
    let manifest =
        craft_plugin::Manifest::parse(r#"{"id": "test.invoke", "name": "Invoke", "version": "1.0.0", "api": 3, "entry": {"wasm": "invoke.wasm"}}"#)
            .unwrap();
    TestPlugin::with_manifest(manifest, plugin()).unwrap()
}

fn clicked() -> craft_plugin::Plugin {
    craft_plugin::Plugin::new().command_on("tag", "Tag Layer", |invoke: &Invoke| {
        let Trigger::Context(Context::Layers) = invoke.from else { return Err("run it from the layers context menu".into()) };
        let layer = invoke.selected.first().ok_or("no layer was right-clicked")?;
        Ok(json!({"layer": layer.0, "comp": invoke.scope.map(|comp| comp.0), "time": invoke.time, "args": invoke.args}))
    })
}

#[test]
fn a_context_menu_command_gets_the_right_clicked_layer() {
    let plugin = host(clicked);
    let invoke = Invoke {
        from: Trigger::Context(Context::Layers),
        scope: Some(NodeRef(2)),
        selected: vec![NodeRef(7)],
        time: 2.5,
        args: json!({"tag": "hero"}),
        ..Invoke::default()
    };
    assert_eq!(plugin.run("tag", invoke), Ok(json!({"layer": 7, "comp": 2, "time": 2.5, "args": {"tag": "hero"}})));
    let from_the_menu = plugin.run("tag", Invoke { selected: vec![NodeRef(7)], ..Invoke::default() }).unwrap_err();
    assert!(from_the_menu.contains("run it from the layers context menu"), "{from_the_menu}");
}

fn listening() -> craft_plugin::Plugin {
    let topic = |invoke: &Invoke| match &invoke.from {
        Trigger::Event(event) => format!("{:?}", event.topic()),
        other => format!("{other:?}"),
    };
    craft_plugin::Plugin::new()
        .on(&[Topic::Selection], move |invoke| {
            craft_plugin::host::log(craft_plugin::LogLevel::Info, format!("picks {}", topic(invoke)));
            Ok(())
        })
        .on(&[Topic::Time, Topic::Selection], move |invoke| {
            craft_plugin::host::log(craft_plugin::LogLevel::Info, format!("clock {}", topic(invoke)));
            Ok(())
        })
        .every("tick", 100, |invoke| {
            craft_plugin::host::log(craft_plugin::LogLevel::Info, format!("{:?}", invoke.from));
            Ok(())
        })
}

#[test]
fn a_listener_gets_only_its_topics_and_a_timer_runs_by_name() {
    let plugin = host(listening);
    plugin.event(AppEvent::Comp { comp: Some(NodeRef(1)) }).unwrap();
    plugin.event(AppEvent::Selection { layers: vec![NodeRef(2)], properties: vec![], keyframes: 0 }).unwrap();
    plugin.event(AppEvent::Time { comp: NodeRef(1), time: 0.5 }).unwrap();
    assert_eq!(plugin.timer("tick"), Ok(true));
    assert!(plugin.timer("tock").is_err());
    let logs: Vec<String> = plugin.logs().into_iter().filter(|line| !line.contains("failed")).collect();
    assert_eq!(logs, ["picks Selection", "clock Selection", "clock Time", r#"Timer("tick")"#]);
}

#[test]
fn a_timer_below_the_minimum_is_refused_and_due_timers_fire_once() {
    let every = |ms| craft_plugin::Plugin::new().every("autosave", ms, |_| Ok(())).contributions().check();
    assert_eq!(every(craft_plugin::MIN_TIMER_MS), Ok(()));
    let refused = every(craft_plugin::MIN_TIMER_MS - 1).unwrap_err();
    assert!(refused.contains("autosave") && refused.contains(&craft_plugin::MIN_TIMER_MS.to_string()), "{refused}");
    let plugin = host(listening);
    let due = |ms| plugin.plugin().due_timers(Duration::from_millis(ms));
    assert_eq!(due(0), Vec::<String>::new(), "the first call starts the clock");
    assert_eq!(due(1000), ["tick"], "once, however many ticks passed");
    assert_eq!(due(1050), Vec::<String>::new());
}

#[test]
fn a_misplaced_modifier_is_a_load_error_naming_it() {
    let manifest = craft_plugin::Manifest::parse(
        r#"{"id": "test.misplaced", "name": "Misplaced", "version": "1.0.0", "api": 3, "entry": {"wasm": "misplaced.wasm"}}"#,
    )
    .unwrap();
    let plugin = craft_plugin::Plugin::new().icon("list").command("tag", "Tag Layer", || Ok(()));
    let Err(error) = TestPlugin::with_manifest(manifest, plugin) else { panic!("a plugin with a misplaced modifier loaded") };
    assert!(error.starts_with("the plugin could not be loaded: `.icon(..)`"), "{error}");
    assert!(error.contains("panel, command or tool"), "{error}");
}
