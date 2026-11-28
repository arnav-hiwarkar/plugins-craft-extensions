use craft_plugin_adapter::UndoGroup;

#[derive(Clone, Debug, Default, PartialEq)]
struct Document {
    layers: Vec<String>,
    steps: Vec<(String, Vec<String>)>,
}

impl UndoGroup for Document {
    type Error = String;

    fn group<R>(&mut self, label: &str, edits: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        let before = self.layers.clone();
        match edits(self) {
            Ok(done) => {
                self.steps.push((label.into(), before));
                Ok(done)
            }
            Err(error) => {
                self.layers = before;
                Err(error)
            }
        }
    }
}

fn add_two<D: UndoGroup<Error = String>>(document: &mut D, add: impl Fn(&mut D, &str), fail: bool) -> Result<usize, String> {
    document.group("Add Two Layers", |document| {
        add(document, "one");
        add(document, "two");
        if fail { Err("the second layer has no source".into()) } else { Ok(2) }
    })
}

#[test]
fn a_group_of_edits_is_one_undo_step_and_a_failed_group_leaves_the_document_as_it_was() {
    let add = |document: &mut Document, name: &str| document.layers.push(name.into());
    let mut document = Document::default();
    assert_eq!(add_two(&mut document, add, false), Ok(2));
    assert_eq!((document.layers.len(), document.steps.len()), (2, 1));

    let before = document.clone();
    assert_eq!(add_two(&mut document, add, true), Err("the second layer has no source".into()));
    assert_eq!(document, before);
}
