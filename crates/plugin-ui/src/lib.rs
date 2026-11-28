use craft_plugin::{Drag, Dropped, Gradient, Paint, PanelSize};
use egui::{Color32, FontFamily};

#[cfg(any(test, feature = "conformance"))]
pub mod conformance;
mod controls;
mod form;
mod images;
mod list;
mod marks;
mod panel;
mod pen;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;

pub use form::{Answer, draw_form, param_button};
pub use images::Images;
pub use marks::{draw_marks, filled_polygon};
pub use panel::{draw, draw_panel_menu, paint_icon};
pub use pen::PenSource;

pub type Triangulate = fn(&[[f64; 2]]) -> Vec<[usize; 3]>;

#[derive(Clone)]
pub struct Theme {
    pub text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    pub background: Color32,
    pub surface: Color32,
    pub border: Color32,
    pub error: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub faint: Color32,
    pub selected: Color32,
    pub series: [Color32; 8],
    pub heading: FontFamily,
    pub sizes: TextSizes,
}

/// The point sizes plugin text is drawn at, from the app's type scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextSizes {
    pub body: f32,
    pub small: f32,
    pub heading: f32,
    pub title: f32,
}

impl Default for TextSizes {
    fn default() -> Self {
        TextSizes { body: 12.0, small: 10.5, heading: 15.0, title: 13.0 }
    }
}

/// The text typed this frame, for the plugin panel that has the app's focus: nothing while an egui widget has the keyboard.
pub fn typed_text(ctx: &egui::Context) -> String {
    if ctx.memory(|memory| memory.focused().is_some()) {
        return String::new();
    }
    ctx.input(|input| input.events.iter().filter_map(|event| if let egui::Event::Text(text) = event { Some(text.as_str()) } else { None }).collect())
}

/// The size a floating plugin panel opens at.
pub fn float_size(size: PanelSize) -> egui::Vec2 {
    match size {
        PanelSize::Small => egui::vec2(260.0, 220.0),
        PanelSize::Medium => egui::vec2(360.0, 320.0),
        PanelSize::Large => egui::vec2(520.0, 440.0),
    }
}

/// The width of a plugin panel shown as a row.
pub fn row_width(size: PanelSize) -> f32 {
    match size {
        PanelSize::Small => 160.0,
        PanelSize::Medium => 280.0,
        PanelSize::Large => 440.0,
    }
}

impl Theme {
    pub fn paint(&self, paint: Paint) -> Color32 {
        match paint {
            Paint::Text => self.text,
            Paint::Weak => self.weak,
            Paint::Accent => self.accent,
            Paint::Background => self.background,
            Paint::Surface => self.surface,
            Paint::Border => self.border,
            Paint::Error => self.error,
            Paint::Rgba([r, g, b, a]) => Color32::from_rgba_unmultiplied(r, g, b, a),
            Paint::Good => self.good,
            Paint::Warn => self.warn,
            Paint::Faint => self.faint,
            Paint::Selected => self.selected,
            Paint::Series(n) => self.series[usize::from(n) % self.series.len()],
        }
    }
}

pub trait Host {
    type Payload: std::any::Any + Send + Sync;

    fn tr(&self, english: &str) -> String;
    fn register(&mut self, id: &str, response: &egui::Response, label: &str);
    fn texture(&mut self, ctx: &egui::Context, key: &str) -> Option<egui::TextureId>;
    fn triangulate(&self) -> Triangulate;
    fn drag(&self, drag: &Drag) -> Option<Self::Payload>;
    fn dropped(&self, payload: &Self::Payload) -> Option<Dropped>;
    fn accept_files(&mut self, paths: &[String]);

    fn unanswered(&self, _id: u64) -> bool {
        false
    }

    fn icon(&mut self, _painter: &egui::Painter, _rect: egui::Rect, _name: &str, _color: Color32) -> bool {
        false
    }

    fn curve(&mut self, _ui: &mut egui::Ui, _key: &str, _points: &[[f64; 2]]) -> Option<(egui::Response, Option<Vec<[f64; 2]>>)> {
        None
    }

    fn gradient(&mut self, _ui: &mut egui::Ui, _key: &str, _value: &Gradient) -> Option<(egui::Response, Option<Gradient>)> {
        None
    }

    fn color(&mut self, _ui: &mut egui::Ui, _key: &str, _value: [f32; 4]) -> Option<(egui::Response, Option<[f32; 4]>)> {
        None
    }

    fn frame(&mut self, _ui: &mut egui::Ui, _request: &craft_plugin::FrameRequest, _size: egui::Vec2) -> Option<egui::Response> {
        None
    }

    fn combo_box(&self, ui: &mut egui::Ui, id: egui::IdSalt, label: &str, selected: String, menu: &mut dyn FnMut(&mut egui::Ui)) -> egui::Response {
        egui::ComboBox::new(id, label).selected_text(selected).show_ui(ui, menu).response
    }
}
