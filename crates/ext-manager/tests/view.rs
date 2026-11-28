use craft_ext_manager::fake::FakeBackend;
use craft_ext_manager::ui::{Theme, show};
use craft_ext_manager::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn installed_tab_renders_the_plugin_name() {
    let mut store =
        FakeBackend { plugins: vec![FakeBackend::plugin(FakeBackend::card("acme.grain", "Film Grain", "1.0.0"))], ..FakeBackend::default() };
    let mut model = Model::new(Scope::App { id: "effectcraft".to_string(), version: "1.0.0".to_string() });
    model.apply_sync(&mut store, Action::Refresh);
    let theme = Theme::dark();
    let words = |w: Word| w.english().to_string();
    let mut harness = Harness::new_ui(|ui| {
        show(&mut model, ui, &theme, &words);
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
            show(model, ui, &theme, &words);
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
