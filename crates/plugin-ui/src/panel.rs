use craft_plugin::{
    Align, ButtonStyle, Drag, Dropped, Key, Modifiers, Paint, Pointer, PointerPhase, Shape, TextStyle, Tone, UiEvent, UiEventKind, Widget,
};
use egui::epaint::CubicBezierShape;
use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, UiBuilder, vec2};

use crate::{Host, Theme, filled_polygon};

pub(crate) const MAX_EXTENT: f32 = 16_384.0;
const MAX_FONT: f32 = 512.0;
pub(crate) const MAX_LINE_POINTS: usize = 65_536;

pub fn paint_icon<H: Host>(host: &mut H, painter: &egui::Painter, rect: Rect, name: &str, title: &str, color: Color32) {
    if !host.icon(painter, rect, name, color) {
        let initial: String = title.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
        painter.text(rect.center(), Align2::CENTER_CENTER, initial, FontId::proportional(font_size(rect.height() * 0.75)), color);
    }
}

pub fn draw<H: Host>(ui: &mut egui::Ui, widgets: &[Widget], theme: &Theme, scope: &str, host: &mut H) -> Vec<UiEvent> {
    let mut renderer = Renderer { theme, host, scope, events: Vec::new(), last: None, labels: 0, off: false };
    renderer.all(ui, widgets);
    renderer.events
}

pub fn draw_panel_menu<H: Host>(ui: &mut egui::Ui, items: &[craft_plugin::MenuItem], theme: &Theme, scope: &str, host: &mut H) -> Vec<UiEvent> {
    let mut renderer = Renderer { theme, host, scope, events: Vec::new(), last: None, labels: 0, off: false };
    let mut picked = None;
    renderer.menu_items(ui, craft_plugin::PANEL_MENU, items, 0, &mut picked);
    picked.map(|index| UiEvent { id: craft_plugin::PANEL_MENU, kind: UiEventKind::Number(f64::from(index)) }).into_iter().collect()
}

pub(crate) struct Renderer<'a, H> {
    pub(crate) theme: &'a Theme,
    pub(crate) host: &'a mut H,
    pub(crate) scope: &'a str,
    events: Vec<UiEvent>,
    pub(crate) last: Option<egui::Response>,
    labels: u32,
    off: bool,
}

fn plugin_id(widget: &Widget) -> Option<u64> {
    match widget {
        Widget::Button { id, .. }
        | Widget::Checkbox { id, .. }
        | Widget::Slider { id, .. }
        | Widget::Number { id, .. }
        | Widget::TextEdit { id, .. }
        | Widget::Popup { id, .. }
        | Widget::Color { id, .. }
        | Widget::Canvas { id, .. }
        | Widget::Image { id, .. }
        | Widget::Scroll { id, .. }
        | Widget::Collapsing { id, .. }
        | Widget::Tabs { id, .. }
        | Widget::Grid { id, .. }
        | Widget::List { id, .. }
        | Widget::IconButton { id, .. }
        | Widget::Toggle { id, .. }
        | Widget::Radio { id, .. }
        | Widget::TextArea { id, .. }
        | Widget::Menu { id, .. }
        | Widget::Split { id, .. }
        | Widget::Curve { id, .. }
        | Widget::Gradient { id, .. }
        | Widget::Frame { id, .. }
        | Widget::Link { id, .. } => Some(*id),
        _ => None,
    }
}

pub(crate) fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

fn extent(value: f32) -> f32 {
    if value.is_finite() { value.clamp(0.0, MAX_EXTENT) } else { 0.0 }
}

fn font_size(size: f32) -> f32 {
    if size.is_finite() { size.clamp(1.0, MAX_FONT) } else { 12.0 }
}

impl<H: Host> Renderer<'_, H> {
    pub(crate) fn all(&mut self, ui: &mut egui::Ui, widgets: &[Widget]) {
        for widget in widgets {
            self.scoped(ui, widget);
        }
    }

    fn scoped(&mut self, ui: &mut egui::Ui, widget: &Widget) {
        match plugin_id(widget) {
            Some(id) => {
                let scope = egui::Id::unique(("plugin-ui", self.scope, id));
                ui.scope_builder(UiBuilder::new().scope_id(scope), |ui| self.widget(ui, widget));
            }
            None => self.widget(ui, widget),
        }
    }

    pub(crate) fn emit(&mut self, id: u64, kind: UiEventKind) {
        if !self.off {
            self.events.push(UiEvent { id, kind });
        }
    }

    pub(crate) fn kept<T: Clone + Send + Sync + 'static>(&self, ui: &egui::Ui, id: u64) -> Option<T> {
        let local = egui::Id::unique(("plugin-local", self.scope, id));
        if self.host.unanswered(id) {
            return ui.data(|data| data.get_temp::<T>(local));
        }
        ui.data_mut(|data| data.remove::<T>(local));
        None
    }

    pub(crate) fn emit_kept<T: Clone + Send + Sync + 'static>(&mut self, ui: &egui::Ui, id: u64, local: T, kind: UiEventKind) {
        ui.data_mut(|data| data.insert_temp(egui::Id::unique(("plugin-local", self.scope, id)), local));
        self.emit(id, kind);
    }

    pub(crate) fn register(&mut self, id: u64, response: &egui::Response, label: &str) {
        self.host.register(&format!("{}.{id}", self.scope), response, label);
        self.last = Some(response.clone());
    }

    fn texture(&mut self, ctx: &egui::Context, key: &str) -> Option<egui::TextureId> {
        self.host.texture(ctx, key)
    }

    pub(crate) fn text(&self, text: &str, style: TextStyle) -> RichText {
        let t = self.theme;
        match style {
            TextStyle::Body => RichText::new(text).font(FontId::proportional(12.0)).color(t.text),
            TextStyle::Heading => RichText::new(text).font(FontId::new(15.0, t.heading.clone())).color(t.text),
            TextStyle::Weak => RichText::new(text).font(FontId::proportional(12.0)).color(t.weak),
            TextStyle::Mono => RichText::new(text).font(FontId::monospace(12.0)).color(t.text),
            TextStyle::Error => RichText::new(text).font(FontId::proportional(12.0)).color(t.error),
            TextStyle::Caption => RichText::new(text).font(FontId::proportional(10.5)).color(t.weak),
            TextStyle::Strong => RichText::new(text).font(FontId::new(12.0, t.heading.clone())).color(t.text),
            TextStyle::Title => RichText::new(text).font(FontId::new(13.0, t.heading.clone())).color(t.text),
        }
    }

    fn widget(&mut self, ui: &mut egui::Ui, widget: &Widget) {
        match widget {
            Widget::Label { text, style } => {
                let response = ui.label(self.text(text, *style));
                self.label_registered(&response, text);
            }
            Widget::Button { id, text, enabled, style } => {
                let button = match style {
                    ButtonStyle::Normal => egui::Button::new(text),
                    ButtonStyle::Primary => egui::Button::new(RichText::new(text).color(self.theme.background)).fill(self.theme.accent),
                    ButtonStyle::Danger => egui::Button::new(RichText::new(text).color(self.theme.error)).stroke(Stroke::new(1.0, self.theme.error)),
                };
                let response = ui.add_enabled(*enabled, button);
                self.register(*id, &response, text);
                if response.clicked() {
                    self.emit(*id, UiEventKind::Click);
                }
            }
            Widget::Checkbox { id, text, value } => {
                let mut on = self.kept(ui, *id).unwrap_or(*value);
                let response = ui.checkbox(&mut on, text);
                self.register(*id, &response, text);
                if response.changed() {
                    self.emit_kept(ui, *id, on, UiEventKind::Bool(on));
                }
            }
            Widget::Slider { id, text, value, min, max } => {
                let mut number = self.kept(ui, *id).unwrap_or(*value);
                let range = finite_or(*min, 0.0)..=finite_or(*max, 1.0);
                let response = ui.add(egui::Slider::new(&mut number, range).text(text));
                self.register(*id, &response, text);
                if response.changed() {
                    self.emit_kept(ui, *id, number, UiEventKind::Number(number));
                }
            }
            Widget::Number { id, text, value, speed, range, decimals } => {
                let mut number = self.kept(ui, *id).unwrap_or(*value);
                let response = ui
                    .horizontal(|ui| {
                        let label = ui.label(self.text(text, TextStyle::Body));
                        let mut drag = egui::DragValue::new(&mut number).speed(finite_or(*speed, 1.0));
                        if let Some([low, high]) = range {
                            drag = drag.range(finite_or(*low, f64::MIN)..=finite_or(*high, f64::MAX));
                        }
                        if let Some(decimals) = decimals {
                            drag = drag.fixed_decimals(usize::from(*decimals));
                        }
                        let response = ui.add(drag).labelled_by(label.id);
                        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            response.request_focus();
                        }
                        response
                    })
                    .inner;
                self.register(*id, &response, text);
                if response.changed() {
                    self.emit_kept(ui, *id, number, UiEventKind::Number(number));
                }
            }
            Widget::TextEdit { id, value, hint } => {
                self.text_field(ui, *id, value, hint, |text| egui::TextEdit::singleline(text).hint_text(hint.as_str()))
            }
            Widget::Popup { id, text, options, selected } => self.popup(ui, *id, text, options, *selected as usize),
            Widget::Color { id, text, value } => {
                let value = self.kept(ui, *id).unwrap_or(*value);
                let (response, edited) = ui
                    .horizontal(|ui| {
                        let label = ui.label(self.text(text, TextStyle::Body));
                        let (response, edited) = self.host.color(ui, &format!("{}.{id}", self.scope), value).unwrap_or_else(|| {
                            let mut color = value;
                            let response = ui.color_edit_button_rgba_unmultiplied(&mut color);
                            (response, Some(color))
                        });
                        (response.labelled_by(label.id), edited)
                    })
                    .inner;
                self.register(*id, &response, text);
                if let Some(color) = edited.filter(|color| *color != value) {
                    self.emit_kept(ui, *id, color, UiEventKind::Color(color));
                }
            }
            Widget::Row { children, align: Align::Start } => {
                ui.horizontal(|ui| self.all(ui, children));
            }
            Widget::Row { children, align: Align::End } => {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| children.iter().rev().for_each(|child| self.scoped(ui, child)));
            }
            Widget::Enabled { enabled, children } => {
                let off = self.off || !enabled;
                let outer = std::mem::replace(&mut self.off, off);
                ui.add_enabled_ui(*enabled, |ui| self.all(ui, children));
                self.off = outer;
            }
            Widget::Notice { tone, text } => self.notice(ui, *tone, text),
            Widget::Link { id, text, url } => {
                let response = ui.link(RichText::new(text).color(self.theme.accent));
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, ui.is_enabled(), text));
                self.register(*id, &response, text);
                if response.clicked() && !self.off {
                    self.host.open_url(url);
                }
            }
            Widget::Spinner { text } => {
                let response = ui
                    .horizontal(|ui| {
                        let spinner = ui.add(egui::Spinner::new().color(self.theme.accent));
                        ui.label(self.text(text, TextStyle::Weak));
                        spinner
                    })
                    .inner;
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, text));
                self.label_registered(&response, text);
            }
            Widget::Column { children } => {
                ui.vertical(|ui| self.all(ui, children));
            }
            Widget::Group { title, children } => {
                egui::CollapsingHeader::new(title.as_str()).default_open(true).show(ui, |ui| self.all(ui, children));
            }
            Widget::Separator => {
                ui.separator();
            }
            Widget::Space { size } => ui.add_space(extent(*size)),
            Widget::Canvas { id, size, shapes, hover, name } => self.canvas(ui, *id, *size, shapes, *hover, name.as_deref()),
            Widget::Image { id, key, size } => self.image(ui, *id, key, *size),
            Widget::Scroll { id, height, rows, children } => {
                let spacing = ui.spacing();
                let height = rows.map_or(extent(*height), |rows| extent(rows as f32 * (spacing.interact_size.y + spacing.item_spacing.y)));
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(height)
                    .min_scrolled_height(height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.all(ui, children));
            }
            Widget::Collapsing { id, title, open, children } => {
                egui::CollapsingHeader::new(title.as_str()).id_salt(id).default_open(*open).show(ui, |ui| self.all(ui, children));
            }
            Widget::Tabs { id, options, selected } => self.tabs(ui, *id, options, *selected as usize),
            Widget::Progress { fraction, text } => {
                let fraction = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
                self.last = Some(ui.add(egui::ProgressBar::new(fraction).text(text.as_str())));
            }
            Widget::Tooltip { text } => {
                if let Some(response) = self.last.take() {
                    response.on_hover_text(text.as_str());
                }
            }
            Widget::Grid { id, columns, children } => self.grid(ui, *id, (*columns).max(1) as usize, children),
            Widget::DropTarget { id, children } => self.drop_target(ui, *id, children),
            Widget::DragSource { id, drag, children } => self.drag_source(ui, *id, drag, children),
            Widget::List { id, columns, count, first, items, selected, multi, rows, edit } => {
                self.list(ui, *id, crate::list::Rows { columns, count: *count, first: *first, items, selected, multi: *multi, rows: *rows, edit })
            }
            Widget::IconButton { id, icon, text, enabled } => self.icon_button(ui, *id, icon, text, *enabled),
            Widget::Toggle { id, text, value } => self.toggle(ui, *id, text, *value),
            Widget::Radio { id, text, options, selected } => self.radio(ui, *id, text, options, *selected as usize),
            Widget::TextArea { id, value, hint, rows } => self.text_area(ui, *id, value, hint, *rows),
            Widget::Text { spans } => self.paragraph(ui, spans),
            Widget::Menu { id, text, items } => self.menu(ui, *id, text.as_deref(), items),
            Widget::Split { id, axis, first, second } => self.split(ui, *id, *axis, first, second),
            Widget::Curve { id, text, points } => self.curve(ui, *id, text, points),
            Widget::Gradient { id, text, value } => self.gradient(ui, *id, text, value),
            Widget::Gap { gap } => ui.add_space(crate::controls::gap(ui.spacing(), *gap)),
            Widget::Name { text } => self.name(ui, text),
            Widget::Focus { call } => self.focus(ui, *call),
            Widget::Frame { id, request, size } => match self.host.frame(ui, request, vec2(extent(size[0]), extent(size[1]))) {
                Some(response) => {
                    self.register(*id, &response, "Frame");
                    if response.clicked() {
                        self.emit(*id, UiEventKind::Click);
                    }
                }
                None => self.cannot_edit(ui, *id, "This app cannot show frames here", "Frame"),
            },
            Widget::Unknown => {
                let text = self.host.tr("This part needs a newer version of the app");
                let response = ui.label(self.text(&text, TextStyle::Weak));
                self.label_registered(&response, &text);
            }
        }
    }

    pub(crate) fn paint_icon(&mut self, painter: &egui::Painter, rect: Rect, name: &str, title: &str, color: Color32) {
        paint_icon(self.host, painter, rect, name, title, color);
    }

    pub(crate) fn label_registered(&mut self, response: &egui::Response, text: &str) {
        self.host.register(&format!("{}.label.{}", self.scope, self.labels), response, text);
        self.labels += 1;
        self.last = Some(response.clone());
    }

    fn drop_target(&mut self, ui: &mut egui::Ui, id: u64, children: &[Widget]) {
        let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
        let frame = egui::Frame::new().inner_margin(6.0).corner_radius(4.0).stroke(Stroke::new(1.0, self.theme.border));
        let inner = frame.show(ui, |ui| self.all(ui, children));
        let rect = inner.response.rect;
        let response = ui.interact(rect, egui::Id::unique(("plugin-drop", self.scope, id)), Sense::hover());
        let name = self.host.tr("Drop target");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, &name));
        let hovered = ui.rect_contains_pointer(rect);
        if hovered && (dragging || ui.input(|i| !i.raw.hovered_files.is_empty())) {
            ui.painter().rect_stroke(rect, 4.0, Stroke::new(2.0, self.theme.accent), StrokeKind::Inside);
        }
        self.register(id, &response, "Drop target");
        if !hovered {
            return;
        }
        let files: Vec<String> =
            ui.input(|i| i.raw.dropped_files.iter().map(|file| file.path().to_string_lossy().into_owned()).filter(|path| !path.is_empty()).collect());
        if !files.is_empty() {
            self.dropped(id, Dropped::Files { paths: files });
        }
        if !ui.input(|i| i.pointer.any_released()) {
            return;
        }
        let dropped = egui::DragAndDrop::payload::<H::Payload>(ui.ctx()).and_then(|payload| self.host.dropped(&payload));
        if let Some(dropped) = dropped {
            egui::DragAndDrop::clear_payload(ui.ctx());
            self.dropped(id, dropped);
        }
    }

    fn dropped(&mut self, id: u64, dropped: Dropped) {
        if let Dropped::Files { paths } = &dropped {
            self.host.accept_files(paths);
        }
        self.emit(id, UiEventKind::Drop(dropped));
    }

    fn drag_source(&mut self, ui: &mut egui::Ui, id: u64, drag: &Drag, children: &[Widget]) {
        let Some(payload) = self.host.drag(drag) else { return self.all(ui, children) };
        let source = egui::Id::unique(("plugin-drag", self.scope, id));
        let response = ui.dnd_drag_source(source, payload, |ui| self.all(ui, children)).response;
        self.register(id, &response, "Drag source");
    }

    fn image(&mut self, ui: &mut egui::Ui, id: u64, key: &str, size: [f32; 2]) {
        let size = vec2(extent(size[0]), extent(size[1]));
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, key));
        match self.texture(ui.ctx(), key) {
            Some(texture) => ui.painter().image(texture, rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE),
            None => ui.painter().rect_filled(rect, 2.0, self.theme.surface),
        };
        if response.hovered() {
            ui.painter().rect_stroke(rect, 2.0, Stroke::new(1.0, self.theme.accent), StrokeKind::Inside);
        }
        self.register(id, &response, key);
        if response.clicked() {
            self.emit(id, UiEventKind::Click);
        }
    }

    fn tabs(&mut self, ui: &mut egui::Ui, id: u64, options: &[String], selected: usize) {
        let selected = self.kept(ui, id).unwrap_or(selected);
        ui.horizontal(|ui| {
            for (index, option) in options.iter().enumerate() {
                let tab = ui.selectable_label(index == selected, option);
                self.host.register(&format!("{}.{id}.{index}", self.scope), &tab, option);
                if tab.clicked() && index != selected {
                    self.emit_kept(ui, id, index, UiEventKind::Number(index as f64));
                }
                self.last = Some(tab);
            }
        });
    }

    fn grid(&mut self, ui: &mut egui::Ui, id: u64, columns: usize, children: &[Widget]) {
        egui::Grid::new(id).show(ui, |ui| {
            for (index, child) in children.iter().enumerate() {
                self.scoped(ui, child);
                if (index + 1) % columns == 0 {
                    ui.end_row();
                }
            }
        });
    }

    fn popup(&mut self, ui: &mut egui::Ui, id: u64, text: &str, options: &[String], selected: usize) {
        let selected = self.kept(ui, id).unwrap_or(selected);
        let mut chosen = None;
        let shown = options.get(selected).cloned().unwrap_or_default();
        let mut items = Vec::new();
        let combo = self.host.combo_box(ui, egui::IdSalt::new(id), text, shown, &mut |ui| {
            for (index, option) in options.iter().enumerate() {
                let item = ui.selectable_label(index == selected, option);
                if item.clicked() {
                    chosen = Some(index);
                }
                items.push((index, item));
            }
        });
        for (index, item) in &items {
            self.host.register(&format!("{}.{id}.{index}", self.scope), item, &options[*index]);
        }
        self.register(id, &combo, text);
        if let Some(index) = chosen.filter(|index| *index != selected) {
            self.emit_kept(ui, id, index, UiEventKind::Number(index as f64));
        }
    }

    fn notice(&mut self, ui: &mut egui::Ui, tone: Tone, text: &str) {
        let t = self.theme;
        let (glyph, color, word) = match tone {
            Tone::Neutral => ("\u{2139}", t.text, "Note"),
            Tone::Good => ("\u{2714}", t.good, "Done"),
            Tone::Warn => ("\u{26a0}", t.warn, "Warning"),
            Tone::Bad => ("\u{2716}", t.error, "Error"),
        };
        let name = format!("{}: {text}", self.host.tr(word));
        let response = egui::Frame::new()
            .inner_margin(6.0)
            .corner_radius(4.0)
            .stroke(Stroke::new(1.0, color))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(glyph).font(FontId::proportional(12.0)).color(color));
                    ui.label(self.text(text, TextStyle::Body));
                })
            })
            .response;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, &name));
        self.label_registered(&response, &name);
    }

    fn canvas(&mut self, ui: &mut egui::Ui, id: u64, size: [f32; 2], shapes: &[Shape], hover: bool, name: Option<&str>) {
        let (rect, response) = ui.allocate_exact_size(vec2(extent(size[0]), extent(size[1])), Sense::click_and_drag());
        let name = name.map_or_else(|| self.host.tr("Plug-in drawing"), str::to_string);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, &name));
        self.register(id, &response, "Canvas");
        let painter = ui.painter_at(rect);
        for shape in shapes {
            self.shape(&painter, rect.min, shape);
        }
        for kind in pointers(ui, &response, rect, hover) {
            self.emit(id, kind);
        }
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        if response.has_focus() {
            let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: false, escape: false };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, arrows));
            painter.rect_stroke(rect, 2.0, Stroke::new(2.0, self.theme.accent), StrokeKind::Inside);
            for key in keys(ui) {
                self.emit(id, UiEventKind::Key(key));
            }
        }
        self.last = Some(response);
    }

    fn shape(&mut self, painter: &egui::Painter, origin: egui::Pos2, shape: &Shape) -> Option<()> {
        let at = |p: [f32; 2]| Some(origin + vec2(drawable(p[0])?, drawable(p[1])?));
        let stroke = |paint: Paint, width: f32| Stroke::new(extent(width), self.theme.paint(paint));
        match shape {
            Shape::Line { points, color, width } => {
                let points = points.iter().take(MAX_LINE_POINTS).copied().map(at).collect::<Option<Vec<_>>>()?;
                painter.add(egui::Shape::line(points, stroke(*color, *width)));
            }
            Shape::Bezier { points, color, width } => {
                let points = [at(points[0])?, at(points[1])?, at(points[2])?, at(points[3])?];
                painter.add(CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, stroke(*color, *width)));
            }
            Shape::Rect { min, max, fill, stroke: outline, radius } => {
                let rect = Rect::from_two_pos(at(*min)?, at(*max)?);
                if let Some(fill) = fill {
                    painter.rect_filled(rect, extent(*radius), self.theme.paint(*fill));
                }
                if let Some((paint, width)) = outline {
                    painter.rect_stroke(rect, extent(*radius), stroke(*paint, *width), StrokeKind::Inside);
                }
            }
            Shape::Circle { center, radius, fill, stroke: outline } => {
                let fill = fill.map_or(Color32::TRANSPARENT, |paint| self.theme.paint(paint));
                let outline = outline.map_or(Stroke::NONE, |(paint, width)| stroke(paint, width));
                painter.circle(at(*center)?, extent(*radius), fill, outline);
            }
            Shape::Text { pos, text, color, size } => {
                painter.text(at(*pos)?, Align2::LEFT_TOP, text, FontId::proportional(font_size(*size)), self.theme.paint(*color));
            }
            Shape::Polygon { points, fill } => {
                let points = points.iter().take(MAX_LINE_POINTS).copied().map(at).collect::<Option<Vec<_>>>()?;
                painter.add(filled_polygon(points, self.theme.paint(*fill), self.host.triangulate()));
            }
            Shape::Image { key, min, max } => {
                let rect = Rect::from_two_pos(at(*min)?, at(*max)?);
                let texture = self.texture(painter.ctx(), key)?;
                painter.image(texture, rect, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
            Shape::Unknown => {}
        }
        Some(())
    }
}

fn drawable(coordinate: f32) -> Option<f32> {
    coordinate.is_finite().then(|| coordinate.clamp(-MAX_EXTENT, MAX_EXTENT))
}

fn modifiers(held: egui::Modifiers) -> Modifiers {
    Modifiers { shift: held.shift, alt: held.alt, command: held.command }
}

fn keys(ui: &egui::Ui) -> Vec<Key> {
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::Key { key, pressed: true, modifiers: held, .. } if *key != egui::Key::Tab => {
                    Some(Key { name: key.name().to_string(), modifiers: modifiers(*held) })
                }
                _ => None,
            })
            .collect()
    })
}

fn pointers(ui: &egui::Ui, response: &egui::Response, rect: Rect, hover: bool) -> Vec<UiEventKind> {
    let held_id = response.id.with("held");
    let mut held = ui.data(|data| data.get_temp::<bool>(held_id)).unwrap_or(false);
    let visible = rect.intersect(ui.clip_rect());
    let over = response.contains_pointer();
    let mut out = Vec::new();
    ui.input(|i| {
        let make = |pos: egui::Pos2, phase, scroll: egui::Vec2| Pointer {
            pos: [pos.x - rect.min.x, pos.y - rect.min.y],
            phase,
            modifiers: modifiers(i.modifiers),
            scroll: [scroll.x, scroll.y],
        };
        let mut released = None;
        for event in &i.events {
            let on = |pos: &egui::Pos2| over && visible.contains(*pos);
            match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } if on(pos) => {
                    held = true;
                    out.push(UiEventKind::Pointer(make(*pos, PointerPhase::Down, egui::Vec2::ZERO)));
                }
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } if held => {
                    held = false;
                    released = Some(make(*pos, PointerPhase::Up, egui::Vec2::ZERO));
                    out.extend(released.map(UiEventKind::Pointer));
                }
                egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, .. } if on(pos) => {
                    out.push(UiEventKind::Context(make(*pos, PointerPhase::Down, egui::Vec2::ZERO)));
                }
                egui::Event::PointerMoved(pos) if held => out.push(UiEventKind::Pointer(make(*pos, PointerPhase::Drag, egui::Vec2::ZERO))),
                egui::Event::PointerMoved(pos) if hover && on(pos) => {
                    out.push(UiEventKind::Pointer(make(*pos, PointerPhase::Hover, egui::Vec2::ZERO)))
                }
                _ => {}
            }
        }
        if let Some(up) = released.filter(|_| i.pointer.button_double_clicked(egui::PointerButton::Primary)) {
            out.push(UiEventKind::Open(up));
        }
        if over
            && i.smooth_scroll_delta != egui::Vec2::ZERO
            && let Some(pos) = i.pointer.latest_pos()
        {
            out.push(UiEventKind::Pointer(make(pos, PointerPhase::Hover, i.smooth_scroll_delta)));
        }
    });
    ui.data_mut(|data| data.insert_temp(held_id, held));
    out
}
