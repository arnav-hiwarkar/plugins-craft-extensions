use std::collections::BTreeMap;

use craft_plugin::{Form, Param, ParamKind, Value};

use crate::Host;
use crate::panel::finite_or;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Ok,
    Cancel,
}

pub fn draw_form<H: Host>(ui: &mut egui::Ui, form: &Form, values: &mut BTreeMap<String, Value>, scope: &str, host: &mut H) -> Option<Answer> {
    egui::Grid::new((scope, "fields")).num_columns(2).show(ui, |ui| {
        for param in &form.fields {
            let current = |id: &str| values.get(id).cloned();
            if param.hidden || !param.visible(current) {
                continue;
            }
            let enabled = param.enabled(current);
            let label = ui.label(param.name.as_str());
            let value = values.entry(param.id.clone()).or_insert_with(|| param.default_value([1.0, 1.0]));
            let id = egui::IdSalt::new((scope, &param.id));
            let response = ui.add_enabled_ui(enabled, |ui| field(ui, &param.kind, value, host, id)).inner.labelled_by(label.id);
            host.register(&format!("{scope}.{}", param.id), &response, &param.name);
            ui.end_row();
        }
    });
    ui.add_space(8.0);
    let mut answer = None;
    ui.horizontal(|ui| {
        for (choice, text, id) in [(Answer::Ok, "OK", "ok"), (Answer::Cancel, "Cancel", "cancel")] {
            let response = ui.button(host.tr(text));
            host.register(&format!("{scope}.{id}"), &response, text);
            if response.clicked() {
                answer = Some(choice);
            }
        }
    });
    let key = |key| ui.input(|i| i.key_pressed(key));
    answer.or(if key(egui::Key::Escape) { Some(Answer::Cancel) } else { None })
}

fn field<H: Host>(ui: &mut egui::Ui, kind: &ParamKind, value: &mut Value, host: &H, id: egui::IdSalt) -> egui::Response {
    match (kind, value) {
        (ParamKind::Slider { min, max, integer, .. }, Value::Number(n)) => {
            let slider = egui::Slider::new(n, finite_or(*min, 0.0)..=finite_or(*max, 1.0));
            ui.add(if *integer { slider.integer() } else { slider })
        }
        (ParamKind::Percent { .. }, Value::Number(n)) => ui.add(egui::DragValue::new(n).suffix("%")),
        (ParamKind::Angle { .. }, Value::Number(n)) => ui.add(egui::DragValue::new(n).suffix("°")),
        (ParamKind::Checkbox { .. }, Value::Bool(on)) => ui.checkbox(on, ""),
        (ParamKind::Choice { options, .. }, Value::Text(at)) => {
            let mut chosen = at.clone();
            let selected = options.iter().find(|option| option.id == *at).map(|option| option.label.clone()).unwrap_or_default();
            let mut response = host.combo_box(ui, id, "", selected, &mut |ui| {
                for option in options {
                    if ui.selectable_label(option.id == chosen, option.label.as_str()).clicked() {
                        chosen.clone_from(&option.id);
                    }
                }
            });
            if chosen != *at {
                *at = chosen;
                response.mark_changed();
            }
            response
        }
        (ParamKind::Int { min, max, .. }, Value::Number(n)) => {
            let response = ui.add(egui::DragValue::new(n).range(*min as f64..=*max as f64).speed(0.1).fixed_decimals(0));
            *n = n.round();
            response
        }
        (ParamKind::Point { .. } | ParamKind::Point3 { .. }, Value::List(items)) => {
            let inner = ui.horizontal(|ui| items.iter_mut().map(|item| ui.add(egui::DragValue::new(item))).reduce(|a, b| a | b));
            inner.inner.unwrap_or(inner.response)
        }
        (ParamKind::Color { .. }, Value::List(items)) if items.len() == 4 => {
            let mut color = [items[0] as f32, items[1] as f32, items[2] as f32, items[3] as f32];
            let response = ui.color_edit_button_rgba_unmultiplied(&mut color);
            if response.changed() {
                *items = color.iter().map(|&channel| f64::from(channel)).collect();
            }
            response
        }
        (ParamKind::Text { .. } | ParamKind::Custom { .. }, Value::Text(text)) => ui.text_edit_singleline(text),
        _ => ui.label("—"),
    }
}

pub fn param_button<H: Host>(ui: &mut egui::Ui, param: &Param, enabled: bool, scope: &str, host: &mut H) -> bool {
    let response = ui.add_enabled(enabled, egui::Button::new(param.name.as_str()));
    host.register(scope, &response, &param.name);
    response.clicked()
}
