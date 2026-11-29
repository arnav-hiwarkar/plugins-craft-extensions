use crate::backend::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// One app the manager can manage plugins for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub version: String,
}

/// What the manager manages: the hosting app, or every app (the launcher).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    App { id: String, version: String },
    Suite { apps: Vec<AppInfo> },
}

impl Scope {
    /// The app that enable and disable act on when no app is named.
    pub fn single_app(&self) -> Option<&str> {
        match self {
            Scope::App { id, .. } => Some(id),
            Scope::Suite { .. } => None,
        }
    }

    /// Ids of the apps in scope.
    pub fn app_ids(&self) -> Vec<String> {
        match self {
            Scope::App { id, .. } => vec![id.clone()],
            Scope::Suite { apps } => apps.iter().map(|a| a.id.clone()).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tab {
    Discover,
    Installed,
    Updates,
    Problems,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Discover, Tab::Installed, Tab::Updates, Tab::Problems];
}

/// Work for a `Backend`. Every job is self-contained so it can run on any thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    Load,
    Install(Source),
    Uninstall(String),
    /// `digest` is the bundle digest the person saw; the enable is refused when the files no longer have it.
    Enable {
        id: String,
        app: String,
        grants: Vec<String>,
        full_access: bool,
        digest: Option<String>,
        installation: Option<String>,
    },
    Disable {
        id: String,
        app: String,
    },
    Update(String),
    Rollback(String),
    ReadText {
        id: String,
        kind: TextKind,
    },
}

/// What a finished job produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobResult {
    Loaded { installed: Result<Vec<Plugin>, String>, catalogue: Result<Listing, CatalogueError> },
    Text(Option<String>),
    Done(Result<Option<String>, String>),
}

/// A job together with its result, fed back through `Action::Finished`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub job: Job,
    pub result: JobResult,
}

impl Job {
    /// Runs the job against the backend.
    pub fn execute(self, backend: &mut dyn Backend) -> Outcome {
        let result = match &self {
            Job::Load => JobResult::Loaded { installed: backend.installed(), catalogue: backend.catalogue() },
            Job::Install(source) => JobResult::Done(backend.install(source.clone()).map(Some)),
            Job::Uninstall(id) => JobResult::Done(backend.uninstall(id).map(|_| None)),
            Job::Enable { id, app, grants, full_access, digest, installation } => {
                JobResult::Done(backend.enable_shown(id, app, grants, *full_access, digest.as_deref(), installation.as_deref()).map(|_| None))
            }
            Job::Disable { id, app } => JobResult::Done(backend.disable(id, app).map(|_| None)),
            Job::Update(id) => JobResult::Done(backend.update(id).map(|_| None)),
            Job::Rollback(id) => JobResult::Done(backend.rollback(id).map(|_| None)),
            Job::ReadText { id, kind } => JobResult::Text(backend.text(id, *kind)),
        };
        Outcome { job: self, result }
    }
}

/// Everything the UI or the host can ask the model to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    SetTab(Tab),
    SetQuery(String),
    /// Opens Discover showing only the plugin with exactly this id, or a not-in-the-catalogue state; typing a query ends it.
    Find(String),
    Select(Option<String>),
    Refresh,
    Install(String),
    InstallFile(PathBuf),
    ChooseFile,
    Uninstall(String),
    Enable {
        plugin: String,
        app: Option<String>,
    },
    Disable {
        plugin: String,
        app: Option<String>,
    },
    Allow,
    Cancel,
    Update(String),
    UpdateAll,
    Rollback(String),
    OpenSettings(String),
    Fix {
        plugin: String,
        app: Option<String>,
        fix: Fix,
    },
    Finished(Outcome),
}

/// What the host must carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Work(Job),
    OpenSettings { plugin: String, panel: String },
    RestartPlugin(String),
    PickFile,
    Notice(String),
}

/// State of the catalogue as Discover shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogueState {
    Loading,
    Ready(Vec<Card>),
    Offline,
    Failed(String),
}

/// The permission sheet the user must answer before a plugin is turned on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    pub plugin: String,
    pub name: String,
    pub app: String,
    pub permissions: Vec<Permission>,
    pub full_access: bool,
    pub update: bool,
    /// The bundle digest of the files this sheet describes.
    pub digest: Option<String>,
    /// The installation those files belong to.
    pub installation: Option<String>,
}

/// One line of a tab's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub card: Card,
    pub installed: bool,
    pub enabled_in: Vec<String>,
    pub update: Option<String>,
}

/// One thing to fix in the Problems tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub plugin: String,
    pub name: String,
    pub app: Option<String>,
    pub message: String,
    pub fix: Fix,
}

/// One app's Turn on or Turn off control in an installed plugin's details.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toggle {
    pub app: String,
    /// The app's name, shown beside the control; none in an app's own manager.
    pub name: Option<String>,
    pub on: bool,
    /// Why the app cannot run the installed version; it shows the reason instead of Turn on.
    pub cannot_run: Option<String>,
}

/// The selected plugin, installed or from the catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub card: Card,
    pub installed: Option<Plugin>,
    /// One control per app in scope, for an installed plugin.
    pub toggles: Vec<Toggle>,
    pub help: Option<String>,
    pub changes: Option<String>,
}

/// The manager's state.
#[derive(Debug)]
pub struct Model {
    scope: Scope,
    tab: Tab,
    query: String,
    find: Option<String>,
    selected: Option<String>,
    installed: Vec<Plugin>,
    catalogue: CatalogueState,
    saved_age: Option<u64>,
    consent: Option<Consent>,
    texts: BTreeMap<(String, TextKind), Option<String>>,
    check_wider: Vec<String>,
    busy: usize,
    notice: Option<String>,
}

pub(crate) fn is_wider(plugin: &Plugin, enable: &AppEnable) -> bool {
    let missing = plugin.card.permissions.iter().any(|p| !enable.granted.contains(&p.id));
    missing || (plugin.card.full_access && !enable.full_access)
}

fn blocked(card: &Card) -> bool {
    matches!(&card.revocation, Some(r) if r.kind != RevocationKind::Warn)
}

impl Model {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            tab: Tab::Installed,
            query: String::new(),
            find: None,
            selected: None,
            installed: Vec::new(),
            catalogue: CatalogueState::Loading,
            saved_age: None,
            consent: None,
            texts: BTreeMap::new(),
            check_wider: Vec::new(),
            busy: 0,
            notice: None,
        }
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn tab(&self) -> Tab {
        self.tab
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    /// The id Discover is narrowed to by [`Action::Find`].
    pub fn find(&self) -> Option<&str> {
        self.find.as_deref()
    }
    /// Whether [`Action::Find`] is active, the catalogue loaded, and it has no such plugin for this scope.
    pub fn find_missing(&self) -> bool {
        self.find.is_some() && self.tab == Tab::Discover && matches!(self.catalogue, CatalogueState::Ready(_)) && self.rows(Tab::Discover).is_empty()
    }
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }
    pub fn catalogue(&self) -> &CatalogueState {
        &self.catalogue
    }

    /// Seconds since the saved catalogue shown was signed, when it could not be refreshed just now.
    pub fn catalogue_age(&self) -> Option<u64> {
        self.saved_age
    }
    pub fn consent(&self) -> Option<&Consent> {
        self.consent.as_ref()
    }
    pub fn busy(&self) -> bool {
        self.busy > 0
    }
    /// The last error or message, until the next action.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
    pub fn installed(&self) -> &[Plugin] {
        &self.installed
    }

    fn plugin(&self, id: &str) -> Option<&Plugin> {
        self.installed.iter().find(|p| p.card.id == id)
    }

    fn in_scope(&self, card: &Card) -> bool {
        match &self.scope {
            Scope::App { id, .. } => card.apps.is_empty() || card.apps.contains(id),
            Scope::Suite { .. } => true,
        }
    }

    fn matches(&self, card: &Card) -> bool {
        let q = self.query.trim().to_lowercase();
        q.is_empty() || [&card.name, &card.id, &card.summary, &card.author].iter().any(|s| s.to_lowercase().contains(&q))
    }

    fn row(&self, card: &Card) -> Row {
        let plugin = self.plugin(&card.id);
        Row {
            card: plugin.map_or_else(|| card.clone(), |p| p.card.clone()),
            installed: plugin.is_some(),
            enabled_in: plugin.map(|p| p.enabled.iter().filter(|e| self.scope_has(&e.app)).map(|e| e.app.clone()).collect()).unwrap_or_default(),
            update: plugin.and_then(|p| p.update.clone()),
        }
    }

    fn scope_has(&self, app: &str) -> bool {
        self.scope.app_ids().iter().any(|a| a == app)
    }

    /// The rows of the Discover, Installed or Updates tab, filtered by search and sorted by name.
    pub fn rows(&self, tab: Tab) -> Vec<Row> {
        let mut rows: Vec<Row> = match tab {
            Tab::Discover => match &self.catalogue {
                CatalogueState::Ready(cards) => cards.iter().filter(|c| self.in_scope(c)).map(|c| self.row(c)).collect(),
                _ => Vec::new(),
            },
            Tab::Installed => self.installed.iter().map(|p| self.row(&p.card)).collect(),
            Tab::Updates => self.installed.iter().filter(|p| p.update.is_some() || p.card.held.is_some()).map(|p| self.row(&p.card)).collect(),
            Tab::Problems => Vec::new(),
        };
        match (&self.find, tab) {
            (Some(id), Tab::Discover) => rows.retain(|r| &r.card.id == id),
            _ => rows.retain(|r| self.matches(&r.card)),
        }
        rows.sort_by_key(|r| r.card.name.to_lowercase());
        rows
    }

    /// Everything wrong with an installed plugin: reported problems, revocations and consent a new version needs.
    pub fn problems(&self) -> Vec<Problem> {
        let mut out = Vec::new();
        for p in &self.installed {
            let mk =
                |app: Option<String>, message: String, fix: Fix| Problem { plugin: p.card.id.clone(), name: p.card.name.clone(), app, message, fix };
            if let Some(r) = &p.card.revocation {
                let fix = if p.update.is_some() { Fix::Update } else { Fix::Uninstall };
                out.push(mk(None, r.reason.clone(), fix));
            }
            for e in p.enabled.iter().filter(|e| self.scope_has(&e.app) && is_wider(p, e)) {
                out.push(mk(Some(e.app.clone()), crate::Word::NeedsConsent.english().to_string(), Fix::Review));
            }
            for q in p.problems.iter().filter(|q| q.app.as_deref().is_none_or(|a| self.scope_has(a))) {
                out.push(mk(q.app.clone(), q.message.clone(), q.fix));
            }
        }
        out
    }

    /// Number shown on a tab.
    pub fn count(&self, tab: Tab) -> usize {
        match tab {
            Tab::Problems => self.problems().len(),
            _ => self.rows(tab).len(),
        }
    }

    /// The selected plugin with its texts.
    pub fn detail(&self) -> Option<Detail> {
        let id = self.selected.as_ref()?;
        let installed = self.plugin(id).cloned();
        let card = match &installed {
            Some(p) => p.card.clone(),
            None => match &self.catalogue {
                CatalogueState::Ready(cards) => cards.iter().find(|c| &c.id == id)?.clone(),
                _ => return None,
            },
        };
        let text = |kind| self.texts.get(&(id.clone(), kind)).cloned().flatten();
        let toggles = installed.as_ref().map(|plugin| self.toggles(plugin)).unwrap_or_default();
        Some(Detail { card, installed, toggles, help: text(TextKind::Help), changes: text(TextKind::Changes) })
    }

    fn toggles(&self, plugin: &Plugin) -> Vec<Toggle> {
        let apps: Vec<(String, Option<String>)> = match &self.scope {
            Scope::App { id, .. } => vec![(id.clone(), None)],
            Scope::Suite { apps } => apps.iter().map(|app| (app.id.clone(), Some(app.name.clone()))).collect(),
        };
        apps.into_iter()
            .map(|(app, name)| {
                let on = plugin.enabled.iter().any(|e| e.app == app);
                let cannot_run = plugin.cannot_run.get(&app).filter(|_| !on).cloned();
                Toggle { app, name, on, cannot_run }
            })
            .collect()
    }

    fn work(&mut self, job: Job) -> Effect {
        self.busy += 1;
        Effect::Work(job)
    }

    fn sheet_needed(&self, plugin: &Plugin) -> bool {
        match &self.scope {
            Scope::App { .. } => true,
            Scope::Suite { .. } => !plugin.card.permissions.is_empty() || plugin.card.full_access,
        }
    }

    fn enable_job(plugin: &Plugin, app: &str) -> Job {
        Job::Enable {
            id: plugin.card.id.clone(),
            app: app.to_string(),
            grants: plugin.card.permissions.iter().map(|p| p.id.clone()).collect(),
            full_access: plugin.card.full_access,
            digest: plugin.digest.clone(),
            installation: plugin.installation.clone(),
        }
    }

    fn start_enable(&mut self, id: &str, app: Option<String>, update: bool) -> Vec<Effect> {
        let Some(app) = app.or_else(|| self.scope.single_app().map(str::to_string)) else {
            return vec![Effect::Notice("Choose an app".to_string())];
        };
        let Some(plugin) = self.plugin(id).cloned() else {
            return Vec::new();
        };
        if let Some(r) = plugin.card.revocation.as_ref().filter(|_| blocked(&plugin.card)) {
            self.notice = Some(r.reason.clone());
            return vec![Effect::Notice(r.reason.clone())];
        }
        if let Some(why) = plugin.cannot_run.get(&app) {
            self.notice = Some(why.clone());
            return vec![Effect::Notice(why.clone())];
        }
        if self.sheet_needed(&plugin) {
            self.consent = Some(Consent {
                plugin: plugin.card.id.clone(),
                name: plugin.card.name.clone(),
                app,
                permissions: plugin.card.permissions.clone(),
                full_access: plugin.card.full_access,
                update,
                digest: plugin.digest.clone(),
                installation: plugin.installation.clone(),
            });
            return Vec::new();
        }
        let job = Self::enable_job(&plugin, &app);
        vec![self.work(job)]
    }

    /// Applies one action and returns what the host must do.
    pub fn apply(&mut self, action: Action) -> Vec<Effect> {
        if !matches!(action, Action::Finished(_) | Action::SetQuery(_) | Action::Find(_) | Action::SetTab(_) | Action::Select(_)) {
            self.notice = None;
        }
        match action {
            Action::SetTab(tab) => {
                self.tab = tab;
                Vec::new()
            }
            Action::SetQuery(q) => {
                self.query = q;
                self.find = None;
                Vec::new()
            }
            Action::Find(id) => {
                self.tab = Tab::Discover;
                self.query.clear();
                self.find = Some(id);
                Vec::new()
            }
            Action::Select(id) => {
                self.selected = id.clone();
                let Some(id) = id.filter(|id| self.plugin(id).is_some()) else {
                    return Vec::new();
                };
                let mut effects = Vec::new();
                for kind in [TextKind::Help, TextKind::Changes] {
                    if !self.texts.contains_key(&(id.clone(), kind)) {
                        effects.push(self.work(Job::ReadText { id: id.clone(), kind }));
                    }
                }
                effects
            }
            Action::Refresh => {
                self.catalogue = CatalogueState::Loading;
                vec![self.work(Job::Load)]
            }
            Action::Install(id) => {
                let card = match &self.catalogue {
                    CatalogueState::Ready(cards) => cards.iter().find(|c| c.id == id),
                    _ => None,
                };
                let refused = card.and_then(|c| c.revocation.as_ref().filter(|_| blocked(c)).map(|r| r.reason.clone()).or(c.incompatible.clone()));
                if let Some(reason) = refused {
                    self.notice = Some(reason.clone());
                    return vec![Effect::Notice(reason)];
                }
                vec![self.work(Job::Install(Source::Catalogue(id)))]
            }
            Action::InstallFile(path) => vec![self.work(Job::Install(Source::File(path)))],
            Action::ChooseFile => vec![Effect::PickFile],
            Action::Uninstall(id) => vec![self.work(Job::Uninstall(id))],
            Action::Enable { plugin, app } => self.start_enable(&plugin, app, false),
            Action::Disable { plugin, app } => {
                let Some(app) = app.or_else(|| self.scope.single_app().map(str::to_string)) else {
                    return vec![Effect::Notice("Choose an app".to_string())];
                };
                vec![self.work(Job::Disable { id: plugin, app })]
            }
            Action::Allow => {
                let Some(c) = self.consent.take() else {
                    return Vec::new();
                };
                let grants = c.permissions.iter().map(|p| p.id.clone()).collect();
                let job =
                    Job::Enable { id: c.plugin, app: c.app, grants, full_access: c.full_access, digest: c.digest, installation: c.installation };
                vec![self.work(job)]
            }
            Action::Cancel => {
                self.consent = None;
                Vec::new()
            }
            Action::Update(id) => vec![self.work(Job::Update(id))],
            Action::UpdateAll => {
                let ids: Vec<String> = self.installed.iter().filter(|p| p.update.is_some()).map(|p| p.card.id.clone()).collect();
                ids.into_iter().map(|id| self.work(Job::Update(id))).collect()
            }
            Action::Rollback(id) => vec![self.work(Job::Rollback(id))],
            Action::OpenSettings(id) => match self.plugin(&id).and_then(|p| p.settings_panel.clone()) {
                Some(panel) => vec![Effect::OpenSettings { plugin: id, panel }],
                None => Vec::new(),
            },
            Action::Fix { plugin, app, fix } => match fix {
                Fix::Update => vec![self.work(Job::Update(plugin))],
                Fix::Reinstall => vec![self.work(Job::Install(Source::Catalogue(plugin)))],
                Fix::Review => self.start_enable(&plugin, app, true),
                Fix::Disable => match app {
                    Some(app) => vec![self.work(Job::Disable { id: plugin, app })],
                    None => {
                        let apps: Vec<String> = self.plugin(&plugin).map(|p| p.enabled.iter().map(|e| e.app.clone()).collect()).unwrap_or_default();
                        apps.into_iter().map(|app| self.work(Job::Disable { id: plugin.clone(), app })).collect()
                    }
                },
                Fix::Uninstall => vec![self.work(Job::Uninstall(plugin))],
                Fix::Restart => vec![Effect::RestartPlugin(plugin)],
            },
            Action::Finished(outcome) => self.finished(outcome),
        }
    }

    fn finished(&mut self, outcome: Outcome) -> Vec<Effect> {
        self.busy = self.busy.saturating_sub(1);
        match (outcome.job, outcome.result) {
            (_, JobResult::Loaded { installed, catalogue }) => {
                match installed {
                    Ok(installed) => self.installed = installed,
                    Err(why) => self.notice = Some(why),
                }
                self.saved_age = catalogue.as_ref().ok().and_then(|listing| listing.saved_age);
                self.catalogue = match catalogue {
                    Ok(listing) => CatalogueState::Ready(listing.cards),
                    Err(CatalogueError::Offline) => CatalogueState::Offline,
                    Err(CatalogueError::Failed(m)) => CatalogueState::Failed(m),
                };
                let mut effects = Vec::new();
                for id in std::mem::take(&mut self.check_wider) {
                    let Some(plugin) = self.plugin(&id).cloned() else { continue };
                    let wider = plugin.enabled.iter().find(|e| self.scope_has(&e.app) && is_wider(&plugin, e));
                    if let Some(app) = wider.map(|e| e.app.clone())
                        && self.consent.is_none()
                    {
                        effects.extend(self.start_enable(&id, Some(app), true));
                    }
                }
                effects
            }
            (Job::ReadText { id, kind }, JobResult::Text(text)) => {
                self.texts.insert((id, kind), text);
                Vec::new()
            }
            (job, JobResult::Done(Ok(id))) => {
                if let Job::Update(id) = &job {
                    self.check_wider.push(id.clone());
                }
                if let (Job::Install(_), Some(id)) = (&job, id) {
                    self.selected = Some(id);
                }
                if matches!(job, Job::Update(_) | Job::Rollback(_)) {
                    self.texts.clear();
                }
                vec![self.work(Job::Load)]
            }
            (_, JobResult::Done(Err(message))) => {
                self.notice = Some(message.clone());
                vec![Effect::Notice(message)]
            }
            _ => Vec::new(),
        }
    }

    /// Applies an action and runs every `Work` effect on `backend` right away, returning the host-side effects.
    /// Hosts without a worker thread use this; it blocks for as long as the backend calls take.
    pub fn apply_sync(&mut self, backend: &mut dyn Backend, action: Action) -> Vec<Effect> {
        let mut pending = self.apply(action);
        let mut out = Vec::new();
        while !pending.is_empty() {
            let mut next = Vec::new();
            for effect in pending {
                match effect {
                    Effect::Work(job) => next.extend(self.apply(Action::Finished(job.execute(backend)))),
                    other => out.push(other),
                }
            }
            pending = next;
        }
        out
    }
}
