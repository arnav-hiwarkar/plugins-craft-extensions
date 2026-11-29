use craft_ext_manager::fake::FakeBackend;
use craft_ext_manager::ui::{Theme, show};
use craft_ext_manager::*;
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

#[test]
fn installed_tab_renders_the_plugin_name() {
    let mut store =
        FakeBackend { plugins: vec![FakeBackend::plugin(FakeBackend::card("acme.grain", "Film Grain", "1.0.0"))], ..FakeBackend::default() };
    let mut model = Model::new(Scope::App { id: "effectcraft".to_string(), version: "1.0.0".to_string() });
    model.apply_sync(&mut store, Action::Refresh);
    let theme = Theme::dark();
    let words = |w: Word| w.english().to_string();
    let mut harness = Harness::new_ui(|ui| {
        show(&mut model, ui, &theme, &words, &mut |_, _, _| {});
    });
    harness.run();
    harness.get_by_label("Film Grain");
    harness.get_by_label("Turn on");
}

#[test]
fn the_permission_sheet_focuses_allow_once_and_takes_escape_as_cancel() {
    let mut store =
        FakeBackend { plugins: vec![FakeBackend::plugin(FakeBackend::card("acme.grain", "Film Grain", "1.0.0"))], ..FakeBackend::default() };
    let mut model = Model::new(Scope::App { id: "effectcraft".to_string(), version: "1.0.0".to_string() });
    model.apply_sync(&mut store, Action::Refresh);
    model.apply(Action::Enable { plugin: "acme.grain".to_string(), app: None });
    assert!(model.consent().is_some());
    let theme = Theme::dark();
    let words = |w: Word| w.english().to_string();
    let mut harness = Harness::new_ui_state(
        |ui, model: &mut Model| {
            show(model, ui, &theme, &words, &mut |_, _, _| {});
        },
        model,
    );
    harness.run();
    assert!(harness.get_by_label("Allow").is_focused());
    harness.key_press(egui::Key::Tab);
    harness.run();
    assert!(harness.get_by_label("Cancel").is_focused(), "the sheet does not take the focus back");
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert_eq!(harness.state().consent(), None);
    assert!(harness.state().installed()[0].enabled.is_empty());
}

/// Draws one frame, checks that each button and text field in the accessibility tree was reported under exactly
/// one id, and returns the ids.
fn automation_ids(model: &mut Model) -> Vec<String> {
    let theme = Theme::dark();
    let words = |w: Word| w.english().to_string();
    let mut harness = Harness::builder().with_size(egui::vec2(1200.0, 900.0)).build_ui_state(
        |ui, (model, seen): &mut (&mut Model, Vec<(String, egui::Rect)>)| {
            seen.clear();
            show(model, ui, &theme, &words, &mut |id, response, _| seen.push((id.to_string(), response.rect)));
        },
        (model, Vec::new()),
    );
    harness.run();
    let seen = harness.state().1.clone();
    let controls: Vec<egui::Rect> = harness
        .query_all(egui_kittest::kittest::by())
        .filter(|node| matches!(node.accesskit_node().role(), Role::Button | Role::CheckBox | Role::Link | Role::TextInput))
        .map(|node| node.rect())
        .collect();
    for control in &controls {
        let same = |rect: &egui::Rect| (rect.min - control.min).length() < 1.0 && (rect.max - control.max).length() < 1.0;
        assert_eq!(seen.iter().filter(|(_, rect)| same(rect)).count(), 1, "the control at {control:?} among {seen:?}");
    }
    assert_eq!(seen.len(), controls.len(), "{seen:?}");
    let mut ids: Vec<String> = seen.into_iter().map(|(id, _)| id).collect();
    ids.sort();
    ids
}

#[test]
fn every_manager_control_is_found_by_its_automation_id() {
    let mut installed = FakeBackend::plugin(FakeBackend::card("acme.grain", "Film Grain", "1.0.0"));
    installed.settings_panel = Some("settings".to_string());
    installed.previous_version = Some("0.9.0".to_string());
    installed.problems = vec![PluginProblem { app: Some("effectcraft".to_string()), message: "It stopped".to_string(), fix: Fix::Restart }];
    let mut store = FakeBackend {
        plugins: vec![installed],
        catalogue: Some(vec![FakeBackend::card("acme.glow", "Soft Glow", "1.0.0")]),
        ..FakeBackend::default()
    };
    store.releases.insert("acme.grain".to_string(), FakeBackend::card("acme.grain", "Film Grain", "2.0.0"));
    let mut model = Model::new(Scope::App { id: "effectcraft".to_string(), version: "1.0.0".to_string() });
    model.apply_sync(&mut store, Action::Refresh);
    let header = ["install-file", "refresh", "search", "tab.discover", "tab.installed", "tab.problems", "tab.updates"];
    let expect = |model: &mut Model, more: &[&str]| {
        let mut ids: Vec<String> = header.iter().chain(more).map(|id| format!("manager.{id}")).collect();
        ids.sort();
        assert_eq!(automation_ids(model), ids);
    };
    let mut open = |model: &mut Model, tab: Tab, selected: &str| {
        model.apply_sync(&mut store, Action::SetTab(tab));
        model.apply_sync(&mut store, Action::Select(Some(selected.to_string())));
    };

    open(&mut model, Tab::Discover, "acme.glow");
    expect(&mut model, &["card.acme.glow.select", "card.acme.glow.install", "detail.close", "detail.install"]);
    let details = ["detail.close", "detail.toggle.effectcraft", "detail.settings", "detail.update", "detail.rollback", "detail.uninstall"];
    let with_details = |more: &[&'static str]| details.iter().copied().chain(more.iter().copied()).collect::<Vec<_>>();
    open(&mut model, Tab::Installed, "acme.grain");
    expect(&mut model, &with_details(&["card.acme.grain.select", "card.acme.grain.toggle"]));
    open(&mut model, Tab::Updates, "acme.grain");
    expect(&mut model, &with_details(&["update-all", "card.acme.grain.select", "card.acme.grain.update"]));
    open(&mut model, Tab::Problems, "acme.grain");
    expect(&mut model, &with_details(&["problem.acme.grain.effectcraft.restart", "problem.acme.grain.effectcraft.restart.select"]));

    open(&mut model, Tab::Installed, "acme.grain");
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: None });
    assert!(model.consent().is_some());
    expect(&mut model, &with_details(&["card.acme.grain.select", "card.acme.grain.toggle", "consent.allow", "consent.cancel"]));
}
