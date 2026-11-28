use craft_plugin::{UiEvent, Widget};
use egui_kittest::Harness;

use crate::conformance::{Bare, theme};
use crate::draw;

pub fn painted(widgets: &[Widget], size: [f32; 2]) -> Harness<'static, Vec<UiEvent>> {
    let widgets = widgets.to_vec();
    let mut harness = Harness::builder().with_size(egui::vec2(size[0], size[1])).build_ui_state(
        move |ui, events: &mut Vec<UiEvent>| events.extend(draw(ui, &widgets, &theme(), "plugin.test.panel", &mut Bare::default())),
        Vec::new(),
    );
    harness.run();
    harness
}
