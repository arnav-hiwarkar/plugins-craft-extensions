# Build and check a plugin outside EffectCraft

Install the WebAssembly target and put `craft-ext` on your path. Create the example plugin from an empty directory.

```sh
rustup target add wasm32-unknown-unknown
craft-ext new demo
craft-ext build demo
craft-ext check demo
```

`craft-ext new`, and `craft-ext pin <rev>`, record a kit commit only when it is on a remote branch and the kit checkout has no uncommitted changes. The checkout is the one `craft-ext` was built from, or the one `--kit DIR` names; `--allow-unpublished` records the commit anyway.

The build writes `demo/plugin.wasm` and `demo/com.example.demo-0.1.0.craftplugin`. The check renders the `tint-white` fixture and compares the result with its expected image.

## Add a fixture

Create a directory such as `demo/fixtures/full-strength/` with an `input.png` and a `params.json`. Set `effect` to the ID returned by the plugin's effect spec. Use `params` for parameter overrides.

```json
{
  "effect": "demo",
  "params": { "amount": 100.0, "tint": [1.0, 0.5, 0.25, 1.0] },
  "tolerance": 0
}
```

For a generator, supply `"size": [320, 180]` in `params.json` in place of `input.png`. Omit `params` to use effect defaults. Omit `tolerance` for an exact comparison of the testing host's 8-bit RGBA output. Set a tolerance from 0 to 255 to allow that much difference in each channel.

Supply an `expected.png` in the fixture directory or run `craft-ext check --bless demo` to create it before comparing.

## Record the expected image

```sh
craft-ext check --bless demo
craft-ext check demo
```

Bless replaces `expected.png` in each fixture. Review the output images before committing them. If a check fails to compare a rendered image, it reports the plugin ID, effect ID, fixture name, and `fixture compare` phase. Inspect `actual.png` and `diff.png` in the fixture directory. Red pixels mark differences beyond the tolerance.

## Pack the current build

```sh
craft-ext pack demo
```

Pack uses the WebAssembly file and assets referenced by `plugin.json`. Keep fixture files in your source project.

## Test a panel

`TestPlugin::panel` opens a panel through the same scheduler the app runs (`Retained`), with a simulated clock. Each helper queues the input the app would send, then runs calls until the panel is idle. Events made while a call is held coalesce as they do in the app, timers fire by simulated time, and a panel sees the app state it subscribes to on the call after it subscribes.

Find widgets by their text or by their `@key`. Lists, canvases, frames and drop targets are found by their order in the panel, from 0.

```rust
use craft_plugin::AppEvent;
use craft_plugin_host::testing::TestPlugin;

#[test]
fn the_export_button_needs_a_name_and_says_it_started() {
    let plugin = TestPlugin::of(plugin);
    let mut panel = plugin.panel("export").unwrap();
    assert!(panel.texts().contains(&"Give the file a name".to_string()));
    panel.click("Export at 1x").unwrap();
    assert_eq!(panel.calls(), 2, "a click on a nameless export does nothing but redraw");
    panel.type_text("@export.name_hint", "shot-12").unwrap();
    panel.click("Export at 1x").unwrap();
    assert!(panel.find("Working…").is_some());
}

#[test]
fn a_panel_that_follows_selection_sees_it_when_opened() {
    let plugin = TestPlugin::of(plugin);
    let selected = AppEvent::Selection { layers: vec![7], properties: vec![], keyframes: 0 };
    let panel = plugin.panel("follow").unwrap().with_state(&[selected]).unwrap();
    assert!(panel.texts().contains(&"1 layer".to_string()));
}
```

| Helper | Sends |
|---|---|
| `click`, `send` | a click or any event to the widget with that label |
| `type_text` | text to the text field with that hint |
| `select`, `activate`, `list_event` | a list event to the nth list |
| `pointer` | a pointer event to the nth canvas |
| `pick`, `pick_panel_menu` | a menu item |
| `drop_files` | files dropped on the nth drop target |
| `press` | a chord the panel declared with `.keys(..)` |
| `app_event`, `with_state` | the app state; only subscribed topics reach the panel |
| `advance` | simulated time, firing due timers in order |
| `held` | runs the closure while a call is in flight |

`calls()` counts plugin calls, so a test can check that nothing calls the panel more than it should.

To paint a panel's tree headless with the real painter, add `craft-plugin-ui` with the `testing` feature as a dev-dependency and call `craft_plugin_ui::testing::painted(panel.widgets(), [320.0, 480.0])`. The returned kittest harness exposes the AccessKit tree for queries and snapshots, and its state holds the events the painter sent.
