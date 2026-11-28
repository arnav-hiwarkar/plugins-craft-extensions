use std::collections::BTreeMap;
use std::fmt::Display;

use crate::viewer::Overlay;
use crate::wire::{ControlsReply, Form, HookReply, MenuItem, PanelReply, Param, ParamKind, Shape, Widget};

/// Separates a marked key from its arguments in a string written by [`tr`].
pub const ARG: char = '\u{1f}';

/// A plugin's string tables in fallback order: the app's locale, then its language, then `en`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    tables: Vec<BTreeMap<String, String>>,
}

impl Words {
    /// Words looked up in `tables`, the first table that has a key wins.
    pub fn new(tables: Vec<BTreeMap<String, String>>) -> Words {
        Words { tables }
    }

    /// The text for `key` from the first table that has it.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.tables.iter().find_map(|table| table.get(key)).map(String::as_str)
    }

    /// The text for a whole string written as `@key`, or `@key` then arguments each after [`ARG`], with `{0}`, `{1}`
    /// filled in order. `None` when the string is not marked or no table has the key, so the string stays as it is.
    pub fn text(&self, marked: &str) -> Option<String> {
        let mut parts = marked.strip_prefix('@')?.split(ARG);
        let template = self.get(parts.next()?)?;
        let args: Vec<&str> = parts.collect();
        Some(fill(template, &args))
    }

    fn swap(&self, text: &mut String) {
        if let Some(shown) = self.text(text) {
            *text = shown;
        }
    }

    fn swap_all(&self, texts: &mut [String]) {
        texts.iter_mut().for_each(|text| self.swap(text));
    }

    fn widgets(&self, widgets: &mut [Widget]) {
        widgets.iter_mut().for_each(|widget| self.widget(widget));
    }

    fn widget(&self, widget: &mut Widget) {
        match widget {
            Widget::Label { text, .. }
            | Widget::Button { text, .. }
            | Widget::Checkbox { text, .. }
            | Widget::Slider { text, .. }
            | Widget::Number { text, .. }
            | Widget::Color { text, .. }
            | Widget::Progress { text, .. }
            | Widget::Tooltip { text }
            | Widget::IconButton { text, .. }
            | Widget::Toggle { text, .. }
            | Widget::Curve { text, .. }
            | Widget::Gradient { text, .. }
            | Widget::Name { text }
            | Widget::Notice { text, .. }
            | Widget::Link { text, .. }
            | Widget::Spinner { text } => self.swap(text),
            Widget::TextEdit { hint, .. } | Widget::TextArea { hint, .. } => self.swap(hint),
            Widget::Popup { text, options, .. } | Widget::Radio { text, options, .. } => {
                self.swap(text);
                self.swap_all(options);
            }
            Widget::Tabs { options, .. } => self.swap_all(options),
            Widget::Row { children, .. }
            | Widget::Column { children }
            | Widget::Enabled { children, .. }
            | Widget::Scroll { children, .. }
            | Widget::Grid { children, .. }
            | Widget::DropTarget { children, .. }
            | Widget::DragSource { children, .. } => self.widgets(children),
            Widget::Group { title, children } | Widget::Collapsing { title, children, .. } => {
                self.swap(title);
                self.widgets(children);
            }
            Widget::Split { first, second, .. } => {
                self.widgets(first);
                self.widgets(second);
            }
            Widget::Canvas { shapes, name, .. } => {
                if let Some(name) = name {
                    self.swap(name);
                }
                shapes.iter_mut().for_each(|shape| self.shape(shape));
            }
            Widget::List { columns, items, .. } => {
                columns.iter_mut().for_each(|column| self.swap(&mut column.title));
                items.iter_mut().for_each(|item| self.swap_all(&mut item.cells));
            }
            Widget::Text { spans } => spans.iter_mut().for_each(|span| self.swap(&mut span.text)),
            Widget::Menu { text, items, .. } => {
                if let Some(text) = text {
                    self.swap(text);
                }
                self.menu(items);
            }
            Widget::Separator
            | Widget::Space { .. }
            | Widget::Image { .. }
            | Widget::Gap { .. }
            | Widget::Focus { .. }
            | Widget::Frame { .. }
            | Widget::Unknown => {}
        }
    }

    fn menu(&self, items: &mut [MenuItem]) {
        for item in items {
            self.swap(&mut item.text);
            self.menu(&mut item.items);
        }
    }

    fn shape(&self, shape: &mut Shape) {
        if let Shape::Text { text, .. } = shape {
            self.swap(text);
        }
    }

    fn param(&self, param: &mut Param) {
        self.swap(&mut param.name);
        if let ParamKind::Popup { options, .. } = &mut param.kind {
            self.swap_all(options);
        }
    }
}

fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let arg = after.find('}').and_then(|close| after[..close].parse::<usize>().ok().and_then(|at| args.get(at)).map(|arg| (close, arg)));
        match arg {
            Some((close, arg)) => {
                out.push_str(arg);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A string the app shows as the text of `key` in the user's language, with `{0}`, `{1}` replaced by `args` in order.
/// Use it wherever a panel, form or overlay takes text; a key no string table has shows as written.
pub fn tr(key: &str, args: &[&dyn Display]) -> String {
    let mut marked = format!("@{key}");
    for arg in args {
        marked.push(ARG);
        marked.push_str(&arg.to_string());
    }
    marked
}

impl PanelReply {
    /// Replaces every user-facing `@key` text with its translation; typed values are never changed.
    pub fn localise(&mut self, words: &Words) {
        words.widgets(&mut self.widgets);
        words.menu(&mut self.menu);
        if let Some(announce) = &mut self.announce {
            words.swap(announce);
        }
    }
}

impl ControlsReply {
    /// Replaces every user-facing `@key` text with its translation; typed values are never changed.
    pub fn localise(&mut self, words: &Words) {
        words.widgets(&mut self.widgets);
    }
}

impl Form {
    /// Replaces the title, field names and popup options written as `@key` with their translations.
    pub fn localise(&mut self, words: &Words) {
        words.swap(&mut self.title);
        self.fields.iter_mut().for_each(|field| words.param(field));
    }
}

impl Overlay {
    /// Replaces mark text and handle names written as `@key` with their translations.
    pub fn localise(&mut self, words: &Words) {
        self.marks.iter_mut().for_each(|mark| words.shape(&mut mark.shape));
        self.handles.iter_mut().for_each(|handle| words.swap(&mut handle.name));
    }
}

impl HookReply {
    /// Replaces a veto reason written as `@key` with its translation.
    pub fn localise(&mut self, words: &Words) {
        if let HookReply::Veto { reason } = self {
            words.swap(reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Item, TextStyle};

    fn words() -> Words {
        let table = |pairs: &[(&str, &str)]| pairs.iter().map(|(key, text)| (key.to_string(), text.to_string())).collect();
        Words::new(vec![table(&[("a", "{1}: {0}"), ("b", "Bee")]), table(&[("b", "fallback"), ("c", "Sea {5} {x")])])
    }

    #[test]
    fn the_text_of_every_new_widget_canvas_name_and_announcement_is_translated() {
        let canvas = Widget::Canvas { id: 6, size: [1.0, 1.0], shapes: vec![], hover: false, name: Some("@b".into()) };
        let mut reply = PanelReply {
            widgets: vec![Widget::Enabled {
                enabled: false,
                children: vec![
                    Widget::Notice { tone: crate::wire::Tone::Warn, text: "@b".into() },
                    Widget::Link { id: 5, text: "@b".into(), url: "https://example.org/@b".into() },
                    Widget::Spinner { text: "@b".into() },
                    canvas,
                ],
            }],
            announce: Some("@b".into()),
            ..Default::default()
        };
        reply.localise(&words());
        let Widget::Enabled { children, .. } = &reply.widgets[0] else { panic!("a scope") };
        let texts: Vec<&str> = children
            .iter()
            .filter_map(|widget| match widget {
                Widget::Notice { text, .. } | Widget::Link { text, .. } | Widget::Spinner { text } => Some(text.as_str()),
                Widget::Canvas { name, .. } => name.as_deref(),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["Bee"; 4]);
        assert!(matches!(&children[1], Widget::Link { url, .. } if url == "https://example.org/@b"), "a link's address is never translated");
        assert_eq!(reply.announce.as_deref(), Some("Bee"));
    }

    #[test]
    fn a_marked_string_is_replaced_only_when_its_key_exists_and_args_fill_in_order() {
        let words = words();
        assert_eq!(words.text(&tr("a", &[&3, &"x"])).as_deref(), Some("x: 3"));
        assert_eq!(words.text("@b").as_deref(), Some("Bee"), "the first table that has a key wins");
        assert_eq!(words.text("@c").as_deref(), Some("Sea {5} {x"), "a placeholder without its argument stays");
        assert_eq!(words.text(&tr("a", &[&"{1}", &"y"])).as_deref(), Some("y: {1}"), "an argument is never filled again");
        assert_eq!(words.text("@ash"), None);
        assert_eq!(words.text("b"), None);

        let mut reply = PanelReply {
            widgets: vec![
                Widget::Label { text: "@ash".into(), style: TextStyle::Body },
                Widget::TextEdit { id: 1, value: "@a".into(), hint: "@b".into() },
                Widget::Row {
                    children: vec![Widget::List {
                        id: 2,
                        columns: Vec::new(),
                        count: 1,
                        first: 0,
                        items: vec![Item::cells(&["@b", "@ash"])],
                        selected: Vec::new(),
                        multi: false,
                        rows: 1,
                        edit: Default::default(),
                    }],
                    align: Default::default(),
                },
            ],
            menu: vec![MenuItem { text: "@b".into(), items: vec![MenuItem { text: "@b".into(), ..Default::default() }], ..Default::default() }],
            ..Default::default()
        };
        reply.localise(&words);
        let Widget::Label { text, .. } = &reply.widgets[0] else { panic!("a label") };
        assert_eq!(text, "@ash", "a user's text that is not a known key stays");
        assert_eq!(reply.widgets[1], Widget::TextEdit { id: 1, value: "@a".into(), hint: "Bee".into() }, "a typed value is never translated");
        let Widget::Row { children, .. } = &reply.widgets[2] else { panic!("a row") };
        let Widget::List { items, .. } = &children[0] else { panic!("a list") };
        assert_eq!(items[0].cells, ["Bee", "@ash"]);
        assert_eq!([reply.menu[0].text.as_str(), reply.menu[0].items[0].text.as_str()], ["Bee", "Bee"]);
    }
}
