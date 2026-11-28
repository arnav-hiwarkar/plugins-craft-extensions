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
