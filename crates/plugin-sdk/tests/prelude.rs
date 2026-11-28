use craft_plugin::prelude::*;

#[test]
fn the_prelude_alone_marks_a_string_for_translation() {
    assert_eq!(tr("greeting", &[]), "@greeting");
    assert_eq!(tr("layers", &[&2]), format!("@layers{}2", craft_plugin::ARG));
}
