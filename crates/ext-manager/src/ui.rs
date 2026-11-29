//! The egui view of the manager. One function, `show`, draws everything and returns the host's effects.

use crate::*;
use egui::{Color32, RichText};
use std::collections::BTreeMap;

/// Colours the view uses, so each app can match its own look.
#[derive(Clone, Debug)]
pub struct Theme {
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub warn: Color32,
    pub error: Color32,
    pub official: Color32,
    pub verified: Color32,
    pub community: Color32,
    pub local: Color32,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            text: Color32::from_gray(230),
            muted: Color32::from_gray(150),
            accent: Color32::from_rgb(90, 150, 240),
            warn: Color32::from_rgb(230, 170, 60),
            error: Color32::from_rgb(235, 90, 90),
            official: Color32::from_rgb(90, 150, 240),
            verified: Color32::from_rgb(80, 190, 130),
            community: Color32::from_gray(160),
            local: Color32::from_rgb(190, 150, 220),
        }
    }

    pub fn light() -> Self {
        Self {
            text: Color32::from_gray(25),
            muted: Color32::from_gray(100),
            accent: Color32::from_rgb(30, 90, 200),
            warn: Color32::from_rgb(170, 110, 0),
            error: Color32::from_rgb(190, 40, 40),
            official: Color32::from_rgb(30, 90, 200),
            verified: Color32::from_rgb(20, 130, 70),
            community: Color32::from_gray(90),
            local: Color32::from_rgb(120, 70, 160),
        }
    }

    fn tier(&self, tier: Tier) -> (Color32, Word) {
        match tier {
            Tier::Official => (self.official, Word::TierOfficial),
            Tier::Verified => (self.verified, Word::TierVerified),
            Tier::Community => (self.community, Word::TierCommunity),
            Tier::Local => (self.local, Word::TierLocal),
        }
    }
}

type Words<'a> = &'a dyn Fn(Word) -> String;

fn tab_word(tab: Tab) -> Word {
    match tab {
        Tab::Discover => Word::TabDiscover,
        Tab::Installed => Word::TabInstalled,
        Tab::Updates => Word::TabUpdates,
        Tab::Problems => Word::TabProblems,
    }
}

fn fix_word(fix: Fix) -> Word {
    match fix {
        Fix::Update => Word::FixUpdate,
        Fix::Reinstall => Word::FixReinstall,
        Fix::Review => Word::FixReview,
        Fix::Disable => Word::FixDisable,
        Fix::Uninstall => Word::FixUninstall,
        Fix::Restart => Word::FixRestart,
    }
}

fn badge(ui: &mut egui::Ui, theme: &Theme, words: Words, tier: Tier) {
    let (colour, word) = theme.tier(tier);
    egui::Frame::new()
        .stroke(egui::Stroke::new(1.0, colour))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(4, 1))
        .show(ui, |ui| ui.label(RichText::new(words(word)).small().strong().color(colour)));
}

fn saved_line(words: Words, age: u64) -> String {
    const HOUR: u64 = 60 * 60;
    let (word, n) = if age < 2 * 24 * HOUR { (Word::CatalogueSavedHours, age / HOUR) } else { (Word::CatalogueSavedDays, age / (24 * HOUR)) };
    words(word).replace("{n}", &n.to_string())
}

/// Told of every control [`show`] draws, each frame: its automation id, its response and its visible text.
pub type Register<'a> = &'a mut dyn FnMut(&str, &egui::Response, &str);

fn tab_id(tab: Tab) -> &'static str {
    match tab {
        Tab::Discover => "discover",
        Tab::Installed => "installed",
        Tab::Updates => "updates",
        Tab::Problems => "problems",
    }
}

fn fix_id(fix: Fix) -> &'static str {
    match fix {
        Fix::Update => "update",
        Fix::Reinstall => "reinstall",
        Fix::Review => "review",
        Fix::Disable => "disable",
        Fix::Uninstall => "uninstall",
        Fix::Restart => "restart",
    }
}

/// The controls of one frame: where each is reported, and what the pressed ones ask for.
struct Controls<'a> {
    register: Register<'a>,
    actions: Vec<Action>,
}

impl Controls<'_> {
    fn button(&mut self, ui: &mut egui::Ui, id: &str, text: String) -> bool {
        let response = ui.button(&text);
        (self.register)(id, &response, &text);
        response.clicked()
    }

    fn choice(&mut self, ui: &mut egui::Ui, id: &str, chosen: bool, text: &str, shown: RichText) -> bool {
        let response = ui.selectable_label(chosen, shown);
        (self.register)(id, &response, text);
        response.clicked()
    }
}

/// Draws the manager and returns the effects the host must carry out. `register` hears the automation id of
/// every control, all under `manager.`, so the app can find and press them.
pub fn show(model: &mut Model, ui: &mut egui::Ui, theme: &Theme, words: Words, register: Register) -> Vec<Effect> {
    let mut controls = Controls { register, actions: Vec::new() };
    header(model, ui, words, &mut controls);
    if let Some(n) = model.notice() {
        ui.colored_label(theme.error, n);
    }
    if model.tab() == Tab::Discover {
        let message = match model.catalogue() {
            CatalogueState::Offline => Some(words(Word::CatalogueOffline)),
            CatalogueState::Failed(m) => Some(format!("{}: {m}", words(Word::CatalogueFailed))),
            _ => model.catalogue_age().map(|age| saved_line(words, age)),
        };
        if let Some(m) = message {
            ui.colored_label(theme.warn, m);
        }
    }
    ui.separator();
    let detail = model.detail();
    if let Some(detail) = detail {
        ui.columns(2, |cols| {
            list(model, &mut cols[0], theme, words, &mut controls);
            details(model, &detail, &mut cols[1], theme, words, &mut controls);
        });
    } else {
        list(model, ui, theme, words, &mut controls);
    }
    consent(model, ui.ctx(), theme, words, &mut controls);
    controls.actions.into_iter().flat_map(|a| model.apply(a)).collect()
}

fn header(model: &Model, ui: &mut egui::Ui, words: Words, controls: &mut Controls) {
    ui.horizontal(|ui| {
        for tab in Tab::ALL {
            let label = format!("{} ({})", words(tab_word(tab)), model.count(tab));
            let id = format!("manager.tab.{}", tab_id(tab));
            if controls.choice(ui, &id, model.tab() == tab, &label, label.as_str().into()) {
                controls.actions.push(Action::SetTab(tab));
            }
        }
    });
    ui.horizontal(|ui| {
        let mut query = model.query().to_string();
        let hint = words(Word::SearchHint);
        let search = ui.add(egui::TextEdit::singleline(&mut query).hint_text(hint.as_str()));
        (controls.register)("manager.search", &search, &hint);
        if search.changed() {
            controls.actions.push(Action::SetQuery(query));
        }
        if controls.button(ui, "manager.install-file", words(Word::InstallFromFile)) {
            controls.actions.push(Action::ChooseFile);
        }
        if controls.button(ui, "manager.refresh", words(Word::Refresh)) {
            controls.actions.push(Action::Refresh);
        }
        if model.tab() == Tab::Updates && model.count(Tab::Updates) > 0 && controls.button(ui, "manager.update-all", words(Word::UpdateAll)) {
            controls.actions.push(Action::UpdateAll);
        }
        if model.busy() {
            ui.spinner();
        }
    });
}

fn list(model: &Model, ui: &mut egui::Ui, theme: &Theme, words: Words, controls: &mut Controls) {
    egui::ScrollArea::vertical().id_salt("manager-list").show(ui, |ui| {
        if model.tab() == Tab::Problems {
            let problems = model.problems();
            if problems.is_empty() {
                ui.label(RichText::new(words(Word::EmptyProblems)).color(theme.muted));
            }
            let mut named = BTreeMap::new();
            for p in problems {
                let app = p.app.as_ref().map(|app| format!(".{app}")).unwrap_or_default();
                let mut id = format!("manager.problem.{}{app}.{}", p.plugin, fix_id(p.fix));
                let same = named.entry(id.clone()).or_insert(0);
                *same += 1;
                if *same > 1 {
                    id = format!("{id}.{same}");
                }
                ui.group(|ui| {
                    if controls.choice(ui, &format!("{id}.select"), model.selected() == Some(p.plugin.as_str()), &p.name, p.name.as_str().into()) {
                        controls.actions.push(Action::Select(Some(p.plugin.clone())));
                    }
                    ui.colored_label(theme.warn, &p.message);
                    if controls.button(ui, &id, words(fix_word(p.fix))) {
                        controls.actions.push(Action::Fix { plugin: p.plugin.clone(), app: p.app.clone(), fix: p.fix });
                    }
                });
            }
            return;
        }
        let rows = model.rows(model.tab());
        if model.find_missing() {
            ui.label(RichText::new(words(Word::NotInCatalogue)).color(theme.muted));
            return;
        }
        if rows.is_empty() && model.catalogue() != &CatalogueState::Offline || rows.is_empty() && model.tab() != Tab::Discover {
            let word = match model.tab() {
                Tab::Discover => Word::EmptyDiscover,
                Tab::Installed => Word::EmptyInstalled,
                _ => Word::EmptyUpdates,
            };
            ui.label(RichText::new(words(word)).color(theme.muted));
        }
        for row in rows {
            card(model, &row, ui, theme, words, controls);
        }
    });
}

fn card(model: &Model, row: &Row, ui: &mut egui::Ui, theme: &Theme, words: Words, controls: &mut Controls) {
    let id = row.card.id.clone();
    let control = |name: &str| format!("manager.card.{}.{name}", row.card.id);
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let name = RichText::new(&row.card.name).strong();
            if controls.choice(ui, &control("select"), model.selected() == Some(id.as_str()), &row.card.name, name) {
                controls.actions.push(Action::Select(Some(id.clone())));
            }
            badge(ui, theme, words, row.card.tier);
            ui.label(RichText::new(&row.card.version).small().color(theme.muted));
        });
        ui.add(egui::Label::new(RichText::new(&row.card.summary).color(theme.muted)).wrap());
        if model.tab() == Tab::Discover && !row.installed && row.card.permissions_known {
            let line = if row.card.full_access {
                words(Word::FullAccess)
            } else if row.card.permissions.is_empty() {
                words(Word::NoPermissions)
            } else {
                format!("{}: {}", words(Word::Permissions), row.card.permissions.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", "))
            };
            ui.label(RichText::new(line).small().color(theme.muted));
        }
        if let Some(why) = &row.card.fetch_problem {
            ui.colored_label(theme.warn, why);
        }
        ui.horizontal(|ui| match model.tab() {
            Tab::Discover if !row.installed => {
                if let Some(why) = &row.card.incompatible {
                    ui.colored_label(theme.warn, why);
                } else if controls.button(ui, &control("install"), words(Word::Install)) {
                    controls.actions.push(Action::Install(id.clone()));
                }
            }
            Tab::Discover => {
                ui.label(words(Word::TabInstalled));
            }
            Tab::Updates => {
                if let Some(v) = &row.update
                    && controls.button(ui, &control("update"), format!("{} {v}", words(Word::Update)))
                {
                    controls.actions.push(Action::Update(id.clone()));
                }
                if let Some(held) = &row.card.held {
                    ui.colored_label(theme.warn, held_line(words, held));
                }
            }
            _ => {
                if let Some(app) = model.scope().single_app() {
                    if row.enabled_in.iter().any(|a| a == app) {
                        if controls.button(ui, &control("toggle"), words(Word::TurnOff)) {
                            controls.actions.push(Action::Disable { plugin: id.clone(), app: None });
                        }
                    } else if controls.button(ui, &control("toggle"), words(Word::TurnOn)) {
                        controls.actions.push(Action::Enable { plugin: id.clone(), app: None });
                    }
                } else if !row.enabled_in.is_empty() {
                    ui.label(format!("{}: {}", words(Word::EnabledIn), row.enabled_in.join(", ")));
                }
            }
        });
    });
}

fn details(model: &Model, d: &Detail, ui: &mut egui::Ui, theme: &Theme, words: Words, controls: &mut Controls) {
    let id = d.card.id.clone();
    egui::ScrollArea::vertical().id_salt("manager-detail").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.heading(&d.card.name);
            badge(ui, theme, words, d.card.tier);
            if controls.button(ui, "manager.detail.close", words(Word::Close)) {
                controls.actions.push(Action::Select(None));
            }
        });
        ui.label(format!("{}: {}   {}: {}", words(Word::Version), d.card.version, words(Word::By), d.card.author));
        ui.label(&d.card.summary);
        if let Some(why) = &d.card.incompatible {
            ui.colored_label(theme.warn, why);
        }
        if let Some(why) = &d.card.fetch_problem {
            ui.colored_label(theme.warn, why);
        }
        if let Some(held) = &d.card.held {
            ui.colored_label(theme.warn, held_line(words, held));
        }
        if let Some(r) = &d.card.revocation {
            let word = match r.kind {
                RevocationKind::Warn => Word::RevokedWarn,
                RevocationKind::Block => Word::RevokedBlock,
                RevocationKind::Disable => Word::RevokedDisable,
            };
            ui.colored_label(theme.error, format!("{}: {}", words(word), r.reason));
        }
        if d.card.permissions_known {
            ui.separator();
            ui.strong(words(Word::Permissions));
            if d.card.permissions.is_empty() && !d.card.full_access {
                ui.label(RichText::new(words(Word::NoPermissions)).color(theme.muted));
            }
            for p in &d.card.permissions {
                ui.label(p.text());
            }
            if d.card.full_access {
                ui.colored_label(theme.warn, words(Word::FullAccess));
            }
        }
        if let Some(p) = &d.installed {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for toggle in &d.toggles {
                    let named = |text: String| toggle.name.as_ref().map_or_else(|| text.clone(), |name| format!("{text} {name}"));
                    if let Some(why) = &toggle.cannot_run {
                        let line = toggle.name.as_ref().map_or_else(|| why.clone(), |name| format!("{name}: {why}"));
                        ui.label(RichText::new(line).color(theme.muted));
                        continue;
                    }
                    let word = if toggle.on { Word::TurnOff } else { Word::TurnOn };
                    if controls.button(ui, &format!("manager.detail.toggle.{}", toggle.app), named(words(word))) {
                        let (plugin, app) = (id.clone(), Some(toggle.app.clone()));
                        controls.actions.push(if toggle.on { Action::Disable { plugin, app } } else { Action::Enable { plugin, app } });
                    }
                }
                if model.scope().single_app().is_none() && p.enabled.is_empty() {
                    ui.label(RichText::new(words(Word::NotEnabled)).color(theme.muted));
                }
                if p.settings_panel.is_some() && controls.button(ui, "manager.detail.settings", words(Word::OpenSettings)) {
                    controls.actions.push(Action::OpenSettings(id.clone()));
                }
                if let Some(v) = &p.update
                    && controls.button(ui, "manager.detail.update", format!("{} {v}", words(Word::Update)))
                {
                    controls.actions.push(Action::Update(id.clone()));
                }
                if let Some(v) = &p.previous_version
                    && controls.button(ui, "manager.detail.rollback", format!("{} ({v})", words(Word::Rollback)))
                {
                    controls.actions.push(Action::Rollback(id.clone()));
                }
                if controls.button(ui, "manager.detail.uninstall", words(Word::Uninstall)) {
                    controls.actions.push(Action::Uninstall(id.clone()));
                }
            });
        } else if d.card.incompatible.is_none() && controls.button(ui, "manager.detail.install", words(Word::Install)) {
            controls.actions.push(Action::Install(id.clone()));
        }
        for (word, text) in [(Word::Help, &d.help), (Word::Changes, &d.changes)] {
            if let Some(text) = text {
                ui.separator();
                ui.strong(words(word));
                ui.label(text);
            }
        }
    });
}

fn held_line(words: Words, held: &Held) -> String {
    format!("{} {}: {}", words(Word::NewerVersion), held.version, held.reason)
}

fn consent(model: &Model, ctx: &egui::Context, theme: &Theme, words: Words, controls: &mut Controls) {
    let focused = egui::Id::unique("craft-ext-manager consent focus");
    let Some(c) = model.consent() else {
        ctx.data_mut(|data| data.remove_temp::<(String, String)>(focused));
        return;
    };
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        controls.actions.push(Action::Cancel);
    }
    let sheet = (c.plugin.clone(), c.app.clone());
    let title = words(if c.update { Word::ConsentUpdateTitle } else { Word::ConsentTitle });
    egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        ui.strong(format!("{} ({})", c.name, c.app));
        if c.permissions.is_empty() && !c.full_access {
            ui.label(words(Word::NoPermissions));
        }
        for p in &c.permissions {
            ui.label(p.text());
        }
        if c.full_access {
            ui.colored_label(theme.warn, words(Word::FullAccess));
        }
        ui.horizontal(|ui| {
            let text = words(Word::Allow);
            let allow = ui.button(&text);
            (controls.register)("manager.consent.allow", &allow, &text);
            if ctx.data(|data| data.get_temp::<(String, String)>(focused)).as_ref() != Some(&sheet) {
                allow.request_focus();
                ctx.data_mut(|data| data.insert_temp(focused, sheet.clone()));
            }
            if allow.clicked() {
                controls.actions.push(Action::Allow);
            }
            if controls.button(ui, "manager.consent.cancel", words(Word::Cancel)) {
                controls.actions.push(Action::Cancel);
            }
        });
    });
}
