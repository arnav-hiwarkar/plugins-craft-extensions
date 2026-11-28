use std::cell::RefCell;

use craft_plugin::{HookKind, HookReply};
use craft_plugin_adapter::{Guarded, WriteError};

#[derive(Debug, PartialEq)]
enum Seen {
    Asked(HookKind, String),
    Wrote(String, Vec<u8>),
}

fn ask(seen: &RefCell<Vec<Seen>>, kind: HookKind, path: &str) -> HookReply {
    seen.borrow_mut().push(Seen::Asked(kind, path.into()));
    if path.contains("draft") { HookReply::Veto { reason: "drafts stay here".into() } } else { HookReply::Continue }
}

fn write(seen: &RefCell<Vec<Seen>>, path: &str, bytes: &[u8]) -> Result<(), String> {
    if path.starts_with("/readonly/") {
        return Err(format!("cannot write {path}"));
    }
    seen.borrow_mut().push(Seen::Wrote(path.into(), bytes.into()));
    Ok(())
}

#[test]
fn a_vetoed_write_writes_nothing() {
    let seen = RefCell::new(Vec::new());
    let mut files = Guarded::new(|kind, path: &str| ask(&seen, kind, path), |path: &str, bytes: &[u8]| write(&seen, path, bytes));

    assert_eq!(files.export("/out/draft.png", b"pixels"), Err(WriteError::Vetoed("drafts stay here".into())));
    assert_eq!(*seen.borrow(), [Seen::Asked(HookKind::BeforeExport, "/out/draft.png".into())]);

    seen.borrow_mut().clear();
    assert_eq!(files.export("/out/final.png", b"pixels"), Ok(()));
    assert_eq!(
        *seen.borrow(),
        [Seen::Asked(HookKind::BeforeExport, "/out/final.png".into()), Seen::Wrote("/out/final.png".into(), b"pixels".into())]
    );

    seen.borrow_mut().clear();
    assert_eq!(files.export("/readonly/final.png", b"pixels"), Err(WriteError::Failed("cannot write /readonly/final.png".into())));
    assert_eq!(seen.borrow().len(), 1, "asked, and nothing written");
}

#[test]
fn a_save_a_plugin_objects_to_is_written_and_returns_the_reason() {
    let seen = RefCell::new(Vec::new());
    let mut files = Guarded::new(|kind, path: &str| ask(&seen, kind, path), |path: &str, bytes: &[u8]| write(&seen, path, bytes));

    assert_eq!(files.save("/work/draft.proj", b"doc"), Ok(Some("drafts stay here".into())));
    assert_eq!(files.save("/work/final.proj", b"doc"), Ok(None));
    let seen = seen.borrow();
    assert_eq!(seen[0], Seen::Asked(HookKind::BeforeSave, "/work/draft.proj".into()));
    assert_eq!(seen[1], Seen::Wrote("/work/draft.proj".into(), b"doc".into()));
    assert_eq!(seen.len(), 4);
}
