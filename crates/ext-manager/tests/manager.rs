use craft_ext_manager::fake::FakeBackend;
use craft_ext_manager::*;

fn perm(id: &str, reason: &str) -> Permission {
    Permission { id: id.to_string(), reason: reason.to_string() }
}

fn app_model() -> Model {
    Model::new(Scope::App { id: "effectcraft".to_string(), version: "1.0.0".to_string() })
}

fn suite_model() -> Model {
    let app = |id: &str, name: &str| AppInfo { id: id.to_string(), name: name.to_string(), version: "1.0.0".to_string() };
    Model::new(Scope::Suite { apps: vec![app("effectcraft", "EffectCraft"), app("photocraft", "PhotoCraft")] })
}

fn grain() -> Card {
    Card { permissions: vec![perm("file.read", "Reads the image you apply it to")], ..FakeBackend::card("acme.grain", "Grain", "1.0.0") }
}

fn store_with_grain() -> FakeBackend {
    FakeBackend { catalogue: Some(vec![grain()]), ..FakeBackend::default() }
}

fn names(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|r| r.card.name.clone()).collect()
}

fn enabled_apps(store: &FakeBackend, id: &str) -> Vec<String> {
    let p = store.plugins.iter().find(|p| p.card.id == id).unwrap();
    p.enabled.iter().map(|e| e.app.clone()).collect()
}

#[test]
fn install_from_catalogue_enables_nothing() {
    let mut store = store_with_grain();
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    assert_eq!(names(&model.rows(Tab::Discover)), vec!["Grain"]);
    assert_eq!(model.rows(Tab::Installed), vec![]);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    assert_eq!(names(&model.rows(Tab::Installed)), vec!["Grain"]);
    assert_eq!(model.rows(Tab::Installed)[0].enabled_in, Vec::<String>::new());
    assert_eq!(enabled_apps(&store, "acme.grain"), Vec::<String>::new());
    assert_eq!(model.consent(), None);
}

#[test]
fn enable_in_app_scope_shows_consent_then_enables_that_app_only() {
    let mut store = store_with_grain();
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    let effects = model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: None });
    assert_eq!(effects, vec![]);
    let sheet = model.consent().unwrap().clone();
    assert_eq!(sheet.app, "effectcraft");
    assert_eq!(sheet.permissions, vec![perm("file.read", "Reads the image you apply it to")]);
    assert!(!sheet.full_access);
    assert_eq!(enabled_apps(&store, "acme.grain"), Vec::<String>::new());
    model.apply_sync(&mut store, Action::Allow);
    assert_eq!(model.consent(), None);
    assert_eq!(enabled_apps(&store, "acme.grain"), vec!["effectcraft"]);
    assert_eq!(store.plugins[0].enabled[0].granted, vec!["file.read"]);
}

#[test]
fn cancel_on_the_consent_sheet_enables_nothing() {
    let mut store = store_with_grain();
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: None });
    model.apply_sync(&mut store, Action::Cancel);
    assert_eq!(model.consent(), None);
    assert_eq!(enabled_apps(&store, "acme.grain"), Vec::<String>::new());
}

#[test]
fn suite_scope_enables_for_the_chosen_app() {
    let mut store = store_with_grain();
    let mut model = suite_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: Some("photocraft".to_string()) });
    assert_eq!(model.consent().unwrap().app, "photocraft");
    assert_eq!(enabled_apps(&store, "acme.grain"), Vec::<String>::new());
    model.apply_sync(&mut store, Action::Allow);
    assert_eq!(model.consent(), None);
    assert_eq!(enabled_apps(&store, "acme.grain"), vec!["photocraft"]);
    assert_eq!(model.rows(Tab::Installed)[0].enabled_in, vec!["photocraft"]);
}

#[test]
fn suite_scope_enables_without_a_sheet_when_nothing_is_asked() {
    let card = FakeBackend::card("acme.plain", "Plain", "1.0.0");
    let mut store = FakeBackend { catalogue: Some(vec![card]), ..FakeBackend::default() };
    let mut model = suite_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.plain".to_string()));
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.plain".to_string(), app: Some("photocraft".to_string()) });
    assert_eq!(model.consent(), None);
    assert_eq!(enabled_apps(&store, "acme.plain"), vec!["photocraft"]);
}

#[test]
fn suite_scope_still_asks_for_full_access() {
    let card = Card { full_access: true, ..FakeBackend::card("acme.native", "Native", "1.0.0") };
    let mut store = FakeBackend { catalogue: Some(vec![card]), ..FakeBackend::default() };
    let mut model = suite_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.native".to_string()));
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.native".to_string(), app: Some("photocraft".to_string()) });
    assert!(model.consent().unwrap().full_access);
    assert_eq!(enabled_apps(&store, "acme.native"), Vec::<String>::new());
}

fn store_with_wider_update() -> (FakeBackend, Model) {
    let wider = Card {
        permissions: vec![perm("file.read", "Reads the image"), perm("file.write", "Saves a cache next to it")],
        ..FakeBackend::card("acme.grain", "Grain", "2.0.0")
    };
    let mut store = store_with_grain();
    store.releases.insert("acme.grain".to_string(), wider);
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: None });
    model.apply_sync(&mut store, Action::Allow);
    (store, model)
}

#[test]
fn wider_update_waits_for_consent() {
    let (mut store, mut model) = store_with_wider_update();
    assert_eq!(names(&model.rows(Tab::Updates)), vec!["Grain"]);
    model.apply_sync(&mut store, Action::Update("acme.grain".to_string()));
    let sheet = model.consent().unwrap().clone();
    assert!(sheet.update);
    assert_eq!(sheet.permissions.len(), 2);
    assert_eq!(store.plugins[0].enabled[0].version, "1.0.0");
    assert_eq!(store.plugins[0].enabled[0].granted, vec!["file.read"]);
    assert_eq!(model.problems().len(), 1);
    model.apply_sync(&mut store, Action::Allow);
    assert_eq!(store.plugins[0].enabled[0].version, "2.0.0");
    assert_eq!(store.plugins[0].enabled[0].granted, vec!["file.read", "file.write"]);
    assert_eq!(model.problems(), vec![]);
}

#[test]
fn cancelled_wider_update_is_listed_in_problems_and_can_be_reviewed() {
    let (mut store, mut model) = store_with_wider_update();
    model.apply_sync(&mut store, Action::Update("acme.grain".to_string()));
    model.apply_sync(&mut store, Action::Cancel);
    let problems = model.problems();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].fix, Fix::Review);
    assert_eq!(problems[0].app, Some("effectcraft".to_string()));
    model.apply_sync(&mut store, Action::Fix { plugin: "acme.grain".to_string(), app: problems[0].app.clone(), fix: Fix::Review });
    assert!(model.consent().is_some());
}

#[test]
fn rollback_returns_to_the_previous_version() {
    let (mut store, mut model) = store_with_wider_update();
    model.apply_sync(&mut store, Action::Update("acme.grain".to_string()));
    model.apply_sync(&mut store, Action::Allow);
    assert_eq!(model.installed()[0].card.version, "2.0.0");
    assert_eq!(model.installed()[0].previous_version, Some("1.0.0".to_string()));
    model.apply_sync(&mut store, Action::Rollback("acme.grain".to_string()));
    assert_eq!(model.installed()[0].card.version, "1.0.0");
    assert_eq!(model.installed()[0].previous_version, None);
    assert_eq!(store.plugins[0].enabled[0].version, "1.0.0");
}

#[test]
fn revoked_disable_plugin_is_a_problem_and_cannot_be_enabled() {
    let revoked = Card {
        revocation: Some(Revocation { kind: RevocationKind::Disable, reason: "Steals files".to_string() }),
        ..FakeBackend::card("acme.bad", "Bad", "1.0.0")
    };
    let mut store = FakeBackend { plugins: vec![FakeBackend::plugin(revoked)], ..FakeBackend::default() };
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    let problems = model.problems();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].message, "Steals files");
    assert_eq!(problems[0].fix, Fix::Uninstall);
    assert_eq!(model.count(Tab::Problems), 1);
    let effects = model.apply_sync(&mut store, Action::Enable { plugin: "acme.bad".to_string(), app: None });
    assert_eq!(effects, vec![Effect::Notice("Steals files".to_string())]);
    assert_eq!(model.consent(), None);
    assert_eq!(enabled_apps(&store, "acme.bad"), Vec::<String>::new());
    model.apply_sync(&mut store, Action::Fix { plugin: "acme.bad".to_string(), app: None, fix: Fix::Uninstall });
    assert_eq!(model.installed(), &[]);
}

#[test]
fn offline_catalogue_shows_offline_while_installed_still_lists() {
    let mut store = FakeBackend {
        plugins: vec![FakeBackend::plugin(FakeBackend::card("acme.grain", "Grain", "1.0.0"))],
        catalogue: None,
        ..FakeBackend::default()
    };
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    assert_eq!(model.catalogue(), &CatalogueState::Offline);
    assert_eq!(model.rows(Tab::Discover), vec![]);
    assert_eq!(names(&model.rows(Tab::Installed)), vec!["Grain"]);
}

#[test]
fn search_filters_and_select_reads_help_and_changes() {
    let mut store = FakeBackend {
        plugins: vec![
            FakeBackend::plugin(FakeBackend::card("acme.grain", "Grain", "1.0.0")),
            FakeBackend::plugin(FakeBackend::card("acme.blur", "Blur", "1.0.0")),
        ],
        ..FakeBackend::default()
    };
    store.texts.insert(("acme.grain".to_string(), TextKind::Help), "Use the slider.".to_string());
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    assert_eq!(names(&model.rows(Tab::Installed)), vec!["Blur", "Grain"]);
    model.apply_sync(&mut store, Action::SetQuery("gra".to_string()));
    assert_eq!(names(&model.rows(Tab::Installed)), vec!["Grain"]);
    model.apply_sync(&mut store, Action::Select(Some("acme.grain".to_string())));
    let detail = model.detail().unwrap();
    assert_eq!(detail.help, Some("Use the slider.".to_string()));
    assert_eq!(detail.changes, None);
}

#[test]
fn settings_and_restart_are_effects_for_the_host() {
    let mut plugin = FakeBackend::plugin(FakeBackend::card("acme.grain", "Grain", "1.0.0"));
    plugin.settings_panel = Some("prefs".to_string());
    let mut store = FakeBackend { plugins: vec![plugin], ..FakeBackend::default() };
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    assert_eq!(
        model.apply_sync(&mut store, Action::OpenSettings("acme.grain".to_string())),
        vec![Effect::OpenSettings { plugin: "acme.grain".to_string(), panel: "prefs".to_string() }]
    );
    assert_eq!(
        model.apply_sync(&mut store, Action::Fix { plugin: "acme.grain".to_string(), app: None, fix: Fix::Restart }),
        vec![Effect::RestartPlugin("acme.grain".to_string())]
    );
    assert_eq!(model.apply_sync(&mut store, Action::ChooseFile), vec![Effect::PickFile]);
}

#[test]
fn allow_enables_what_the_sheet_showed_even_after_the_plugin_changed() {
    let mut store = store_with_grain();
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    store.plugins[0].digest = Some("shown".to_string());
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: None });
    let sheet = model.consent().unwrap().clone();
    store.plugins[0].card.permissions.push(perm("clipboard", "Copies"));
    store.plugins[0].digest = Some("changed".to_string());
    model.apply_sync(&mut store, Action::Refresh);
    let effects = model.apply(Action::Allow);
    let [Effect::Work(Job::Enable { grants, full_access, digest, .. })] = effects.as_slice() else { panic!("{effects:?}") };
    assert_eq!(grants, &sheet.permissions.iter().map(|p| p.id.clone()).collect::<Vec<_>>());
    assert_eq!(*full_access, sheet.full_access);
    assert_eq!(digest.as_deref(), Some("shown"));
}

#[test]
fn find_narrows_discover_to_one_id_and_says_when_it_is_missing() {
    let mut store = FakeBackend { catalogue: Some(vec![grain(), FakeBackend::card("acme.blur", "Blur", "1.0.0")]), ..FakeBackend::default() };
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Find("acme.grain".to_string()));
    assert_eq!(model.tab(), Tab::Discover);
    assert_eq!(names(&model.rows(Tab::Discover)), vec!["Grain"]);
    assert!(!model.find_missing());
    model.apply_sync(&mut store, Action::Find("acme.none".to_string()));
    assert!(model.rows(Tab::Discover).is_empty());
    assert!(model.find_missing());
    model.apply_sync(&mut store, Action::SetQuery(String::new()));
    assert_eq!(names(&model.rows(Tab::Discover)), vec!["Blur", "Grain"]);
    assert_eq!(model.find(), None);
}

#[test]
fn an_apps_own_manager_offers_turn_on_and_off_in_the_installed_details() {
    let mut store = store_with_grain();
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    model.apply_sync(&mut store, Action::Install("acme.grain".to_string()));
    model.apply_sync(&mut store, Action::Select(Some("acme.grain".to_string())));
    let toggles = model.detail().unwrap().toggles;
    assert_eq!(toggles, vec![Toggle { app: "effectcraft".to_string(), name: None, on: false, cannot_run: None }]);
    model.apply_sync(&mut store, Action::Enable { plugin: "acme.grain".to_string(), app: Some(toggles[0].app.clone()) });
    model.apply_sync(&mut store, Action::Allow);
    assert_eq!(enabled_apps(&store, "acme.grain"), vec!["effectcraft"]);
    assert!(model.detail().unwrap().toggles[0].on, "the control now turns it off");
    model.apply_sync(&mut store, Action::Disable { plugin: "acme.grain".to_string(), app: Some("effectcraft".to_string()) });
    assert_eq!(enabled_apps(&store, "acme.grain"), Vec::<String>::new());
}

#[test]
fn a_permission_without_a_reason_shows_its_built_in_summary() {
    assert_eq!(perm("clipboard", "Copies the colour").text(), "clipboard: Copies the colour");
    assert_eq!(perm("clipboard", "  ").text(), "clipboard: Read and replace the text on the system clipboard");
    assert_eq!(perm("document.read", "").text(), "document.read: Read the open project: compositions, layers, properties and selection");
    assert_eq!(perm("someday.new", "").text(), "someday.new");
}

#[test]
fn a_saved_catalogue_reports_its_age_and_a_fresh_one_none() {
    let mut store = FakeBackend { saved_age: Some(7_200), ..store_with_grain() };
    let mut model = app_model();
    model.apply_sync(&mut store, Action::Refresh);
    assert_eq!(model.catalogue_age(), Some(7_200));
    store.saved_age = None;
    model.apply_sync(&mut store, Action::Refresh);
    assert_eq!(model.catalogue_age(), None);
}
