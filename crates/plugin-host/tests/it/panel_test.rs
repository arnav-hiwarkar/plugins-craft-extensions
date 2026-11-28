use craft_plugin::{AppEvent, PointerPhase, Widget};
use craft_plugin_host::Bundle;
use craft_plugin_host::testing::{PanelTest, TestPlugin, json};

use super::{Kind, bundle};

const EXPORT_EN: &str = r#"{"export.title": "Export", "export.name_hint": "File name", "export.scale": "Scale",
    "export.need_name": "Give the file a name", "export.go": "Export at {0}x", "export.working": "Working…"}"#;

fn probe() -> (tempfile::TempDir, TestPlugin) {
    let (dir, _) = bundle(Kind::Wasm, &[]);
    let path = dir.path().join("plugin.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    manifest["strings"] = json!({"en": "strings/en.json"});
    std::fs::write(&path, manifest.to_string()).unwrap();
    std::fs::create_dir_all(dir.path().join("strings")).unwrap();
    std::fs::write(dir.path().join("strings/en.json"), EXPORT_EN).unwrap();
    let plugin = TestPlugin::load(&Bundle::open(dir.path()).unwrap()).unwrap();
    (dir, plugin)
}

fn said(panel: &PanelTest, start: &str) -> String {
    panel.texts().into_iter().find(|text| text.starts_with(start)).unwrap_or_default()
}

#[test]
fn the_export_button_needs_a_name_and_says_it_started() {
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("export").unwrap();
    assert!(panel.texts().contains(&"Give the file a name".to_string()), "{:?}", panel.texts());
    panel.click("Export at 1x").unwrap();
    assert_eq!(panel.calls(), 2, "a click on a nameless export does nothing but redraw");
    assert!(panel.find("@export.working").is_none());
    panel.type_text("@export.name_hint", "shot-12").unwrap();
    panel.click("Export at 1x").unwrap();
    assert!(panel.find("Working…").is_some(), "{:?}", panel.texts());
    assert!(panel.find("@export.need_name").is_none(), "{:?}", panel.texts());
}

#[test]
fn a_panel_that_follows_selection_sees_it_when_opened() {
    let (_bundle, plugin) = probe();
    let selected = AppEvent::Selection { layers: vec![craft_plugin::NodeRef(7)], properties: vec![], keyframes: 0 };
    let closed = plugin.panel("follow").unwrap();
    assert_eq!(said(&closed, "select"), "select a layer");
    let panel = plugin.panel("follow").unwrap().with_state(&[selected]).unwrap();
    assert!(panel.texts().contains(&"1 layer".to_string()), "{:?}", panel.texts());
    assert_eq!(panel.calls(), 2, "the state reaches the panel in one more call and no third");
}

#[test]
fn a_panel_that_subscribes_again_sees_the_state_the_app_reached_meanwhile() {
    let (_bundle, plugin) = probe();
    let one = AppEvent::Selection { layers: vec![craft_plugin::NodeRef(7)], properties: vec![], keyframes: 0 };
    let mut panel = plugin.panel("follow").unwrap().with_state(&[one]).unwrap();
    panel.send("Paused", craft_plugin::UiEventKind::Bool(true)).unwrap();
    let paused = panel.calls();
    panel
        .app_event(AppEvent::Selection { layers: vec![craft_plugin::NodeRef(7), craft_plugin::NodeRef(8)], properties: vec![], keyframes: 0 })
        .unwrap();
    assert_eq!((panel.calls(), said(&panel, "1 ")), (paused, "1 layer".to_string()), "an unsubscribed panel is not called");
    panel.send("Paused", craft_plugin::UiEventKind::Bool(false)).unwrap();
    assert_eq!(said(&panel, "2 "), "2 layers");
    assert_eq!(panel.calls(), paused + 2, "the call that subscribes, then one that carries the current selection");
}

#[test]
fn pointer_moves_during_a_held_call_reach_the_panel_coalesced() {
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("sketch").unwrap();
    let before = panel.calls();
    panel
        .held(|panel| {
            (0..10).try_for_each(|x| panel.pointer(0, [x as f32, 5.0], PointerPhase::Hover))?;
            assert_eq!(panel.calls(), before, "no call starts while one is held");
            Ok(())
        })
        .unwrap();
    assert_eq!(said(&panel, "moves"), "moves per call [1]");
    assert_eq!(panel.calls(), before + 2, "the held call, then one call that carries the moves");
    (0..3).try_for_each(|x| panel.pointer(0, [x as f32, 5.0], PointerPhase::Hover)).unwrap();
    assert_eq!(said(&panel, "moves"), "moves per call [1, 1, 1, 1]", "moves made while idle each reach a call");
}

#[test]
fn a_repeating_timer_fires_by_simulated_time() {
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("ticker").unwrap();
    panel.advance(99).unwrap();
    assert_eq!(said(&panel, "ticks"), "ticks 0 once false");
    let quiet = panel.calls();
    panel.advance(1).unwrap();
    assert_eq!(said(&panel, "ticks"), "ticks 1 once false");
    assert_eq!(panel.calls(), quiet + 1);
    panel.advance(250).unwrap();
    assert_eq!(said(&panel, "ticks"), "ticks 3 once true");
    panel.advance(1_000).unwrap();
    assert_eq!(said(&panel, "ticks"), "ticks 13 once true", "a repeating timer fires once per interval and a one-shot only once");
}

#[test]
fn rows_are_selected_and_activated_and_files_dropped_through_the_scheduler() {
    let (_bundle, plugin) = probe();
    let mut files = plugin.panel("files").unwrap();
    files.select(0, &[3]).unwrap();
    let selected = files.widgets().iter().find_map(|widget| if let Widget::List { selected, .. } = widget { Some(selected.clone()) } else { None });
    assert_eq!(selected, Some(vec![3]));
    let mut sketch = plugin.panel("sketch").unwrap();
    sketch.drop_files(0, &["/shots/a.png", "/shots/b.png"]).unwrap();
    assert_eq!(said(&sketch, "dropped"), r#"dropped ["/shots/a.png", "/shots/b.png"]"#);
    assert_eq!(sketch.drop_files(1, &[]).unwrap_err(), "panel `sketch` shows 1 drop targets, so it has no drop target 1");
    let mut tree = plugin.panel("tree").unwrap();
    tree.activate(1, 4).unwrap();
    assert!(tree.texts().contains(&"activated take 4".to_string()), "{:?}", tree.texts());
}
