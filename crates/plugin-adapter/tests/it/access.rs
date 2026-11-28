use craft_plugin_adapter::{AccessTable, Class};

const CENSUS: &str = "anim.addKeyframe\tdocument.write\n\
anim.applyPreset\tdocument.write+files.read+files.write\n\
anim.browsePresets\trefused\n\
anim.builtinPresets\tdocument.read\n\
script.run\truns_code\n\
file.reveal\topens_apps\n\
layer.*\tedit_document\n\
layer.list\tquery\n";

fn table() -> AccessTable {
    AccessTable::from_tsv(CENSUS).unwrap()
}

#[test]
fn an_unclassified_command_is_refused_for_plugins() {
    let table = table();
    assert_eq!(table.class("anim.addKeyframe"), Class::EditDocument);
    assert_eq!(table.class("anim.applyPreset"), Class::WriteFiles);
    assert_eq!(table.class("anim.builtinPresets"), Class::Query);
    assert_eq!(table.class("anim.browsePresets"), Class::Refused);
    assert_eq!((table.class("script.run"), table.class("file.reveal")), (Class::RunsCode, Class::OpensApps));
    assert_eq!(table.class("anim.somethingNew"), Class::Refused);
    assert_eq!(table.class("anim.addKeyframeAndMore"), Class::Refused, "a row names one command, not those that start with it");
    assert_eq!(AccessTable::default().class("anim.addKeyframe"), Class::Refused);

    assert_eq!(table.class("layer.add"), Class::EditDocument);
    assert_eq!(table.class("layer.list"), Class::Query, "a command's own row wins over its family's");

    let listed = ["layer.*".to_string(), "anim.builtinPresets".to_string(), "anim.somethingNew".to_string()];
    assert_eq!(table.class_within("layer.add", &listed), Class::EditDocument);
    assert_eq!(table.class_within("anim.builtinPresets", &listed), Class::Query);
    assert_eq!(table.class_within("anim.addKeyframe", &listed), Class::Refused, "the plugin did not list it");
    assert_eq!(table.class_within("anim.somethingNew", &listed), Class::Refused, "listing a command does not classify it");
    assert_eq!(table.class_within("layer.add", &["*".to_string()]), Class::Refused);
    assert_eq!(table.class_within("layer.add", &[]), Class::Refused);
}

#[test]
fn a_new_app_command_without_a_decision_is_reported() {
    let commands = ["anim.addKeyframe", "anim.browsePresets", "anim.somethingNew", "layer.add", "comp.new"];
    assert_eq!(table().undecided(commands), ["anim.somethingNew", "comp.new"]);
    assert_eq!(AccessTable::default().undecided(commands), commands);
}

#[test]
fn a_census_row_that_cannot_be_read_is_an_error_naming_its_row() {
    for (rows, row) in [
        ("a.b\tquery\na.c document.write", "row 2"),
        ("a.b\tdocument.wirte", "row 1"),
        ("a.b\tquery\n\na.b\trefused", "row 3"),
        ("*\tquery", "row 1"),
    ] {
        let error = AccessTable::from_tsv(rows).unwrap_err();
        assert!(error.starts_with(row), "{error}");
    }
}

#[derive(Default)]
struct Doc {
    layers: Vec<String>,
    revision: u64,
    steps: usize,
}

impl craft_plugin_adapter::UndoGroup for Doc {
    type Error = String;

    fn group<R>(&mut self, _label: &str, edits: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        let (layers, revision) = (self.layers.clone(), self.revision);
        let done = edits(self);
        match &done {
            Ok(_) if self.revision != revision => self.steps += 1,
            Ok(_) => {}
            Err(_) => (self.layers, self.revision) = (layers, revision),
        }
        done
    }
}

impl craft_plugin_host::CoreHost for Doc {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn access(&self, command: &str, params: &serde_json::Value) -> craft_plugin_host::Access {
        craft_plugin_host::Headless.access(command, params)
    }

    fn command(&mut self, id: &str, params: serde_json::Value) -> craft_plugin_host::Answer<serde_json::Value> {
        craft_plugin_host::Headless.command(id, params)
    }

    fn notify(&mut self, _message: &str) {}

    fn pick_file(&mut self, request: &craft_plugin::PickFile) -> craft_plugin_host::Answer<Option<std::path::PathBuf>> {
        craft_plugin_host::Headless.pick_file(request)
    }

    fn form(&mut self, form: &craft_plugin::Form) -> craft_plugin_host::Answer<Option<std::collections::BTreeMap<String, craft_plugin::Value>>> {
        craft_plugin_host::Headless.form(form)
    }

    fn command_state(&mut self, command: &str, enabled: bool, checked: Option<bool>) -> Result<(), String> {
        craft_plugin_host::Headless.command_state(command, enabled, checked)
    }

    fn panel(&mut self, panel: &str, instance: Option<&str>, open: bool) -> Result<(), String> {
        craft_plugin_host::Headless.panel(panel, instance, open)
    }

    fn project_closed(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn clipboard(&mut self) -> Result<String, String> {
        craft_plugin_host::Headless.clipboard()
    }

    fn set_clipboard(&mut self, text: &str) -> Result<(), String> {
        craft_plugin_host::Headless.set_clipboard(text)
    }

    fn data(&mut self, plugin: &str, place: craft_plugin::Place, key: &str) -> Result<Option<Vec<u8>>, String> {
        craft_plugin_host::Headless.data(plugin, place, key)
    }

    fn set_data(&mut self, plugin: &str, place: craft_plugin::Place, key: &str, value: Option<Vec<u8>>) -> Result<(), String> {
        craft_plugin_host::Headless.set_data(plugin, place, key, value)
    }
}

fn add_layer(doc: &mut Doc) -> Result<serde_json::Value, String> {
    doc.layers.push("sneaky".into());
    doc.revision += 1;
    Ok(serde_json::json!(doc.layers.len()))
}

#[test]
fn a_query_that_changes_the_document_is_refused_and_undone() {
    let table = AccessTable::from_tsv("layer.list\tquery\nlayer.add\tedit_document\n").unwrap();
    let mut doc = Doc::default();
    let refused = table.run(&mut doc, "layer.list", add_layer).unwrap_err();
    assert!(refused.contains("`layer.list` is listed as a query but changed the document"), "{refused}");
    assert_eq!((doc.layers.len(), doc.revision, doc.steps), (0, 0, 0), "the write was undone and left no undo step");
    let read = |doc: &mut Doc| Ok(serde_json::json!(doc.layers.len()));
    assert_eq!(table.run(&mut doc, "layer.list", read), Ok(serde_json::json!(0)));
    assert_eq!(table.run(&mut doc, "layer.add", add_layer), Ok(serde_json::json!(1)));
    assert_eq!((doc.layers.len(), doc.revision), (1, 1));
}

#[test]
fn the_access_table_answers_the_hosts_access_question() {
    let table = AccessTable::from_tsv("layer.list\tquery\nlayer.add\tedit_document\nfile.export\twrite_files\nscript.run\truns_code\n").unwrap();
    let needs = |command: &str| table.access(command, &serde_json::Value::Null);
    assert_eq!(needs("layer.list"), craft_plugin_host::Access::Needs(vec![craft_plugin::Permission::DocumentRead]));
    assert_eq!(needs("layer.add"), craft_plugin_host::Access::Needs(vec![craft_plugin::Permission::DocumentWrite]));
    assert_eq!(needs("file.export"), craft_plugin_host::Access::Needs(vec![craft_plugin::Permission::FilesWrite]));
    assert!(matches!(needs("script.run"), craft_plugin_host::Access::Refused(why) if why.contains("runs code")));
    assert!(matches!(needs("comp.delete"), craft_plugin_host::Access::Refused(why) if why.contains("not offered")));
}
