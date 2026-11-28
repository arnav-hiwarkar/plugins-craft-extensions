use std::collections::HashMap;
use std::ops::RangeInclusive;

use crate::gradient::Gradient;
use crate::wire::{
    Align, AppEvent, Axis, ButtonStyle, Column, ColumnWidth, Drag, Dropped, FrameRequest, Gap, Item, Key, LIST_WINDOW, ListEdit, ListEvent,
    MAX_LIST_ITEMS, MIN_TIMER_MS, MenuItem, PANEL_MENU, Paint, PanelReply, Pointer, Shape, Span, TextStyle, Timer, Tone, Topic, UiEventKind, UiInput,
    Widget,
};

pub trait Panel: Send + 'static {
    fn ui(&mut self, ui: &mut Ui);
}

pub struct Ui<'a> {
    input: &'a UiInput,
    widgets: Vec<Widget>,
    seen: HashMap<u64, u32>,
    scope: u64,
    topics: Vec<Topic>,
    timers: Vec<Timer>,
    menu: Vec<MenuItem>,
    next: Option<u64>,
    off: bool,
    announce: Option<String>,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn hash(seed: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(seed, |h, b| (h ^ u64::from(*b)).wrapping_mul(FNV_PRIME))
}

impl<'a> Ui<'a> {
    pub fn new(input: &'a UiInput) -> Self {
        Ui {
            input,
            widgets: Vec::new(),
            seen: HashMap::new(),
            scope: FNV_OFFSET,
            topics: Vec::new(),
            timers: Vec::new(),
            menu: Vec::new(),
            next: None,
            off: false,
            announce: None,
        }
    }

    pub fn finish(self) -> Vec<Widget> {
        self.widgets
    }

    pub fn reply(self) -> PanelReply {
        PanelReply { widgets: self.widgets, topics: self.topics, timers: self.timers, menu: self.menu, announce: self.announce, legacy: false }
    }

    pub fn available(&self) -> [f32; 2] {
        self.input.size
    }

    pub fn keys(&self) -> &'a str {
        &self.input.keys
    }

    pub fn key(&self, chord: &str) -> bool {
        self.input.pressed.iter().any(|pressed| pressed.eq_ignore_ascii_case(chord))
    }

    pub fn panel_menu(&mut self, build: impl FnOnce(&mut Menu)) {
        self.menu = self.menu_items(PANEL_MENU, build);
    }

    pub fn frame(&mut self, key: &str, request: FrameRequest, size: [f32; 2]) -> bool {
        let id = self.id(key);
        self.widgets.push(Widget::Frame { id, request, size });
        matches!(self.event(id), Some(UiEventKind::Click))
    }

    pub fn on(&mut self, topic: Topic) -> Option<&'a AppEvent> {
        if !self.topics.contains(&topic) {
            self.topics.push(topic);
        }
        self.input.app.iter().find(|event| event.topic() == topic)
    }

    pub fn every(&mut self, name: &str, ms: u32) -> bool {
        self.timer(name, ms, true)
    }

    pub fn after(&mut self, name: &str, ms: u32) -> bool {
        self.timer(name, ms, false)
    }

    fn timer(&mut self, name: &str, ms: u32, repeat: bool) -> bool {
        self.timers.retain(|timer| timer.name != name);
        self.timers.push(Timer { name: name.into(), ms: ms.max(MIN_TIMER_MS), repeat });
        self.input.timers.iter().any(|fired| fired == name)
    }

    fn id(&mut self, key: &str) -> u64 {
        if let Some(id) = self.next.take() {
            return id;
        }
        let base = hash(self.scope, key.as_bytes());
        let nth = self.seen.entry(base).or_insert(0);
        *nth += 1;
        hash(base, &nth.to_le_bytes())
    }

    fn event(&self, id: u64) -> Option<&'a UiEventKind> {
        self.events_of(id).last()
    }

    fn events_of(&self, id: u64) -> impl DoubleEndedIterator<Item = &'a UiEventKind> + use<'a> {
        let off = self.off;
        self.input.events.iter().filter(move |e| !off && e.id == id).map(|e| &e.kind)
    }

    /// Builds `build` greyed out when `enabled` is false. Widgets inside keep their ids and take no events while
    /// disabled, so a stale click on them does nothing.
    pub fn enabled(&mut self, enabled: bool, build: impl FnOnce(&mut Ui<'a>)) {
        let off = self.off || !enabled;
        let outer = std::mem::replace(&mut self.off, off);
        let children = self.nested_in(self.scope, build);
        self.off = outer;
        self.widgets.push(Widget::Enabled { enabled, children });
    }

    /// Gives the next widget the id of `key` instead of one made from its label, so its events still reach it when
    /// the label changes.
    pub fn next_id(&mut self, key: &str) {
        self.next = None;
        self.next = Some(self.id(key));
    }

    /// A button drawn as the main action (`Primary`) or a destructive one (`Danger`).
    pub fn button_styled(&mut self, text: &str, style: ButtonStyle) -> bool {
        let id = self.id(text);
        self.widgets.push(Widget::Button { id, text: text.into(), enabled: true, style });
        matches!(self.event(id), Some(UiEventKind::Click))
    }

    /// A message with a tone the app shows with its own colours and an icon.
    pub fn notice(&mut self, tone: Tone, text: &str) {
        self.widgets.push(Widget::Notice { tone, text: text.into() });
    }

    /// A link the app opens in the browser. Only `https://` addresses are links; anything else is shown as a label.
    pub fn link(&mut self, text: &str, url: &str) {
        if !url.starts_with("https://") {
            return self.label(text);
        }
        let id = self.id(text);
        self.widgets.push(Widget::Link { id, text: text.into(), url: url.into() });
    }

    /// A busy indicator with what is being done.
    pub fn spinner(&mut self, text: &str) {
        self.widgets.push(Widget::Spinner { text: text.into() });
    }

    /// A row whose children pack against its end, as for an `OK` button on the right.
    pub fn row_end(&mut self, build: impl FnOnce(&mut Ui<'a>)) {
        let children = self.nested("row", build);
        self.widgets.push(Widget::Row { children, align: Align::End });
    }

    /// Text the app reads out to assistive tools and shows in its status line once, for a change away from focus.
    pub fn announce(&mut self, text: &str) {
        self.announce = Some(text.into());
    }

    fn styled(&mut self, text: &str, style: TextStyle) {
        self.widgets.push(Widget::Label { text: text.into(), style });
    }

    pub fn label(&mut self, text: &str) {
        self.styled(text, TextStyle::Body)
    }

    pub fn heading(&mut self, text: &str) {
        self.styled(text, TextStyle::Heading)
    }

    pub fn weak(&mut self, text: &str) {
        self.styled(text, TextStyle::Weak)
    }

    pub fn mono(&mut self, text: &str) {
        self.styled(text, TextStyle::Mono)
    }

    pub fn error(&mut self, text: &str) {
        self.styled(text, TextStyle::Error)
    }

    pub fn caption(&mut self, text: &str) {
        self.styled(text, TextStyle::Caption)
    }

    pub fn strong(&mut self, text: &str) {
        self.styled(text, TextStyle::Strong)
    }

    pub fn title(&mut self, text: &str) {
        self.styled(text, TextStyle::Title)
    }

    pub fn text(&mut self, spans: &[(&str, TextStyle)]) {
        let spans = spans.iter().map(|(text, style)| Span { text: text.to_string(), style: *style }).collect();
        self.widgets.push(Widget::Text { spans });
    }

    pub fn instance(&self) -> Option<&'a str> {
        self.input.instance.as_deref()
    }

    pub fn button(&mut self, text: &str) -> bool {
        self.button_enabled(text, true)
    }

    pub fn button_enabled(&mut self, text: &str, enabled: bool) -> bool {
        let id = self.id(text);
        self.widgets.push(Widget::Button { id, text: text.into(), enabled, style: ButtonStyle::Normal });
        enabled && matches!(self.event(id), Some(UiEventKind::Click))
    }

    pub fn checkbox(&mut self, text: &str, value: &mut bool) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Bool(new)) => std::mem::replace(value, *new) != *new,
            _ => false,
        };
        self.widgets.push(Widget::Checkbox { id, text: text.into(), value: *value });
        changed
    }

    fn number_event(&self, id: u64, value: &mut f64) -> bool {
        match self.event(id) {
            Some(UiEventKind::Number(new)) => std::mem::replace(value, *new) != *new,
            _ => false,
        }
    }

    pub fn slider(&mut self, text: &str, value: &mut f64, range: RangeInclusive<f64>) -> bool {
        let id = self.id(text);
        let changed = self.number_event(id, value);
        self.widgets.push(Widget::Slider { id, text: text.into(), value: *value, min: *range.start(), max: *range.end() });
        changed
    }

    pub fn number(&mut self, text: &str, value: &mut f64, speed: f64) -> bool {
        let id = self.id(text);
        let changed = self.number_event(id, value);
        self.widgets.push(Widget::Number { id, text: text.into(), value: *value, speed, range: None, decimals: None });
        changed
    }

    pub fn number_in(&mut self, text: &str, value: &mut f64, speed: f64, range: RangeInclusive<f64>, decimals: u8) -> bool {
        let id = self.id(text);
        let before = *value;
        let edited = self.number_event(id, value);
        *value = value.max(*range.start()).min(*range.end());
        self.widgets.push(Widget::Number {
            id,
            text: text.into(),
            value: *value,
            speed,
            range: Some([*range.start(), *range.end()]),
            decimals: Some(decimals),
        });
        edited && *value != before
    }

    pub fn text_edit(&mut self, key: &str, value: &mut String, hint: &str) -> bool {
        let id = self.id(key);
        let changed = match self.event(id) {
            Some(UiEventKind::Text(new)) if new != value => {
                value.clone_from(new);
                true
            }
            _ => false,
        };
        self.widgets.push(Widget::TextEdit { id, value: value.clone(), hint: hint.into() });
        changed
    }

    pub fn popup(&mut self, text: &str, selected: &mut usize, options: &[&str]) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Number(new)) => std::mem::replace(selected, *new as usize) != *new as usize,
            _ => false,
        };
        let options = options.iter().map(|o| o.to_string()).collect();
        self.widgets.push(Widget::Popup { id, text: text.into(), options, selected: *selected as u32 });
        changed
    }

    pub fn color(&mut self, text: &str, value: &mut [f32; 4]) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Color(new)) => std::mem::replace(value, *new) != *new,
            _ => false,
        };
        self.widgets.push(Widget::Color { id, text: text.into(), value: *value });
        changed
    }

    pub fn separator(&mut self) {
        self.widgets.push(Widget::Separator);
    }

    pub fn space(&mut self, size: f32) {
        self.widgets.push(Widget::Space { size });
    }

    pub fn keyed(&mut self, key: &str, build: impl FnOnce(&mut Ui<'a>)) {
        let scope = hash(hash(self.scope, b"keyed\x1f"), key.as_bytes());
        let outer_scope = std::mem::replace(&mut self.scope, scope);
        build(self);
        self.scope = outer_scope;
    }

    fn nested(&mut self, key: &str, build: impl FnOnce(&mut Ui<'a>)) -> Vec<Widget> {
        let scope = self.id(key);
        self.nested_in(scope, build)
    }

    pub fn row(&mut self, build: impl FnOnce(&mut Ui<'a>)) {
        let children = self.nested("row", build);
        self.widgets.push(Widget::Row { children, align: Align::Start });
    }

    pub fn column(&mut self, build: impl FnOnce(&mut Ui<'a>)) {
        let children = self.nested("column", build);
        self.widgets.push(Widget::Column { children });
    }

    pub fn group(&mut self, title: &str, build: impl FnOnce(&mut Ui<'a>)) {
        let children = self.nested(title, build);
        self.widgets.push(Widget::Group { title: title.into(), children });
    }

    pub fn canvas(&mut self, key: &str, size: [f32; 2], draw: impl FnOnce(&mut Canvas)) {
        let id = self.id(key);
        let mut canvas = Canvas {
            size,
            pointer: None,
            pointers: Vec::new(),
            keys: Vec::new(),
            context: None,
            opened: None,
            shapes: Vec::new(),
            hover: false,
            name: None,
        };
        for kind in self.events_of(id) {
            match kind {
                UiEventKind::Pointer(pointer) => canvas.pointers.push(*pointer),
                UiEventKind::Key(key) => canvas.keys.push(key.clone()),
                UiEventKind::Context(pointer) => canvas.context = Some(*pointer),
                UiEventKind::Open(pointer) => canvas.opened = Some(*pointer),
                _ => {}
            }
        }
        canvas.pointer = canvas.pointers.last().copied();
        draw(&mut canvas);
        self.widgets.push(Widget::Canvas { id, size, shapes: canvas.shapes, hover: canvas.hover, name: canvas.name });
    }

    pub fn image(&mut self, key: &str, size: [f32; 2]) -> bool {
        let id = self.id(key);
        self.widgets.push(Widget::Image { id, key: key.into(), size });
        matches!(self.event(id), Some(UiEventKind::Click))
    }

    pub fn scroll(&mut self, key: &str, height: f32, build: impl FnOnce(&mut Ui<'a>)) {
        let id = self.id(key);
        let children = self.nested_in(id, build);
        self.widgets.push(Widget::Scroll { id, height, rows: None, children });
    }

    pub fn scroll_rows(&mut self, key: &str, rows: u32, build: impl FnOnce(&mut Ui<'a>)) {
        let id = self.id(key);
        let children = self.nested_in(id, build);
        self.widgets.push(Widget::Scroll { id, height: 0.0, rows: Some(rows.max(1)), children });
    }

    pub fn collapsing(&mut self, title: &str, open_by_default: bool, build: impl FnOnce(&mut Ui<'a>)) {
        let id = self.id(title);
        let children = self.nested_in(id, build);
        self.widgets.push(Widget::Collapsing { id, title: title.into(), open: open_by_default, children });
    }

    pub fn tabs(&mut self, selected: &mut usize, options: &[&str]) -> bool {
        let id = self.id(&options.join("\u{1f}"));
        let changed = match self.event(id) {
            Some(UiEventKind::Number(new)) => std::mem::replace(selected, *new as usize) != *new as usize,
            _ => false,
        };
        let options = options.iter().map(|o| o.to_string()).collect();
        self.widgets.push(Widget::Tabs { id, options, selected: *selected as u32 });
        changed
    }

    pub fn progress(&mut self, fraction: f32, text: &str) {
        self.widgets.push(Widget::Progress { fraction, text: text.into() });
    }

    pub fn tooltip(&mut self, text: &str) {
        self.widgets.push(Widget::Tooltip { text: text.into() });
    }

    pub fn grid(&mut self, columns: u32, build: impl FnOnce(&mut Ui<'a>)) {
        let id = self.id("grid");
        let children = self.nested_in(id, build);
        self.widgets.push(Widget::Grid { id, columns, children });
    }

    pub fn drop_target(&mut self, key: &str, build: impl FnOnce(&mut Ui<'a>)) -> Option<&'a Dropped> {
        let id = self.id(key);
        let children = self.nested_in(id, build);
        self.widgets.push(Widget::DropTarget { id, children });
        self.events_of(id).rev().find_map(|kind| match kind {
            UiEventKind::Drop(dropped) => Some(dropped),
            _ => None,
        })
    }

    pub fn drag_source(&mut self, key: &str, drag: Drag, build: impl FnOnce(&mut Ui<'a>)) {
        let id = self.id(key);
        let children = self.nested_in(id, build);
        self.widgets.push(Widget::DragSource { id, drag, children });
    }

    pub fn toggled(&self, key: &str) -> Option<(usize, bool)> {
        self.list_events(key).rev().find_map(|event| match event {
            ListEvent::Toggle { row, open } => Some((*row as usize, *open)),
            _ => None,
        })
    }

    pub fn list_events(&self, key: &str) -> impl DoubleEndedIterator<Item = &'a ListEvent> + use<'a> {
        let base = hash(self.scope, key.as_bytes());
        let nth = self.seen.get(&base).copied().unwrap_or(0) + 1;
        self.events_of(hash(base, &nth.to_le_bytes())).filter_map(|kind| match kind {
            UiEventKind::List(event) => Some(event),
            _ => None,
        })
    }

    pub fn list<S: Selection>(&mut self, key: &str, count: usize, selected: &mut S, item: impl FnMut(usize) -> Item) -> Picked {
        self.rows_of(key, Vec::new(), ListEdit::default(), count, selected, item)
    }

    pub fn list_with<S: Selection>(
        &mut self,
        key: &str,
        options: &ListOptions,
        count: usize,
        selected: &mut S,
        item: impl FnMut(usize) -> Item,
    ) -> Picked {
        let width = |at: usize| options.widths.get(at).copied().unwrap_or_default();
        let columns = options.columns.iter().enumerate().map(|(at, title)| Column { title: title.to_string(), width: width(at) }).collect();
        let sorted = options.sorted.map(|(column, descending)| (column as u32, descending));
        let edit = ListEdit { rename: options.rename, reorder: options.reorder, sortable: options.sortable, sorted };
        let picked = self.rows_of(key, columns, edit, count, selected, item);
        if let Some(Widget::List { rows, .. }) = self.widgets.last_mut() {
            *rows = options.rows;
        }
        picked
    }

    pub fn table<S: Selection>(&mut self, key: &str, columns: &[&str], count: usize, selected: &mut S, item: impl FnMut(usize) -> Item) -> Picked {
        let columns = columns.iter().map(|title| Column { title: title.to_string(), ..Default::default() }).collect();
        self.rows_of(key, columns, ListEdit::default(), count, selected, item)
    }

    fn rows_of<S: Selection>(
        &mut self,
        key: &str,
        columns: Vec<Column>,
        edit: ListEdit,
        count: usize,
        selected: &mut S,
        mut item: impl FnMut(usize) -> Item,
    ) -> Picked {
        let id = self.id(key);
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        let mut picked = Picked::default();
        for kind in self.events_of(id) {
            match kind {
                UiEventKind::List(ListEvent::Select(rows)) => {
                    let rows: Vec<u32> = rows.iter().copied().filter(|row| *row < count).collect();
                    picked.selected |= selected.set(&rows);
                }
                UiEventKind::List(ListEvent::Activate(row)) if *row < count => picked.activated = Some(*row as usize),
                UiEventKind::List(ListEvent::Toggle { row, open }) if *row < count => picked.toggled = Some((*row as usize, *open)),
                UiEventKind::List(ListEvent::Rename { row, text }) if edit.rename && *row < count => {
                    picked.renamed = Some((*row as usize, text.clone()))
                }
                UiEventKind::List(ListEvent::Move { rows, to }) if edit.reorder && *to <= count && rows.iter().all(|row| *row < count) => {
                    picked.moved = Some((rows.iter().map(|row| *row as usize).collect(), *to as usize));
                }
                UiEventKind::List(ListEvent::Sort { column, descending }) if edit.sortable => picked.sorted = Some((*column as usize, *descending)),
                _ => {}
            }
        }
        let view = self.input.views.iter().find(|view| view.id == id);
        let first = view.map_or(0, |view| view.first).min(count);
        let shown = view.map_or(LIST_WINDOW, |view| view.count).min(MAX_LIST_ITEMS).min(count - first);
        let items = (first..first + shown).map(|row| item(row as usize)).collect();
        let selected = selected.rows().into_iter().filter(|row| *row < count).collect();
        self.widgets.push(Widget::List { id, columns, count, first, items, selected, multi: S::MULTI, rows: 0, edit });
        picked
    }

    pub fn icon_button(&mut self, icon: &str, text: &str) -> bool {
        self.icon_button_enabled(icon, text, true)
    }

    pub fn icon_button_enabled(&mut self, icon: &str, text: &str, enabled: bool) -> bool {
        let id = self.id(text);
        self.widgets.push(Widget::IconButton { id, icon: icon.into(), text: text.into(), enabled });
        enabled && matches!(self.event(id), Some(UiEventKind::Click))
    }

    pub fn toggle(&mut self, text: &str, value: &mut bool) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Bool(new)) => std::mem::replace(value, *new) != *new,
            _ => false,
        };
        self.widgets.push(Widget::Toggle { id, text: text.into(), value: *value });
        changed
    }

    pub fn radio(&mut self, text: &str, selected: &mut usize, options: &[&str]) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Number(new)) if (*new as usize) < options.len() => std::mem::replace(selected, *new as usize) != *new as usize,
            _ => false,
        };
        let options = options.iter().map(|o| o.to_string()).collect();
        self.widgets.push(Widget::Radio { id, text: text.into(), options, selected: *selected as u32 });
        changed
    }

    pub fn text_area(&mut self, key: &str, value: &mut String, hint: &str, rows: u32) -> bool {
        let id = self.id(key);
        let changed = match self.event(id) {
            Some(UiEventKind::Text(new)) if new != value => {
                value.clone_from(new);
                true
            }
            _ => false,
        };
        self.widgets.push(Widget::TextArea { id, value: value.clone(), hint: hint.into(), rows: rows.max(1) });
        changed
    }

    pub fn menu(&mut self, text: &str, build: impl FnOnce(&mut Menu)) {
        let id = self.id(text);
        let items = self.menu_items(id, build);
        self.widgets.push(Widget::Menu { id, text: Some(text.into()), items });
    }

    pub fn context_menu(&mut self, build: impl FnOnce(&mut Menu)) {
        let id = self.id("context menu");
        let items = self.menu_items(id, build);
        self.widgets.push(Widget::Menu { id, text: None, items });
    }

    fn menu_items(&self, id: u64, build: impl FnOnce(&mut Menu)) -> Vec<MenuItem> {
        let picked = match self.event(id) {
            Some(UiEventKind::Number(index)) => Some(*index as u32),
            _ => None,
        };
        let mut menu = Menu { items: Vec::new(), picked, next: 0 };
        build(&mut menu);
        menu.items
    }

    pub fn split(&mut self, key: &str, axis: Axis, first: impl FnOnce(&mut Ui<'a>), second: impl FnOnce(&mut Ui<'a>)) {
        let id = self.id(key);
        let first = self.nested_in(hash(id, b"first"), first);
        let second = self.nested_in(hash(id, b"second"), second);
        self.widgets.push(Widget::Split { id, axis, first, second });
    }

    pub fn curve(&mut self, text: &str, points: &mut Vec<[f64; 2]>) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Points(new)) if crate::curve::check_points(new).is_ok() && new != points => {
                points.clone_from(new);
                true
            }
            _ => false,
        };
        self.widgets.push(Widget::Curve { id, text: text.into(), points: points.clone() });
        changed
    }

    pub fn gradient(&mut self, text: &str, value: &mut Gradient) -> bool {
        let id = self.id(text);
        let changed = match self.event(id) {
            Some(UiEventKind::Gradient(new)) if new.check().is_ok() && new != value => {
                value.clone_from(new);
                true
            }
            _ => false,
        };
        self.widgets.push(Widget::Gradient { id, text: text.into(), value: value.clone() });
        changed
    }

    pub fn gap(&mut self, gap: Gap) {
        self.widgets.push(Widget::Gap { gap });
    }

    pub fn name(&mut self, text: &str) {
        self.widgets.push(Widget::Name { text: text.into() });
    }

    pub fn focus(&mut self) {
        self.widgets.push(Widget::Focus { call: self.input.call });
    }

    fn nested_in(&mut self, scope: u64, build: impl FnOnce(&mut Ui<'a>)) -> Vec<Widget> {
        let outer_scope = std::mem::replace(&mut self.scope, scope);
        let outer_widgets = std::mem::take(&mut self.widgets);
        build(self);
        self.scope = outer_scope;
        std::mem::replace(&mut self.widgets, outer_widgets)
    }
}

pub trait Selection {
    const MULTI: bool;
    fn rows(&self) -> Vec<u32>;
    fn set(&mut self, rows: &[u32]) -> bool;
}

impl Selection for Option<usize> {
    const MULTI: bool = false;

    fn rows(&self) -> Vec<u32> {
        self.iter().map(|row| *row as u32).collect()
    }

    fn set(&mut self, rows: &[u32]) -> bool {
        let new = rows.first().map(|row| *row as usize);
        std::mem::replace(self, new) != new
    }
}

impl Selection for Vec<usize> {
    const MULTI: bool = true;

    fn rows(&self) -> Vec<u32> {
        self.iter().map(|row| *row as u32).collect()
    }

    fn set(&mut self, rows: &[u32]) -> bool {
        let new: Vec<usize> = rows.iter().map(|row| *row as usize).collect();
        std::mem::replace(self, new.clone()) != new
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picked {
    pub selected: bool,
    pub activated: Option<usize>,
    pub toggled: Option<(usize, bool)>,
    pub renamed: Option<(usize, String)>,
    pub moved: Option<(Vec<usize>, usize)>,
    pub sorted: Option<(usize, bool)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListOptions<'c> {
    pub columns: &'c [&'c str],
    pub widths: &'c [ColumnWidth],
    pub rows: u32,
    pub rename: bool,
    pub reorder: bool,
    pub sortable: bool,
    pub sorted: Option<(usize, bool)>,
}

pub struct Menu {
    items: Vec<MenuItem>,
    picked: Option<u32>,
    next: u32,
}

impl Menu {
    fn add(&mut self, item: MenuItem) -> bool {
        let index = self.next;
        self.next += 1;
        self.items.push(item);
        self.picked == Some(index)
    }

    pub fn item(&mut self, text: &str) -> bool {
        self.add(MenuItem { text: text.into(), ..Default::default() })
    }

    pub fn item_enabled(&mut self, text: &str, enabled: bool) -> bool {
        self.add(MenuItem { text: text.into(), disabled: !enabled, ..Default::default() }) && enabled
    }

    pub fn check(&mut self, text: &str, value: &mut bool) -> bool {
        let picked = self.add(MenuItem { text: text.into(), checked: Some(*value), ..Default::default() });
        if picked {
            *value = !*value;
            if let Some(item) = self.items.last_mut() {
                item.checked = Some(*value);
            }
        }
        picked
    }

    pub fn separator(&mut self) {
        self.add(MenuItem { separator: true, ..Default::default() });
    }

    pub fn submenu(&mut self, text: &str, build: impl FnOnce(&mut Menu)) {
        self.add(MenuItem { text: text.into(), ..Default::default() });
        let mut inner = Menu { items: Vec::new(), picked: self.picked, next: self.next };
        build(&mut inner);
        self.next = inner.next;
        if let Some(item) = self.items.last_mut() {
            item.items = inner.items;
        }
    }
}

pub struct Canvas {
    pub size: [f32; 2],
    pub pointer: Option<Pointer>,
    pub pointers: Vec<Pointer>,
    pub keys: Vec<Key>,
    pub context: Option<Pointer>,
    pub opened: Option<Pointer>,
    shapes: Vec<Shape>,
    hover: bool,
    name: Option<String>,
}

impl Canvas {
    /// Asks the app for pointer moves while no button is held. Without it the canvas gets presses, drags, releases,
    /// keys and scrolls only.
    pub fn hover(&mut self) {
        self.hover = true;
    }

    /// What the drawing shows, read out by assistive tools.
    pub fn describe(&mut self, text: &str) {
        self.name = Some(text.into());
    }

    pub fn line(&mut self, points: &[[f32; 2]], color: Paint, width: f32) {
        self.shapes.push(Shape::Line { points: points.to_vec(), color, width });
    }

    pub fn bezier(&mut self, points: [[f32; 2]; 4], color: Paint, width: f32) {
        self.shapes.push(Shape::Bezier { points, color, width });
    }

    pub fn rect(&mut self, min: [f32; 2], max: [f32; 2], fill: Option<Paint>, stroke: Option<(Paint, f32)>, radius: f32) {
        self.shapes.push(Shape::Rect { min, max, fill, stroke, radius });
    }

    pub fn circle(&mut self, center: [f32; 2], radius: f32, fill: Option<Paint>, stroke: Option<(Paint, f32)>) {
        self.shapes.push(Shape::Circle { center, radius, fill, stroke });
    }

    pub fn text(&mut self, pos: [f32; 2], text: &str, color: Paint, size: f32) {
        self.shapes.push(Shape::Text { pos, text: text.into(), color, size });
    }

    pub fn polygon(&mut self, points: &[[f32; 2]], fill: Paint) {
        self.shapes.push(Shape::Polygon { points: points.to_vec(), fill });
    }

    pub fn image(&mut self, key: &str, min: [f32; 2], max: [f32; 2]) {
        self.shapes.push(Shape::Image { key: key.into(), min, max });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Modifiers, PointerPhase, UiEvent};

    fn frame(events: Vec<UiEvent>, build: impl FnOnce(&mut Ui)) -> Vec<Widget> {
        let input = UiInput { events, size: [200.0, 100.0], ..Default::default() };
        let mut ui = Ui::new(&input);
        build(&mut ui);
        ui.finish()
    }

    fn id_of(widget: &Widget) -> u64 {
        match widget {
            Widget::Button { id, .. } | Widget::Slider { id, .. } | Widget::Number { id, .. } | Widget::Checkbox { id, .. } => *id,
            other => panic!("no id on {other:?}"),
        }
    }

    #[test]
    fn number_in_clamps_a_value_outside_its_range_but_reports_a_change_only_for_an_edit() {
        let mut value = 150.0;
        let mut changed = Vec::new();
        let widgets = frame(vec![], |ui| changed.push(ui.number_in("Size", &mut value, 1.0, 0.0..=100.0, 0)));
        let id = id_of(&widgets[0]);
        frame(vec![UiEvent { id, kind: UiEventKind::Number(40.0) }], |ui| changed.push(ui.number_in("Size", &mut value, 1.0, 0.0..=100.0, 0)));
        frame(vec![UiEvent { id, kind: UiEventKind::Number(400.0) }], |ui| changed.push(ui.number_in("Size", &mut value, 1.0, 0.0..=100.0, 0)));
        assert_eq!((changed, value), (vec![false, true, true], 100.0));
    }

    #[test]
    fn a_click_reaches_only_the_button_it_was_made_on_even_with_equal_labels() {
        let first = frame(vec![], |ui| {
            ui.button("Apply");
            ui.row(|ui| {
                ui.button("Apply");
            });
        });
        let Widget::Row { children, .. } = &first[1] else { panic!("row expected") };
        let inner = id_of(&children[0]);
        assert_ne!(id_of(&first[0]), inner);

        let mut clicks = (false, false);
        frame(vec![UiEvent { id: inner, kind: UiEventKind::Click }], |ui| {
            clicks.0 = ui.button("Apply");
            ui.row(|ui| clicks.1 = ui.button("Apply"));
        });
        assert_eq!(clicks, (false, true));
    }

    #[test]
    fn a_click_on_a_widget_inside_a_disabled_scope_does_nothing() {
        let build = |enabled: bool, ui: &mut Ui| {
            let mut amount = 0.5;
            let mut acted = false;
            ui.enabled(enabled, |ui| {
                acted |= ui.button("Export");
                acted |= ui.slider("Scale", &mut amount, 0.0..=1.0);
            });
            acted
        };
        let widgets = frame(vec![], |ui| {
            build(true, ui);
        });
        let Widget::Enabled { children, .. } = &widgets[0] else { panic!("a scope") };
        let (button, slider) = (id_of(&children[0]), id_of(&children[1]));
        let stale = vec![UiEvent { id: button, kind: UiEventKind::Click }, UiEvent { id: slider, kind: UiEventKind::Number(0.9) }];
        let mut acted = [false; 2];
        let disabled = frame(stale.clone(), |ui| acted[0] = build(false, ui));
        frame(stale, |ui| acted[1] = build(true, ui));
        assert_eq!(acted, [false, true]);
        let Widget::Enabled { enabled: false, children } = &disabled[0] else { panic!("a disabled scope") };
        assert_eq!((id_of(&children[0]), id_of(&children[1])), (button, slider), "ids do not move when the scope is disabled");
    }

    #[test]
    fn next_id_keeps_a_buttons_click_when_its_label_changes_in_the_same_call() {
        let render = |frame_number: u32, ui: &mut Ui| {
            ui.next_id("render");
            let clicked = ui.button(&format!("Render frame {frame_number}"));
            let plain = ui.button(&format!("Plain {frame_number}"));
            (clicked, plain)
        };
        let widgets = frame(vec![], |ui| {
            render(12, ui);
        });
        let clicks = vec![UiEvent { id: id_of(&widgets[0]), kind: UiEventKind::Click }, UiEvent { id: id_of(&widgets[1]), kind: UiEventKind::Click }];
        let mut got = (false, false);
        frame(clicks, |ui| got = render(13, ui));
        assert_eq!(got, (true, false), "the keyed button keeps its click, the label-made id loses it");
    }

    #[test]
    fn a_link_to_anything_but_https_is_a_label_and_an_announcement_reaches_the_reply() {
        let input = UiInput::default();
        let mut ui = Ui::new(&input);
        ui.link("Help", "https://example.org/help");
        ui.link("Run", "javascript:alert(1)");
        ui.link("Local", "file:///etc/passwd");
        ui.announce("Analysis done");
        let reply = ui.reply();
        assert!(matches!(&reply.widgets[0], Widget::Link { url, .. } if url == "https://example.org/help"));
        assert!(reply.widgets[1..].iter().all(|widget| matches!(widget, Widget::Label { .. })));
        assert_eq!(reply.announce.as_deref(), Some("Analysis done"));
    }

    #[test]
    fn a_canvas_asks_for_hover_only_when_its_draw_calls_hover_and_carries_its_description() {
        let widgets = frame(vec![], |ui| {
            ui.canvas("plain", [10.0, 10.0], |_| {});
            ui.canvas("graph", [10.0, 10.0], |canvas| {
                canvas.hover();
                canvas.describe("Node graph, 3 nodes");
            });
        });
        assert!(matches!(&widgets[0], Widget::Canvas { hover: false, name: None, .. }));
        assert!(matches!(&widgets[1], Widget::Canvas { hover: true, name: Some(name), .. } if name == "Node graph, 3 nodes"));
    }

    fn presets(ui: &mut Ui, names: &[&str]) -> Vec<String> {
        let mut deleted = Vec::new();
        for name in names {
            ui.keyed(name, |ui| {
                ui.row(|ui| {
                    ui.label(name);
                    if ui.button("Delete") {
                        deleted.push(name.to_string());
                    }
                });
            });
        }
        deleted
    }

    #[test]
    fn a_click_on_a_keyed_list_item_reaches_that_item_after_an_item_is_inserted_above_it() {
        let shown = frame(vec![], |ui| {
            presets(ui, &["warm", "cool", "dusk"]);
        });
        let Widget::Row { children, .. } = &shown[2] else { panic!("row expected") };
        let dusk = id_of(&children[1]);
        let mut deleted = Vec::new();
        frame(vec![UiEvent { id: dusk, kind: UiEventKind::Click }], |ui| deleted = presets(ui, &["new", "warm", "cool", "dusk"]));
        assert_eq!(deleted, vec!["dusk".to_string()]);
    }

    #[test]
    fn a_slider_event_updates_the_value_and_the_widget_shows_the_new_value() {
        let id = id_of(
            &frame(vec![], |ui| {
                ui.slider("Speed", &mut 1.0, 0.0..=10.0);
            })[0],
        );
        let mut speed = 1.0;
        let mut changed = false;
        let widgets = frame(vec![UiEvent { id, kind: UiEventKind::Number(7.5) }], |ui| {
            changed = ui.slider("Speed", &mut speed, 0.0..=10.0);
        });
        assert!(changed);
        assert_eq!(speed, 7.5);
        assert!(matches!(widgets[0], Widget::Slider { value, .. } if value == 7.5));
    }

    #[test]
    fn a_number_in_a_range_declares_it_and_keeps_an_event_inside_it() {
        let id = id_of(
            &frame(vec![], |ui| {
                ui.number_in("Count", &mut 5.0, 1.0, 0.0..=100.0, 0);
            })[0],
        );
        let mut count = 5.0;
        let mut changed = false;
        let widgets = frame(vec![UiEvent { id, kind: UiEventKind::Number(150.0) }], |ui| {
            changed = ui.number_in("Count", &mut count, 1.0, 0.0..=100.0, 0);
        });
        assert!(changed);
        assert_eq!(count, 100.0);
        assert_eq!(widgets[0], Widget::Number { id, text: "Count".into(), value: 100.0, speed: 1.0, range: Some([0.0, 100.0]), decimals: Some(0) });
        let plain = frame(vec![], |ui| {
            ui.number("Count", &mut 5.0, 1.0);
        });
        assert_eq!(plain[0], Widget::Number { id, text: "Count".into(), value: 5.0, speed: 1.0, range: None, decimals: None });
    }

    #[test]
    fn ids_stay_stable_when_an_unrelated_widget_appears_above() {
        let before = id_of(
            &frame(vec![], |ui| {
                ui.button("Delete");
            })[0],
        );
        let after = frame(vec![], |ui| {
            ui.label("3 items");
            ui.checkbox("Confirm", &mut false);
            ui.button("Delete");
        });
        assert_eq!(id_of(&after[2]), before);
    }

    #[test]
    fn an_image_is_a_widget_with_its_key_and_size_and_a_click_on_it_returns_true() {
        let widgets = frame(vec![], |ui| {
            ui.image("thumb/3", [64.0, 48.0]);
        });
        let Widget::Image { id, key, size } = &widgets[0] else { panic!("image expected, got {widgets:?}") };
        assert_eq!((key.as_str(), *size), ("thumb/3", [64.0, 48.0]));
        let mut clicked = false;
        frame(vec![UiEvent { id: *id, kind: UiEventKind::Click }], |ui| clicked = ui.image("thumb/3", [64.0, 48.0]));
        assert!(clicked);
    }

    #[test]
    fn scroll_collapsing_and_grid_hold_their_children_with_ids_distinct_from_the_same_widget_outside() {
        let widgets = frame(vec![], |ui| {
            ui.button("Go");
            ui.scroll("list", 120.0, |ui| {
                ui.button("Go");
            });
            ui.collapsing("More", false, |ui| ui.label("hidden"));
            ui.grid(3, |ui| {
                ui.label("a");
                ui.label("b");
            });
        });
        let Widget::Scroll { height, children, .. } = &widgets[1] else { panic!("scroll expected") };
        assert_eq!(*height, 120.0);
        assert_ne!(id_of(&children[0]), id_of(&widgets[0]));
        assert!(
            matches!(&widgets[2], Widget::Collapsing { title, open: false, children, .. } if title == "More" && matches!(&children[..], [Widget::Label { text, style: TextStyle::Body, .. }] if text == "hidden"))
        );
        assert!(matches!(&widgets[3], Widget::Grid { columns: 3, children, .. } if children.len() == 2));
    }

    #[test]
    fn tabs_take_the_chosen_index_and_progress_and_tooltip_carry_their_text() {
        let Widget::Tabs { id, .. } = frame(vec![], |ui| {
            ui.tabs(&mut 0, &["A", "B"]);
        })[0]
            .clone()
        else {
            panic!("tabs expected")
        };
        let mut selected = 0;
        let mut changed = false;
        let widgets = frame(vec![UiEvent { id, kind: UiEventKind::Number(1.0) }], |ui| {
            changed = ui.tabs(&mut selected, &["A", "B"]);
            ui.progress(0.25, "1 of 4");
            ui.tooltip("Apply the preset");
        });
        assert_eq!((changed, selected), (true, 1));
        assert!(matches!(&widgets[0], Widget::Tabs { selected: 1, options, .. } if options == &vec!["A".to_string(), "B".to_string()]));
        assert_eq!(widgets[1], Widget::Progress { fraction: 0.25, text: "1 of 4".into() });
        assert_eq!(widgets[2], Widget::Tooltip { text: "Apply the preset".into() });
    }

    #[test]
    fn a_canvas_gets_polygons_images_and_the_pointer_with_modifiers_and_scroll() {
        let Widget::Canvas { id, .. } = frame(vec![], |ui| ui.canvas("graph", [100.0, 100.0], |_| {}))[0].clone() else { panic!("canvas expected") };
        let pointer = Pointer {
            pos: [4.0, 5.0],
            phase: PointerPhase::Down,
            modifiers: crate::wire::Modifiers { shift: false, alt: true, command: false },
            scroll: [0.0, -3.0],
        };
        let mut seen = None;
        let widgets = frame(vec![UiEvent { id, kind: UiEventKind::Pointer(pointer) }], |ui| {
            ui.canvas("graph", [100.0, 100.0], |c| {
                seen = c.pointer;
                c.polygon(&[[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]], Paint::Accent);
                c.image("bg", [0.0, 0.0], [100.0, 100.0]);
            })
        });
        assert_eq!(seen, Some(pointer));
        let Widget::Canvas { shapes, .. } = &widgets[0] else { panic!("canvas expected") };
        assert_eq!(shapes[0], Shape::Polygon { points: vec![[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]], fill: Paint::Accent });
        assert_eq!(shapes[1], Shape::Image { key: "bg".into(), min: [0.0, 0.0], max: [100.0, 100.0] });
    }

    #[test]
    fn a_pointer_from_an_older_host_without_modifiers_still_reads() {
        let pointer: Pointer = serde_json::from_str(r#"{"pos":[1.0,2.0],"phase":"drag"}"#).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pointer, Pointer::new([1.0, 2.0], PointerPhase::Drag));
    }

    #[test]
    fn keys_typed_while_the_panel_has_focus_reach_the_ui() {
        let input = UiInput { keys: "ab".into(), ..Default::default() };
        assert_eq!(Ui::new(&input).keys(), "ab");
    }

    fn input(events: Vec<UiEvent>, app: Vec<AppEvent>, timers: &[&str]) -> UiInput {
        UiInput { events, app, timers: timers.iter().map(|t| t.to_string()).collect(), size: [200.0, 100.0], ..Default::default() }
    }

    #[test]
    fn a_canvas_sees_every_pointer_and_key_of_the_call_in_order_and_its_pointer_is_the_last() {
        let Widget::Canvas { id, .. } = frame(vec![], |ui| ui.canvas("pad", [50.0, 50.0], |_| {}))[0].clone() else { panic!("canvas expected") };
        let shift = Modifiers { shift: true, alt: false, command: false };
        let events = vec![
            UiEvent { id, kind: UiEventKind::Pointer(Pointer::new([1.0, 1.0], PointerPhase::Down)) },
            UiEvent { id, kind: UiEventKind::Key(Key { name: "ArrowLeft".into(), modifiers: shift }) },
            UiEvent { id, kind: UiEventKind::Pointer(Pointer::new([2.0, 1.0], PointerPhase::Drag)) },
            UiEvent { id: id + 1, kind: UiEventKind::Pointer(Pointer::new([9.0, 9.0], PointerPhase::Up)) },
        ];
        let (mut pointers, mut keys, mut last) = (vec![], vec![], None);
        frame(events, |ui| {
            ui.canvas("pad", [50.0, 50.0], |c| {
                pointers = c.pointers.iter().map(|p| (p.pos, p.phase)).collect();
                keys = c.keys.clone();
                last = c.pointer.map(|p| p.pos);
            })
        });
        assert_eq!(pointers, vec![([1.0, 1.0], PointerPhase::Down), ([2.0, 1.0], PointerPhase::Drag)]);
        assert_eq!(keys, vec![Key { name: "ArrowLeft".into(), modifiers: shift }]);
        assert_eq!(last, Some([2.0, 1.0]));
    }

    #[test]
    fn a_panel_subscribes_and_arms_timers_in_its_reply_and_sees_what_was_delivered() {
        let selection = AppEvent::Selection { layers: vec![3], properties: vec![], keyframes: 0 };
        let delivered = input(vec![], vec![selection.clone()], &["tick"]);
        let mut ui = Ui::new(&delivered);
        assert_eq!(ui.on(Topic::Selection), Some(&selection));
        assert_eq!(ui.on(Topic::Time), None);
        assert!(ui.every("tick", 5));
        assert!(!ui.after("hide", 2000));
        let reply = ui.reply();
        assert_eq!(reply.topics, vec![Topic::Selection, Topic::Time]);
        assert_eq!(
            reply.timers,
            vec![Timer { name: "tick".into(), ms: MIN_TIMER_MS, repeat: true }, Timer { name: "hide".into(), ms: 2000, repeat: false }]
        );
    }

    #[test]
    fn a_drop_target_returns_what_was_dropped_on_it() {
        let widgets = frame(vec![], |ui| {
            ui.drop_target("bin", |ui| ui.label("Drop here"));
        });
        let Widget::DropTarget { id, children } = &widgets[0] else { panic!("drop target expected, got {widgets:?}") };
        assert_eq!(children, &vec![Widget::Label { text: "Drop here".into(), style: TextStyle::Body }]);
        let dropped = Dropped::Files { paths: vec!["/tmp/a.png".into()] };
        let mut got = None;
        frame(vec![UiEvent { id: *id, kind: UiEventKind::Drop(dropped.clone()) }], |ui| {
            got = ui.drop_target("bin", |ui| ui.label("Drop here")).cloned()
        });
        assert_eq!(got, Some(dropped));
    }

    #[test]
    fn a_reply_from_an_older_sdk_is_a_bare_widget_list_and_reads_as_a_legacy_reply() {
        let old: PanelReply = serde_json::from_str(r#"[{"w":"label","text":"hi","style":"body"}]"#).unwrap_or_else(|e| panic!("{e}"));
        assert!(old.legacy);
        assert_eq!(old.widgets, vec![Widget::Label { text: "hi".into(), style: TextStyle::Body }]);
        let new: PanelReply =
            serde_json::from_value(serde_json::to_value(PanelReply { topics: vec![Topic::Time], ..Default::default() }).unwrap_or_default())
                .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((new.legacy, new.topics), (false, vec![Topic::Time]));
    }

    fn list_frame(events: Vec<UiEvent>, views: Vec<crate::wire::View>, selected: &mut Option<usize>, built: &mut Vec<usize>) -> (Widget, Picked) {
        let input = UiInput { events, views, ..Default::default() };
        let mut ui = Ui::new(&input);
        let picked = ui.list("files", 100_000, selected, |row| {
            built.push(row);
            Item::new(&format!("file {row}"))
        });
        (ui.finish().remove(0), picked)
    }

    #[test]
    fn a_list_builds_only_the_rows_of_its_view_and_reports_selection_activation_and_toggles() {
        let (mut selected, mut built) = (None, Vec::new());
        let (widget, _) = list_frame(vec![], vec![], &mut selected, &mut built);
        let Widget::List { id, count, first, items, .. } = &widget else { panic!("list expected") };
        assert_eq!((*count, *first, items.len(), built.len()), (100_000, 0, LIST_WINDOW as usize, LIST_WINDOW as usize));
        let (id, view) = (*id, crate::wire::View { id: *id, first: 99_990, count: 64 });
        built.clear();
        let events = vec![
            UiEvent { id, kind: UiEventKind::List(ListEvent::Select(vec![99_995, 200_000])) },
            UiEvent { id, kind: UiEventKind::List(ListEvent::Activate(99_995)) },
            UiEvent { id, kind: UiEventKind::List(ListEvent::Toggle { row: 3, open: true }) },
        ];
        let (widget, picked) = list_frame(events, vec![view], &mut selected, &mut built);
        assert_eq!(picked, Picked { selected: true, activated: Some(99_995), toggled: Some((3, true)), ..Default::default() });
        assert_eq!(selected, Some(99_995));
        assert_eq!(built, (99_990..100_000).collect::<Vec<_>>());
        let Widget::List { first, selected, multi, items, .. } = widget else { panic!("list expected") };
        assert_eq!((first, selected, multi, items[0].cells[0].as_str()), (99_990, vec![99_995], false, "file 99990"));
    }

    #[test]
    fn toggled_reads_the_toggle_of_the_next_list_with_that_key_before_its_rows_are_built() {
        let ids = {
            let input = UiInput::default();
            let mut ui = Ui::new(&input);
            ui.list("tree", 2, &mut None, |_| Item::new("a"));
            ui.list("tree", 2, &mut None, |_| Item::new("a"));
            ui.finish().iter().filter_map(|widget| if let Widget::List { id, .. } = widget { Some(*id) } else { None }).collect::<Vec<_>>()
        };
        let input =
            UiInput { events: vec![UiEvent { id: ids[1], kind: UiEventKind::List(ListEvent::Toggle { row: 1, open: true }) }], ..Default::default() };
        let mut ui = Ui::new(&input);
        assert_eq!(ui.toggled("tree"), None);
        ui.list("tree", 2, &mut None, |_| Item::new("a"));
        let before = ui.toggled("tree");
        let picked = ui.list("tree", 2, &mut None, |_| Item::new("a"));
        assert_eq!((before, picked.toggled), (Some((1, true)), Some((1, true))));
    }

    #[test]
    fn list_events_read_a_lists_sort_and_rename_in_order_before_its_rows_are_built() {
        let id = id_of_list(&frame(vec![], |ui| {
            ui.list("names", 3, &mut None, |_| Item::new("a"));
        }));
        let sort = ListEvent::Sort { column: 1, descending: true };
        let rename = ListEvent::Rename { row: 0, text: "New".into() };
        let events = vec![
            UiEvent { id, kind: UiEventKind::List(sort.clone()) },
            UiEvent { id, kind: UiEventKind::Click },
            UiEvent { id, kind: UiEventKind::List(rename.clone()) },
        ];
        let mut read = Vec::new();
        frame(events, |ui| {
            read = ui.list_events("names").cloned().collect();
            ui.list("names", 3, &mut None, |_| Item::new("a"));
            read.extend(ui.list_events("names").cloned());
        });
        assert_eq!(read, vec![sort, rename]);
    }

    #[test]
    fn a_table_carries_its_columns_and_a_multi_selection() {
        let input = UiInput::default();
        let mut ui = Ui::new(&input);
        let mut selected = vec![1, 2];
        ui.table("t", &["Name", "Size"], 3, &mut selected, |row| Item::cells(&["a", &row.to_string()]).depth(1).open(false));
        let Widget::List { columns, items, selected, multi, .. } = &ui.finish()[0] else { panic!("list expected") };
        assert_eq!(columns.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Name", "Size"]);
        assert_eq!(
            (selected.clone(), *multi, items[2].cells.clone(), items[2].depth, items[2].open),
            (vec![1, 2], true, vec!["a".into(), "2".into()], 1, Some(false))
        );
    }

    fn menu_frame(events: Vec<UiEvent>, pinned: &mut bool) -> (Vec<Widget>, Vec<&'static str>) {
        let input = UiInput { events, ..Default::default() };
        let mut ui = Ui::new(&input);
        let mut picked = Vec::new();
        ui.menu("More", |m| {
            if m.item("Rename") {
                picked.push("rename");
            }
            m.check("Pinned", pinned);
            m.separator();
            m.submenu("Sort", |m| {
                if m.item("By name") {
                    picked.push("by name");
                }
            });
            if m.item_enabled("Delete", false) {
                picked.push("delete");
            }
        });
        (ui.finish(), picked)
    }

    #[test]
    fn a_menu_numbers_its_items_depth_first_and_a_pick_reaches_only_that_item() {
        let mut pinned = false;
        let (widgets, _) = menu_frame(vec![], &mut pinned);
        let Widget::Menu { id, text, items } = &widgets[0] else { panic!("menu expected") };
        assert_eq!((text.as_deref(), items.len(), items[3].items[0].text.as_str(), items[4].disabled), (Some("More"), 5, "By name", true));
        let pick = |index: f64| vec![UiEvent { id: *id, kind: UiEventKind::Number(index) }];
        assert_eq!(menu_frame(pick(4.0), &mut pinned).1, vec!["by name"]);
        assert_eq!(menu_frame(pick(0.0), &mut pinned).1, vec!["rename"]);
        assert_eq!(menu_frame(pick(5.0), &mut pinned).1, Vec::<&str>::new());
        let (widgets, _) = menu_frame(pick(1.0), &mut pinned);
        let Widget::Menu { items, .. } = &widgets[0] else { panic!("menu expected") };
        assert_eq!((pinned, items[1].checked), (true, Some(true)));
    }

    #[test]
    fn new_value_widgets_take_their_events_and_focus_names_the_call_it_was_asked_in() {
        let ids = frame(vec![], |ui| {
            ui.toggle("Live", &mut false);
            ui.radio("Mode", &mut 0, &["A", "B"]);
            ui.text_area("notes", &mut String::new(), "Notes", 4);
            ui.curve("Shape", &mut vec![[0.0, 0.0], [1.0, 1.0]]);
            ui.icon_button("trash", "Delete");
        });
        let id = |at: usize| match &ids[at] {
            Widget::Toggle { id, .. }
            | Widget::Radio { id, .. }
            | Widget::TextArea { id, .. }
            | Widget::Curve { id, .. }
            | Widget::IconButton { id, .. } => *id,
            other => panic!("{other:?}"),
        };
        let events = vec![
            UiEvent { id: id(0), kind: UiEventKind::Bool(true) },
            UiEvent { id: id(1), kind: UiEventKind::Number(1.0) },
            UiEvent { id: id(2), kind: UiEventKind::Text("a\nb".into()) },
            UiEvent { id: id(3), kind: UiEventKind::Points(vec![[0.0, 0.0], [0.5, 0.8], [1.0, 1.0]]) },
            UiEvent { id: id(4), kind: UiEventKind::Click },
        ];
        let input = UiInput { events, call: 7, ..Default::default() };
        let mut ui = Ui::new(&input);
        let (mut live, mut mode, mut notes, mut shape) = (false, 0, String::new(), vec![[0.0, 0.0], [1.0, 1.0]]);
        let changed = [
            ui.toggle("Live", &mut live),
            ui.radio("Mode", &mut mode, &["A", "B"]),
            ui.text_area("notes", &mut notes, "Notes", 4),
            ui.curve("Shape", &mut shape),
            ui.icon_button("trash", "Delete"),
        ];
        ui.focus();
        assert_eq!(changed, [true; 5]);
        assert_eq!((live, mode, notes.as_str(), shape.len()), (true, 1, "a\nb", 3));
        assert_eq!(ui.finish().last(), Some(&Widget::Focus { call: 7 }));
    }

    #[test]
    fn a_split_keeps_ids_of_its_two_sides_apart_and_scroll_rows_is_a_token_height() {
        let widgets = frame(vec![], |ui| {
            ui.split(
                "panes",
                Axis::Horizontal,
                |ui| {
                    ui.button("Go");
                },
                |ui| {
                    ui.button("Go");
                },
            );
            ui.scroll_rows("log", 6, |ui| ui.label("x"));
        });
        let Widget::Split { first, second, axis, .. } = &widgets[0] else { panic!("split expected") };
        assert_eq!(*axis, Axis::Horizontal);
        assert_ne!(id_of(&first[0]), id_of(&second[0]));
        assert!(matches!(&widgets[1], Widget::Scroll { rows: Some(6), .. }));
    }

    #[test]
    fn an_editable_list_reports_rename_move_and_sort_only_when_it_allows_them() {
        let id = id_of_list(&frame(vec![], |ui| {
            ui.list("names", 3, &mut None, |_| Item::new("a"));
        }));
        let events = vec![
            UiEvent { id, kind: UiEventKind::List(ListEvent::Rename { row: 1, text: "New".into() }) },
            UiEvent { id, kind: UiEventKind::List(ListEvent::Move { rows: vec![2], to: 0 }) },
            UiEvent { id, kind: UiEventKind::List(ListEvent::Sort { column: 1, descending: true }) },
        ];
        let mut picked = (Picked::default(), Picked::default());
        frame(events.clone(), |ui| picked.0 = ui.list("names", 3, &mut None, |_| Item::new("a")));
        let options =
            ListOptions { columns: &["Name", "Size"], rename: true, reorder: true, sortable: true, sorted: Some((0, false)), ..Default::default() };
        let widgets = frame(events, |ui| picked.1 = ui.list_with("names", &options, 3, &mut None, |_| Item::cells(&["a", "1"])));
        assert_eq!((picked.0.renamed, picked.0.moved, picked.0.sorted), (None, None, None));
        assert_eq!((picked.1.renamed, picked.1.moved, picked.1.sorted), (Some((1, "New".into())), Some((vec![2], 0)), Some((1, true))));
        let Widget::List { edit, columns, .. } = &widgets[0] else { panic!("list expected") };
        assert_eq!((edit.sorted, columns.len()), (Some((0, false)), 2));
    }

    #[test]
    fn list_options_set_the_shown_rows_and_column_widths_and_a_disabled_icon_button_takes_no_click() {
        let options = ListOptions { columns: &["Name", "Size"], widths: &[ColumnWidth::Fill], rows: 6, ..Default::default() };
        let widgets = frame(vec![], |ui| {
            ui.list_with("names", &options, 3, &mut None, |_| Item::cells(&["a", "1"]));
        });
        let Widget::List { rows, columns, .. } = &widgets[0] else { panic!("list expected") };
        let widths: Vec<ColumnWidth> = columns.iter().map(|column| column.width).collect();
        assert_eq!((*rows, widths), (6, vec![ColumnWidth::Fill, ColumnWidth::Auto]));
        let id = match &frame(vec![], |ui| {
            ui.icon_button_enabled("trash", "Delete", false);
        })[0]
        {
            Widget::IconButton { id, enabled: false, .. } => *id,
            other => panic!("a disabled icon button expected, not {other:?}"),
        };
        let mut clicked = true;
        frame(vec![UiEvent { id, kind: UiEventKind::Click }], |ui| clicked = ui.icon_button_enabled("trash", "Delete", false));
        assert!(!clicked);
    }

    fn id_of_list(widgets: &[Widget]) -> u64 {
        match widgets {
            [Widget::List { id, .. }, ..] => *id,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_panel_reads_its_own_keys_and_its_panel_menu_pick_and_a_canvas_its_context_and_open_clicks() {
        let menu_id = PANEL_MENU;
        let canvas = match &frame(vec![], |ui| ui.canvas("graph", [10.0, 10.0], |_| {}))[0] {
            Widget::Canvas { id, .. } => *id,
            other => panic!("{other:?}"),
        };
        let at = Pointer::new([3.0, 4.0], PointerPhase::Down);
        let events = vec![
            UiEvent { id: menu_id, kind: UiEventKind::Number(1.0) },
            UiEvent { id: canvas, kind: UiEventKind::Context(at) },
            UiEvent { id: canvas, kind: UiEventKind::Open(at) },
        ];
        let input = UiInput { events, pressed: vec!["Delete".into()], ..Default::default() };
        let mut ui = Ui::new(&input);
        let (mut reset, mut seen) = (false, (None, None));
        ui.panel_menu(|m| {
            m.item("Zoom to Fit");
            reset = m.item("Reset View");
        });
        ui.canvas("graph", [10.0, 10.0], |c| seen = (c.context, c.opened));
        let keys = (ui.key("delete"), ui.key("Cmd+D"));
        let reply = ui.reply();
        assert_eq!((reset, seen, keys), (true, (Some(at), Some(at)), (true, false)));
        assert_eq!(reply.menu.iter().map(|item| item.text.as_str()).collect::<Vec<_>>(), ["Zoom to Fit", "Reset View"]);
    }
}
