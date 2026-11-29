use std::collections::BTreeMap;

use craft_plugin::doc::LayerKind;
use craft_plugin::doc_core::{self, DocEdit, DocInfo, DocOp, DocRead, DocValue, NodeRef};
use craft_plugin::{
    AudioRequest, Camera, Channel, Cx, Effect, EffectSpec, Frame, Invoke, LayerPlacement, MAX_DATA_VALUE, MaskMode, MaskPath, Overlay, PanelPlace,
    Param, Place, Read, Scene, Shape, ToolEventKind, UiEventKind, Value, host,
};
use craft_plugin_host::testing::{FakeDoc, Pattern, Picture, RENDER_LAYER, TestPlugin, check_frame, json, pointer, updating_frames};
use craft_plugin_host::{AuxPlanes, Bundle, PluginError, Samples};

use super::{Kind, bundle};

fn probe() -> (tempfile::TempDir, TestPlugin) {
    let (dir, bundle) = bundle(Kind::Wasm, &["document.write"]);
    let plugin = TestPlugin::load(&bundle).unwrap();
    (dir, plugin)
}

#[test]
fn a_stored_frame_passes_and_a_changed_render_writes_the_actual_and_a_difference_image_under_target() {
    let (_bundle, plugin) = probe();
    let work = tempfile::tempdir().unwrap();
    let full = plugin.render("invert").on(Pattern::Checker).size(64, 32);
    full.run().unwrap().save(&work.path().join("tests/frames/invert.png")).unwrap();
    assert_eq!(check_frame(work.path(), "invert", &full), Ok(()));

    let half = plugin.render("invert").on(Pattern::Checker).size(64, 32).set("amount", 0.5);
    let error = check_frame(work.path(), "invert", &half).unwrap_err();
    assert!(error.contains("2048 of 2048 pixels are off by more than 1/255 (largest 128/255, first at (0, 0))"), "{error}");
    assert!(error.contains("UPDATE_FRAMES=1"), "{error}");
    let actual = Picture::open(&work.path().join("target/frames/invert.actual.png")).unwrap();
    assert_eq!(actual.at(0, 0), [128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0]);
    let difference = Picture::open(&work.path().join("target/frames/invert.diff.png")).unwrap();
    assert_eq!(difference.at(5, 5), [1.0, 0.0, 0.0, 1.0]);

    assert_eq!(check_frame(work.path(), "invert", &full), Ok(()));
    assert!(!work.path().join("target/frames/invert.diff.png").exists());
    assert_eq!(std::fs::read_dir(work.path().join("tests/frames")).unwrap().count(), 1);
}

#[test]
fn a_pointwise_effect_that_changes_its_rows_in_place_renders_the_same_in_bands_as_whole() {
    let (_bundle, plugin) = probe();
    let picture = plugin.render("halve").on(Pattern::Checker).size(40, 257).run().unwrap();
    let (half, dark) = ([0.5, 0.5, 0.5, 1.0], [0.0, 0.0, 0.0, 1.0]);
    assert_eq!([(0, 200), (39, 200), (0, 230), (39, 230)].map(|(x, y)| picture.at(x, y)), [half, dark, dark, half]);
}

#[test]
fn only_update_frames_set_to_1_updates_stored_frames() {
    let asked = [None, Some("0"), Some("false"), Some("yes"), Some(""), Some("1")];
    assert_eq!(asked.map(|value| updating_frames(value.map(std::ffi::OsStr::new))), [false, false, false, false, false, true]);
}

#[test]
fn a_frame_name_that_is_not_a_plain_stem_is_refused_and_nothing_is_written() {
    let (_bundle, plugin) = probe();
    let work = tempfile::tempdir().unwrap();
    let render = plugin.render("invert").on(Pattern::Checker).size(8, 8);
    for name in ["../preview", "full.actual", "a/b", ""] {
        let error = check_frame(work.path(), name, &render).unwrap_err();
        assert_eq!(error, format!("frame name `{name}` must be a plain name of letters, digits, `-` and `_`, such as `full`"));
    }
    assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_stored_frame_that_is_a_link_is_refused_and_its_target_is_not_written() {
    let (_bundle, plugin) = probe();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join("tests/frames")).unwrap();
    let link = work.path().join("tests/frames/full.png");
    std::os::unix::fs::symlink(outside.path().join("victim.png"), &link).unwrap();
    let error = check_frame(work.path(), "full", &plugin.render("invert").on(Pattern::Checker).size(8, 8)).unwrap_err();
    assert_eq!(error, format!("{} is a link; stored frames must be plain files", link.display()));
    assert!(!outside.path().join("victim.png").exists());
}

#[test]
fn a_misspelt_parameter_or_effect_names_what_the_plugin_has() {
    let (_bundle, plugin) = probe();
    let error = plugin.render("invert").set("amout", 1.0).run().unwrap_err();
    assert_eq!(error, r#"effect `invert` has no parameter `amout`; its parameters are ["amount"]"#);
    let error = plugin.render("invrt").run().unwrap_err();
    assert!(error.starts_with("this plugin has no effect `invrt`; its effects are [\"invert\""), "{error}");
}

#[test]
fn a_panel_is_clicked_by_its_label_and_a_command_is_recorded_with_its_parameters() {
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("counter").unwrap();
    panel.click("Count").unwrap();
    panel.click("Count").unwrap();
    assert!(panel.texts().contains(&"2 clicks at speed 0".to_string()), "{:?}", panel.texts());
    let error = panel.click("Cont").unwrap_err();
    assert!(error.starts_with("panel `counter` shows no widget labelled `Cont`; it shows [\"Count\""), "{error}");
    plugin.command("edit").unwrap();
    assert_eq!(plugin.commands(), [("layer.newNull".to_string(), serde_json::json!({"name": "From Plugin"}))]);
}

#[test]
fn a_failed_call_is_journalled_with_the_call_and_the_effect() {
    let (_bundle, plugin) = probe();
    let error = plugin.render("read-inputs").run().unwrap_err();
    assert_eq!(error, "no matte layer");
    assert_eq!(plugin.logs(), ["render of effect `read-inputs` failed: no matte layer"]);
}

#[test]
fn the_app_can_warn_into_the_plugins_own_log() {
    let (_bundle, plugin) = probe();
    plugin.plugin().warn("effect `invert`: its GPU shader is turned off".into());
    assert_eq!(plugin.logs(), ["effect `invert`: its GPU shader is turned off"]);
}

#[test]
fn a_test_render_clamps_to_the_hard_range_and_refuses_text_for_a_number_like_the_app() {
    let (_bundle, plugin) = probe();
    let render = |amount: f64| plugin.render("invert").on(Pattern::Checker).size(2, 1).set("amount", amount).run().unwrap();
    assert_eq!(render(2.0).pixels, [[0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]]);
    assert_eq!(render(2.0), render(1.0));
    let error = plugin.render("invert").set("amount", "x").run().unwrap_err();
    assert_eq!(error, r#"parameter `amount` takes a number, not the text "x""#);
}

#[test]
fn an_effect_that_changes_with_time_must_say_so() {
    let (_bundle, plugin) = probe();
    assert_eq!(plugin.render("drift").time_check(), Ok(()));
    assert_eq!(plugin.render("invert").time_check(), Ok(()));
    let error = plugin.render("silent-drift").time_check().unwrap_err();
    assert!(error.contains("effect `silent-drift` renders differently at 0 s and at 0.5 s") && error.contains("`.time_dependent()`"), "{error}");
}

#[test]
fn an_effect_that_reads_the_scene_at_another_time_without_declaring_other_frames_fails_and_says_what_to_declare() {
    let (_bundle, plugin) = probe();
    let error = plugin.render("scene-later").size(8, 8).run().unwrap_err();
    assert!(error.contains("effect `scene-later` must declare `.reads_other_frames()`"), "{error}");
}

#[test]
fn a_gradient_past_the_stop_limit_reaches_the_plugin_cut_and_is_warned_about_once_per_value() {
    let (_bundle, plugin) = probe();
    let ramp = |count: usize| craft_plugin::Gradient {
        colors: (0..count).map(|i| (i as f64 / 69.0, [i as f64 / 69.0, 0.0, 0.0, 1.0])).collect(),
        opacities: vec![(0.0, 1.0), (1.0, 1.0)],
    };
    let red = |count: usize| plugin.render("ramp").size(1, 1).set("ramp", ramp(count)).set("at", 1.0).float().run().unwrap().at(0, 0)[0];
    assert_eq!(red(70), 63.0 / 69.0);
    assert_eq!(red(70), 63.0 / 69.0);
    let warning =
        "effect `ramp`: gradient parameter `ramp` has 6 stops beyond the limit of 64; the plugin received only the first 64 colour and opacity stops";
    assert_eq!(plugin.logs(), [warning]);
    assert_eq!(red(64), 63.0 / 69.0);
    assert_eq!(red(71), 63.0 / 69.0);
    let second = warning.replace("has 6 stops", "has 7 stops");
    assert_eq!(plugin.logs(), [warning, second.as_str()]);
}

#[test]
fn an_effect_at_state_version_1_moves_a_value_saved_under_its_old_name_and_leaves_newer_values_alone() {
    let (_bundle, plugin) = probe();
    let saved = BTreeMap::from([("amt".to_string(), Value::Number(0.25)), ("unknown".to_string(), Value::Bool(true))]);
    let migrated = plugin.migrate("renamed", 0, saved.clone()).unwrap();
    assert_eq!(migrated, BTreeMap::from([("strength".to_string(), Value::Number(0.25)), ("unknown".to_string(), Value::Bool(true))]));
    assert_eq!(plugin.migrate("renamed", 1, saved.clone()).unwrap(), saved);
    assert_eq!(plugin.migrate("invert", 0, saved.clone()).unwrap(), saved);
}

#[test]
fn a_generator_that_reports_a_drawn_rectangle_renders_as_a_whole_frame_with_the_rest_transparent() {
    let (_bundle, plugin) = probe();
    let picture = plugin.render("sprite").size(400, 300).set("drawn", true).run().unwrap();
    assert_eq!((picture.width, picture.height), (400, 300));
    assert_eq!(picture.at(0, 0), [0.0; 4]);
    assert_eq!(picture.at(99, 150), [0.0; 4]);
    assert_eq!(picture.at(100, 50), [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn a_test_serves_its_own_frames_and_layer_data_and_can_cancel_a_task() {
    let (_dir, bundle) = bundle(Kind::Wasm, &["document.read", "document.write"]);
    let plugin = TestPlugin::load(&bundle).unwrap();
    plugin.frames(|request| {
        let side = (40.0 * request.scale) as u32;
        Ok(Picture { width: side, height: side / 2, pixels: vec![[request.time as f32, 0.0, 0.0, 1.0]; (side * side / 2) as usize] })
    });
    let read = plugin.task("frame", json!({"time": 0.5, "scale": 0.5})).unwrap();
    assert_eq!(read, json!({"width": 20, "height": 10, "center": [0.5, 0.0, 0.0, 1.0]}));
    plugin.set_data(Place::OwnLayer, "tint", &[255]).unwrap();
    assert_eq!(plugin.data(Place::Layer(RENDER_LAYER), "tint"), Some(vec![255]));
    let tinted = plugin.render("tinted").on(Pattern::Checker).size(4, 4).run().unwrap();
    assert_eq!(tinted.at(1, 1)[0], 1.0);
    let started = plugin.start("patient", json!({})).unwrap();
    assert!(plugin.cancel(started));
    assert_eq!(plugin.wait(started), Err(format!("task {started} was cancelled")));
}

#[test]
fn the_test_host_refuses_what_the_app_refuses_and_fixtures_can_fail() {
    let (_dir, bundle) = bundle(Kind::Wasm, &["document.read", "document.write"]);
    let plugin = TestPlugin::load(&bundle).unwrap();
    for n in 0..craft_plugin::MAX_DATA_KEYS {
        plugin.set_data(Place::Layer(3), &format!("k{n}"), &[]).unwrap();
    }
    assert!(plugin.set_data(Place::Layer(3), "one-more", &[]).unwrap_err().contains("1024 keys"));
    plugin.set_data(Place::Layer(4), "one-more", &[]).unwrap();
    assert!(plugin.task("frame", json!({"time": 0.0, "scale": 0.0})).unwrap_err().contains("scale above 0"));
    assert!(plugin.task("frame", json!({"time": 0.0, "scale": 1.0, "source": true})).unwrap_err().contains("names its layer"));
    plugin.frames(|_| Err("no layer 9".into()));
    assert_eq!(plugin.task("frame", json!({"time": 0.0, "scale": 1.0})), Err("no layer 9".into()));
    plugin.reply("layer.newNull", |_| Err("the composition is gone".into()));
    assert!(plugin.task("edit", json!({})).unwrap_err().contains("the composition is gone"));
}

#[test]
fn an_effect_reads_the_depth_and_normals_given_with_its_layer_and_nothing_on_a_plain_layer() {
    let (_bundle, plugin) = probe();
    let depth: Vec<f32> = (0..512).map(|i| (i / 2) as f32).collect();
    let normal: Vec<f32> = (0..512).flat_map(|i| [0.0, 0.0, -((i % 2) as f32)]).collect();
    let aux = AuxPlanes { width: 2, height: 256, planes: vec![(Channel::Normal, normal), (Channel::Depth, depth), (Channel::Uv, vec![0.0; 1024])] };
    let read = plugin.render("aux-depth").size(2, 256).aux(aux).float().run().unwrap();
    assert_eq!([read.at(0, 70), read.at(1, 200)], [[70.0 / 1000.0, 0.0, 0.0, 1.0], [200.0 / 1000.0, 1.0, 0.0, 1.0]]);
    let plain = plugin.render("aux-depth").size(3, 2).float().run().unwrap();
    assert_eq!(plain.at(1, 1), [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn the_test_host_gives_coverage_of_the_masks_it_was_given() {
    let (_bundle, plugin) = probe();
    let square = MaskPath::polyline("m", &[[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]], true);
    let cut = MaskPath { mode: MaskMode::Subtract, ..MaskPath::polyline("cut", &[[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0]], true) };
    let render = plugin.render("mask-cover").size(8, 8).float().mask_path(square).mask_path(cut);
    let all = render.clone().run().unwrap();
    assert!(all.at(1, 1)[0] > all.at(3, 3)[0] && all.at(3, 3)[0] == all.at(6, 6)[0], "the cut corner is as bare as outside");
    let second = render.set("path", 2.0).run().unwrap();
    assert!(second.at(3, 3)[0] > second.at(1, 1)[0], "the second mask alone");
}

#[test]
fn the_test_host_gives_the_scene_it_was_given_and_a_camera_centred_on_the_layer_otherwise() {
    let (_bundle, plugin) = probe();
    let camera = |render: craft_plugin_host::testing::Render| {
        let seen = render.size(8, 8).float().run().unwrap();
        (seen.at(0, 0), seen.at(1, 0)[0])
    };
    let (centred, zoom) = camera(plugin.render("scene-camera"));
    assert_eq!((centred[0], centred[1], centred[2] < 0.0, zoom > 0.0), (4.0, 4.0, true, true), "{centred:?} zoom {zoom}");
    let given = Scene { camera: Some(Camera { position: [1.0, 2.0, -3.0], zoom: 5.0, ..Default::default() }), ..Default::default() };
    assert_eq!(camera(plugin.render("scene-camera").scene(given)), ([1.0, 2.0, -3.0, 1.0], 5.0));
    let error = plugin.render("scene-camera").scene(Scene::default()).run().unwrap_err();
    assert!(error.contains("no scene camera"), "{error}");
}

#[test]
fn an_effect_reading_a_channel_it_did_not_declare_fails_and_says_what_to_declare() {
    let (_bundle, plugin) = probe();
    let error = plugin.render("aux-undeclared").size(4, 4).run().unwrap_err();
    assert!(error.contains("effect `aux-undeclared` must declare `.reads_aux([Channel::Uv])`"), "{error}");
}

#[test]
fn a_plan_reads_source_frames_at_other_times_from_the_host_and_must_declare_it() {
    let (_bundle, plugin) = probe();
    let shifted = |shift: f32| {
        let mut picture = Picture::new(64, 48);
        for (i, pixel) in picture.pixels.iter_mut().enumerate() {
            let (x, y) = ((i % 64) as f32 - shift, (i / 64) as f32);
            let v = 0.5 + 0.2 * (0.4 * x).sin() * (0.3 * y).cos() + 0.1 * (0.15 * x + 0.1 * y).sin();
            *pixel = [v, v, v, 1.0];
        }
        picture
    };
    let (now, earlier) = (shifted(3.0), shifted(0.0));
    let frames = move |time: f64| if time < 0.75 { shifted(0.0) } else { shifted(3.0) };
    let rebuilt = plugin.render("rewind").input(now.clone()).source_at(frames).time(1.0).run().unwrap();
    let mean_error = |a: &Picture, b: &Picture| {
        let inner: Vec<f32> = (0..a.pixels.len())
            .filter(|i| (8..56).contains(&(i % 64)) && (8..40).contains(&(i / 64)))
            .map(|i| (a.pixels[i][0] - b.pixels[i][0]).abs())
            .collect();
        inner.iter().sum::<f32>() / inner.len() as f32
    };
    let (to_now, to_earlier) = (mean_error(&rebuilt, &now), mean_error(&rebuilt, &earlier));
    assert!(
        to_now < 0.01 && to_earlier > 10.0 * to_now,
        "the earlier frame warped by the flow matches now ({to_now}), not the earlier frame ({to_earlier})"
    );
    let error = plugin.render("silent-rewind").input(now).time(1.0).run().unwrap_err();
    assert!(error.contains("declare `.reads_other_frames()`"), "{error}");
}

#[test]
fn a_button_press_runs_the_effects_host_commands_and_the_button_sends_no_value_to_a_render() {
    let (_bundle, plugin) = probe();
    plugin.press("switches", "reset").unwrap();
    let paths: Vec<serde_json::Value> = plugin.commands().into_iter().map(|(_, params)| params["path"].clone()).collect();
    assert_eq!(paths, ["effects/@1/softness", "effects/@1/amount"]);
    let error = plugin.render("switches").set("reset", true).run().unwrap_err();
    assert_eq!(error, "parameter `reset` takes no value, as it is a button, not true");
    let error = plugin.press("plain", "go").unwrap_err();
    assert!(error.contains("no `Effect::button`"), "{error}");
}

fn written(overlay: Overlay) -> Vec<String> {
    overlay
        .marks
        .into_iter()
        .filter_map(|mark| match mark.shape {
            Shape::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_sandboxed_panel_sees_a_static_its_command_set_while_its_tool_and_overlay_run_on_instances_of_their_own() {
    let (_bundle, plugin) = probe();
    plugin.command("bump").unwrap();
    plugin.command("bump").unwrap();
    let panel = plugin.panel("shared").unwrap().texts();
    let tool = written(plugin.tool("census", pointer(ToolEventKind::Move, [0.0; 2])).unwrap());
    let overlay = written(plugin.render("peek").overlay().unwrap());
    assert_eq!((panel, tool, overlay), (vec!["shared 2".to_string()], vec!["shared 0".to_string()], vec!["shared 0".to_string()]));
}

#[test]
fn a_tool_reads_the_pen_pressure_tilt_turn_and_end_of_a_move_and_a_mouse_move_has_no_pen() {
    let (_bundle, plugin) = probe();
    let pen = craft_plugin::Pen { pressure: 0.5, tilt: [0.25, -0.5], eraser: true, rotation: 1.25 };
    let drawn = written(
        plugin.tool("stamp", craft_plugin::ToolEvent { pen: Some(pen), pressure: 0.5, ..pointer(ToolEventKind::Move, [40.0, 30.0]) }).unwrap(),
    );
    assert_eq!(drawn, ["Move 40.0 30.0 pen 0.50 0.25 -0.50 turn 1.25 eraser at 0.50"]);
    let drawn = written(plugin.tool("stamp", pointer(ToolEventKind::Move, [50.0, 35.0])).unwrap());
    assert_eq!(drawn, ["Move 40.0 30.0 pen 0.50 0.25 -0.50 turn 1.25 eraser at 0.50", "Move 50.0 35.0"]);
}

#[test]
fn a_tree_panel_opens_folders_from_toggles_and_its_ten_thousand_row_table_builds_only_its_view() {
    use craft_plugin::ListEvent::{Activate, Show, Toggle};
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("tree").unwrap();
    assert_eq!(panel.rows(0).unwrap(), (0, vec!["Folder 0".to_string(), "Folder 1".into(), "Folder 2".into()]));
    panel.list_event(0, Toggle { row: 0, open: true }).unwrap();
    panel.list_event(0, Toggle { row: 1, open: true }).unwrap();
    let shown = ["Folder 0", "Shot 0.0", "Take 0.0.0", "Take 0.0.1", "Shot 0.1", "Folder 1", "Folder 2"];
    assert_eq!(panel.rows(0).unwrap(), (0, shown.map(String::from).to_vec()));
    assert!(panel.texts().contains(&"opened Shot 0.0".to_string()), "{:?}", panel.texts());
    panel.list_event(0, Toggle { row: 0, open: false }).unwrap();
    assert_eq!(panel.rows(0).unwrap().1.len(), 3);
    panel.list_event(1, Show { first: 9_990, count: 10 }).unwrap();
    let (first, rows) = panel.rows(1).unwrap();
    assert_eq!((first, rows.len(), rows[5].as_str()), (9_990, 10, "take 9995\t35.5 s\t*"));
    panel.list_event(1, Activate(9_995)).unwrap();
    assert!(panel.texts().contains(&"activated take 9995".to_string()), "{:?}", panel.texts());
}

#[test]
fn the_probe_take_table_sorts_by_the_clicked_column_flips_on_a_second_click_and_renames_a_take_in_its_sorted_place() {
    use craft_plugin::ListEvent::{Rename, Sort};
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("tree").unwrap();
    let top = |panel: &craft_plugin_host::testing::PanelTest, n: usize| panel.rows(1).unwrap().1[..n].to_vec();
    panel.list_event(1, Sort { column: 2, descending: false }).unwrap();
    assert_eq!(top(&panel, 2), ["take 0\t0.0 s\t*", "take 5\t5.5 s\t*"]);
    panel.list_event(1, Sort { column: 2, descending: true }).unwrap();
    assert_eq!(top(&panel, 2), ["take 9999\t39.9 s\t*****", "take 9994\t34.4 s\t*****"]);
    panel.list_event(1, Sort { column: 0, descending: false }).unwrap();
    assert_eq!(top(&panel, 3), ["take 0\t0.0 s\t*", "take 1\t1.1 s\t**", "take 10\t10.0 s\t*"]);
    panel.list_event(1, Rename { row: 1, text: "Opening".into() }).unwrap();
    assert_eq!(top(&panel, 2), ["take 0\t0.0 s\t*", "Opening\t1.1 s\t**"]);
    let keys = panel.widgets().iter().rev().find_map(|widget| match widget {
        craft_plugin::Widget::List { items, .. } => Some(items.iter().take(3).map(|item| item.key.clone().unwrap_or_default()).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(keys, Some(vec!["take-0".to_string(), "take-1".into(), "take-10".into()]), "each take keeps its key in its sorted place");
}

#[test]
fn a_status_item_and_a_stamp_option_bar_take_their_places_and_each_notes_panel_keeps_its_own_text() {
    let (_bundle, plugin) = probe();
    let found = plugin.plugin().contributions();
    let place = |id: &str| found.panels.iter().find(|panel| panel.id == id).map(|panel| (panel.place, panel.multiple, panel.icon.clone()));
    assert_eq!(
        [place("status"), place("stamp-options"), place("notes")],
        [
            Some((PanelPlace::Status, false, Some("bell".into()))),
            Some((PanelPlace::Bar, false, None)),
            Some((PanelPlace::Bottom, true, Some("text".into())))
        ]
    );
    let options = found.tools.iter().find(|tool| tool.id == "stamp").and_then(|tool| tool.options.clone());
    assert_eq!(options.as_deref(), Some("stamp-options"));
    let mut status = plugin.panel("status").unwrap();
    status.click("Ping").unwrap();
    assert_eq!(status.texts(), ["Ping", "1 pings"]);
    let mut one = plugin.panel_for("notes", "1").unwrap();
    let mut two = plugin.panel_for("notes", "2").unwrap();
    one.send("Note", UiEventKind::Text("milk".into())).unwrap();
    two.send("Note", UiEventKind::Text("eggs".into())).unwrap();
    one.redraw().unwrap();
    assert_eq!((one.texts(), two.texts()), (vec!["Note".to_string(), "note 1: milk".into()], vec!["Note".to_string(), "note 2: eggs".into()]));
}

#[test]
fn the_controls_panel_takes_toggle_radio_text_area_menu_curve_and_gradient_events_by_label() {
    let (_bundle, plugin) = probe();
    let mut panel = plugin.panel("controls").unwrap();
    let status = |panel: &craft_plugin_host::testing::PanelTest| panel.texts().into_iter().find(|text| text.starts_with("live ")).unwrap_or_default();
    assert!(panel.widgets().iter().any(|widget| matches!(widget, craft_plugin::Widget::Focus { .. })), "the first call asks for the focus");
    panel.send("Live", craft_plugin::UiEventKind::Bool(true)).unwrap();
    panel.send("Mode", craft_plugin::UiEventKind::Number(1.0)).unwrap();
    panel.send("Notes", craft_plugin::UiEventKind::Text("one\ntwo".into())).unwrap();
    assert_eq!(status(&panel), r#"live true mode 1 pinned false notes "one\ntwo" said "#);
    assert!(!panel.widgets().iter().any(|widget| matches!(widget, craft_plugin::Widget::Focus { .. })), "later calls leave the focus alone");
    panel.click("Clear notes").unwrap();
    panel.pick("More", "Pinned").unwrap();
    panel.pick("More", "Hard").unwrap();
    panel.pick("", "Say hello").unwrap();
    assert_eq!(status(&panel), r#"live true mode 2 pinned true notes "" said hello"#);
    let error = panel.pick("More", "Sort").unwrap_err();
    assert_eq!(error, "a menu `More` of panel `controls` has no item `Sort`");
    panel.send("Shape", craft_plugin::UiEventKind::Points(vec![[0.0, 0.0], [0.5, 0.7], [1.0, 1.0]])).unwrap();
    let ramp = craft_plugin::Gradient::new(&[(0.0, [0.0; 4]), (0.5, [1.0; 4]), (1.0, [0.0; 4])]);
    panel.send("Ramp", craft_plugin::UiEventKind::Gradient(ramp)).unwrap();
    let texts = panel.texts();
    assert!(texts.contains(&"3 points".to_string()) && texts.contains(&"3 stops".to_string()), "{texts:?}");
    assert!(texts.contains(&"Probe controls".to_string()), "{texts:?}");
}

#[test]
fn the_preview_panel_asks_the_app_for_a_frame_widget_and_never_reads_pixels_itself() {
    let (_bundle, plugin) = probe();
    let read = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = read.clone();
    plugin.frames(move |_| {
        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Err("the preview must not read frames".into())
    });
    let mut panel = plugin.panel("preview").unwrap();
    let frame = |panel: &craft_plugin_host::testing::PanelTest| {
        panel.widgets().iter().find_map(|widget| match widget {
            craft_plugin::Widget::Frame { request, size, .. } => Some((request.scope, request.time, request.scale, *size)),
            _ => None,
        })
    };
    assert_eq!(frame(&panel), Some((None, 0.0, 0.25, [160.0, 90.0])));
    panel.send("Composition", UiEventKind::Text("2".into())).unwrap();
    assert_eq!(frame(&panel), Some((Some(craft_plugin::NodeRef(2)), 0.0, 0.25, [160.0, 90.0])));
    panel.click_frame(0).unwrap();
    panel.click_frame(0).unwrap();
    assert!(panel.texts().contains(&"2 clicks".to_string()), "{:?}", panel.texts());
    assert_eq!(panel.click_frame(1).unwrap_err(), "panel `preview` shows 1 frames, so it has no frame 1");
    assert_eq!(read.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn a_pad_right_click_reaches_a_plugin_at_ui_level_two_and_never_one_at_the_old_level() {
    use craft_plugin::{Pointer, PointerPhase, UiEvent, Widget};
    use craft_plugin_host::Retained;
    let (_bundle, plugin) = probe();
    let level = plugin.plugin().contributions().ui_level;
    let said = |mut retained: Retained, kind: fn(Pointer) -> UiEventKind| {
        let mut panel = plugin.panel("pad").unwrap();
        let pad = panel.widgets().iter().find_map(|widget| if let Widget::Canvas { id, .. } = widget { Some(*id) } else { None }).unwrap();
        retained.push(vec![UiEvent { id: pad, kind: kind(Pointer::new([10.0, 20.0], PointerPhase::Down)) }], "");
        panel.input(retained.start([320.0, 480.0], std::time::Duration::ZERO).unwrap()).unwrap();
        panel.texts().into_iter().find(|text| text.starts_with("pad")).unwrap_or_default()
    };
    let new = || Retained::with_level(level);
    assert_eq!(
        [said(Retained::new(), UiEventKind::Context), said(new(), UiEventKind::Context), said(new(), UiEventKind::Open)],
        ["pad  ink [0.0, 0.0, 0.0, 1.0]", "pad context 10 20 ink [0.0, 0.0, 0.0, 1.0]", "pad open 10 20 ink [0.0, 0.0, 0.0, 1.0]"]
    );
    let mut panel = plugin.panel("pad").unwrap();
    panel.send("Ink", UiEventKind::Color([1.0, 0.0, 0.0, 1.0])).unwrap();
    assert_eq!(panel.texts().last().map(String::as_str), Some("pad open 10 20 ink [1.0, 0.0, 0.0, 1.0]"));
}

#[test]
fn the_app_panel_takes_its_own_keys_and_panel_menu_picks_and_records_the_command_state_it_sets() {
    let (_bundle, plugin) = probe();
    let found = plugin.plugin().contributions();
    let spec = found.panels.iter().find(|panel| panel.id == "app").map(|panel| (panel.keys.clone(), panel.help.clone()));
    assert_eq!(spec, Some((vec!["Delete".to_string(), "Cmd+D".into(), "Cmd+Z".into()], Some("https://example.org/probe-app".into()))));
    let mut panel = plugin.panel("app").unwrap();
    assert_eq!(panel.panel_menu(), ["Zoom to Fit", "Reset View"]);
    let said = |panel: &craft_plugin_host::testing::PanelTest| panel.texts().last().cloned().unwrap_or_default();
    panel.press("cmd+d").unwrap();
    assert_eq!(said(&panel), "pressed Cmd+D");
    panel.press("Delete").unwrap();
    assert_eq!(said(&panel), "pressed Delete");
    assert_eq!(
        panel.press("Backspace").unwrap_err(),
        r#"panel `app` does not take `Backspace`; it takes ["Delete", "Cmd+D", "Cmd+Z"]. Add the chord with .keys(&[..]) after .panel(..)"#
    );
    panel.pick_panel_menu("Reset View").unwrap();
    assert_eq!(said(&panel), "view reset");
    panel.pick_panel_menu("Zoom to Fit").unwrap();
    assert_eq!(said(&panel), "zoomed to fit");
    assert_eq!(panel.pick_panel_menu("Help").unwrap_err(), r#"the panel menu of `app` has no item `Help`; it has ["Zoom to Fit", "Reset View"]"#);
    panel.send("Disable Probe Action", UiEventKind::Bool(true)).unwrap();
    panel.send("Disable Probe Action", UiEventKind::Bool(false)).unwrap();
    let state = |enabled: bool| craft_plugin_host::testing::CommandState { command: "app-act".into(), enabled, checked: Some(enabled) };
    assert_eq!(plugin.command_states(), [state(false), state(true)]);
}

#[test]
fn a_16_mib_value_is_stored_and_a_larger_one_is_refused_with_its_size() {
    let (dir, bundle) = bundle(Kind::Wasm, &["document.read", "document.write"]);
    let plugin = TestPlugin::load(&bundle).unwrap();
    let write = |size: usize| {
        let request = json!({"place": "project", "key": "track", "size": size});
        std::fs::write(dir.path().join("data.json"), request.to_string()).unwrap();
        plugin.command("data")
    };
    write(16 << 20).unwrap();
    let kept = plugin.data(Place::Project, "track").unwrap();
    assert_eq!((kept.len(), kept.iter().all(|byte| *byte == b'x')), (MAX_DATA_VALUE, true));
    let refused = write((16 << 20) + 1).unwrap_err();
    assert!(refused.contains("16777217 bytes") && refused.contains("at most 16384 KiB"), "{refused}");
    assert_eq!(plugin.data(Place::Project, "track").map(|value| value.len()), Some(MAX_DATA_VALUE));
}

struct Ahead;

impl Effect for Ahead {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("ahead", "Ahead", "Probe").param(Param::slider("x", "X", 10.0, 0.0..=100.0)).reads_param_history()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        let x = |time: f64| cx.at(time).map_or(-1.0, |then| then.f("x") as f32);
        let history = cx.param_history().map_or(-1.0, |history| history as f32);
        frame.pixels[0] = [x(1.0), x(2.0), cx.f("x") as f32, history];
        Ok(())
    }
}

fn ahead() -> TestPlugin {
    let manifest =
        craft_plugin::Manifest::parse(r#"{"id": "test.ahead", "name": "Ahead", "version": "1.0.0", "api": 3, "entry": {"wasm": "ahead.wasm"}}"#)
            .unwrap();
    TestPlugin::with_manifest(manifest, craft_plugin::Plugin::new().effect(Ahead)).unwrap()
}

#[test]
fn an_effect_reading_params_at_another_time_sees_the_keyed_value() {
    let plugin = ahead();
    let still = plugin.render("ahead").size(1, 1).float().set("x", 5.0);
    assert_eq!(still.run().unwrap().at(0, 0)[..3], [5.0, 5.0, 5.0], "without keys every time reads the same");
    let keyed = still.clone().params_at(|time| json!({"x": time * 30.0}));
    assert_eq!(keyed.run().unwrap().at(0, 0)[..3], [30.0, 60.0, 5.0]);
    let unknown = still.params_at(|_| json!({"y": 1.0})).run().unwrap_err();
    assert!(unknown.contains("no parameter `y`"), "{unknown}");
}

#[test]
fn a_render_with_no_param_history_reaches_the_plugin_as_none() {
    let plugin = ahead();
    let render = plugin.render("ahead").size(1, 1).float();
    let history = |render: craft_plugin_host::testing::Render| render.run().unwrap().at(0, 0)[3];
    assert_eq!(history(render.clone().history(Some(7))), 7.0);
    assert_eq!(history(render.clone()), 0.0);
    assert_eq!(history(render.history(None)), -1.0);
}

fn heard() -> craft_plugin::Result<Vec<f32>> {
    Ok(host::audio(AudioRequest { start: 0.0, duration: 1.0, rate: 48_000, ..Default::default() })?.samples)
}

struct Meter;

impl Effect for Meter {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("meter", "Meter", "Probe")
    }

    fn render(&self, _cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        frame.pixels[0][0] = heard()?.len() as f32;
        Ok(())
    }
}

fn listener() -> TestPlugin {
    let manifest = craft_plugin::Manifest::parse(
        r#"{"id": "test.listener", "name": "Listener", "version": "1.0.0", "api": 3, "entry": {"wasm": "listener.wasm"}, "permissions": ["document.read"]}"#,
    )
    .unwrap();
    let plugin = craft_plugin::Plugin::new().effect(Meter).command_on("listen", "Listen", |_| Ok(heard()?.len()));
    TestPlugin::with_manifest(manifest, plugin).unwrap()
}

fn tone(request: &AudioRequest) -> Result<Samples, String> {
    let samples = vec![0.25; (request.duration * f64::from(request.rate)) as usize * 2];
    Ok(Samples { channels: 2, rate: request.rate, samples })
}

#[test]
fn a_command_reads_the_audio_the_test_supplies() {
    let plugin = listener();
    let silent = plugin.command("listen").unwrap_err();
    assert!(silent.contains("audio is not available here"), "{silent}");
    let (asked, requests) = std::sync::mpsc::channel();
    plugin.audio(move |request| {
        asked.send(request.clone()).map_err(|error| error.to_string())?;
        tone(request)
    });
    let counted = plugin.run("listen", Default::default()).unwrap();
    assert_eq!(counted, json!(96_000));
    let request = requests.try_recv().unwrap();
    assert_eq!((request.start, request.duration, request.rate, request.layer), (0.0, 1.0, 48_000, None));
}

#[test]
fn a_render_that_asks_for_audio_is_refused_as_the_app_refuses_it() {
    let plugin = listener();
    plugin.audio(tone);
    let refused = plugin.render("meter").size(1, 1).run().unwrap_err();
    assert!(refused.contains("cannot read audio while it renders"), "{refused}");
}

struct Pinned;

impl Effect for Pinned {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("pinned", "Pinned", "Probe")
            .param(Param::layer("target", "Target"))
            .param(Param::layer("other", "Other"))
            .reads([Read::Scene, Read::OtherFrames])
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        let left = |placed: craft_plugin::Result<LayerPlacement>| placed.map_or(-1.0, |placed| placed.apply([0.0; 3])[0] as f32);
        frame.pixels[0] = [left(cx.placement("target")), left(cx.placement_at("target", 3.0)), left(cx.placement("other")), 1.0];
        Ok(())
    }
}

fn pinned() -> TestPlugin {
    let manifest =
        craft_plugin::Manifest::parse(r#"{"id": "test.pinned", "name": "Pinned", "version": "1.0.0", "api": 3, "entry": {"wasm": "pinned.wasm"}}"#)
            .unwrap();
    TestPlugin::with_manifest(manifest, craft_plugin::Plugin::new().effect(Pinned)).unwrap()
}

fn placed_at(left: f64) -> LayerPlacement {
    let matrix = [[1.0, 0.0, 0.0, left], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    LayerPlacement { matrix, opacity: 1.0, size: [4.0, 4.0] }
}

#[test]
fn an_effect_reads_the_placement_the_test_gives_its_layer_param() {
    let plugin = pinned();
    let render = plugin.render("pinned").size(1, 1).float().placement("target", placed_at(12.0)).placement("other", placed_at(7.0));
    assert_eq!(render.run().unwrap().at(0, 0)[..3], [12.0, 12.0, 7.0]);
}

#[test]
fn a_layer_param_with_no_placement_still_reads_none() {
    let plugin = pinned();
    let render = plugin.render("pinned").size(1, 1).float().placement("other", placed_at(7.0));
    assert_eq!(render.run().unwrap().at(0, 0)[..3], [-1.0, -1.0, 7.0]);
}

struct Tone;

impl Effect for Tone {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("tone", "Tone", "Probe").param(Param::curve("curve", "Curve", &[[0.0, 0.0], [1.0, 1.0]])).param(Param::choice(
            "blend",
            "Blend",
            &[("normal", "Normal"), ("screen", "Screen")],
            "normal",
        ))
    }

    fn render(&self, _cx: &Cx, _frame: &mut Frame) -> craft_plugin::Result<()> {
        Ok(())
    }
}

fn toned() -> (TestPlugin, NodeRef) {
    let manifest = craft_plugin::Manifest::parse(
        r#"{"id": "test.toner", "name": "Toner", "version": "1.0.0", "api": 3, "entry": {"wasm": "toner.wasm"}, "permissions": ["document.write"]}"#,
    )
    .unwrap();
    let plugin = craft_plugin::Plugin::new().effect(Tone).command_on("edit", "Edit", |invoke: &Invoke| {
        doc_core::edit(serde_json::from_value(invoke.args.clone())?)?;
        Ok(())
    });
    let plugin = TestPlugin::with_manifest(manifest, plugin).unwrap();
    let mut doc = FakeDoc::new();
    let layer = doc.add_layer("Plate", LayerKind::Null);
    let (effect, _) = doc.add_effect(layer, "test.toner.tone").unwrap();
    plugin.set_doc(doc);
    (plugin, NodeRef(effect))
}

fn set(plugin: &TestPlugin, node: NodeRef, prop: &str, value: DocValue) -> Result<(), String> {
    let mut edit = DocEdit::new("Tone");
    edit.step(DocOp::Set { node: node.into(), prop: prop.into(), value });
    plugin.run("edit", Invoke { args: json!(edit), ..Invoke::default() }).map(drop)
}

#[test]
fn a_plugin_sets_its_own_effect_param_through_the_document_with_no_schema_setup() {
    let (plugin, effect) = toned();
    let wanted = [("curve", DocValue::Text("0,0 1,0.5".into())), ("blend", DocValue::Enum("screen".into()))];
    for (prop, value) in &wanted {
        set(&plugin, effect, prop, value.clone()).unwrap();
    }
    let read = DocRead::Get { node: effect, props: wanted.iter().map(|(prop, _)| (*prop).into()).collect(), at: None };
    let landed = wanted.iter().map(|(_, value)| Some(value.clone())).collect();
    assert_eq!(plugin.doc().read(&[read]).unwrap(), [DocInfo::Values(landed)]);
}

#[test]
fn a_param_of_an_effect_the_plugin_does_not_own_is_still_refused() {
    let (plugin, effect) = toned();
    let before = plugin.doc();
    let foreign = set(&plugin, effect, "radius", DocValue::Number(4.0)).unwrap_err();
    assert!(foreign.contains("radius"), "{foreign}");
    let unlisted = set(&plugin, effect, "blend", DocValue::Enum("multiply".into())).unwrap_err();
    assert!(unlisted.contains("multiply") || unlisted.contains("blend"), "{unlisted}");
    assert_eq!(plugin.doc(), before);
}

#[test]
fn try_load_gives_check_a_load_error_for_a_module_that_is_not_wasm() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = r#"{"id": "test.broken", "name": "Broken", "version": "1.0.0", "api": 3, "entry": {"wasm": "plugin.wasm"}}"#;
    std::fs::write(dir.path().join("plugin.json"), manifest).unwrap();
    std::fs::write(dir.path().join("plugin.wasm"), b"not a module").unwrap();
    let refused = TestPlugin::try_load(&Bundle::open(dir.path()).unwrap());
    assert!(matches!(refused, Err(PluginError::Load(_))), "{:?}", refused.err());
}
