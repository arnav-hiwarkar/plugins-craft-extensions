use craft_plugin::DocHostCall;
use craft_plugin::doc_core::{DocEdit, DocInfo, DocMade, DocOp, DocRead};
use craft_plugin::{HostCall, Permission};

use crate::host::{Access, CoreHost, DocHost, Origin};

pub(super) fn access(call: &HostCall, host: &dyn CoreHost, origin: Origin) -> Access {
    if origin == Origin::Render {
        return Access::Refused("an effect cannot read or edit the document while it renders; do it from a command, panel or task".into());
    }
    let edit = match call {
        HostCall::Doc(DocHostCall::Read { reads }) if reads.iter().all(|read| matches!(read, DocRead::Catalogue { .. })) => return Access::Free,
        HostCall::Doc(DocHostCall::Edit { edit }) => edit,
        _ => return Access::Needs(vec![Permission::DocumentRead]),
    };
    let mut needed = vec![Permission::DocumentWrite];
    for (at, op) in edit.ops.iter().enumerate() {
        let DocOp::Command { id, params } = op else { continue };
        match host.access(id, params) {
            Access::Free => {}
            Access::Needs(more) => needed.extend(more),
            Access::Refused(why) => return Access::Refused(format!("step {at} runs `{id}`: {why}")),
        }
    }
    needed.sort();
    needed.dedup();
    Access::Needs(needed)
}

/// Checks every read against the app's schema first, then asks the app; the app never sees a read the check refuses.
pub(super) fn read(host: &mut dyn DocHost, plugin: &str, reads: &[DocRead]) -> Result<Vec<DocInfo>, String> {
    let checked = reads
        .iter()
        .map(|read| crate::doc_check::check_read(host.schema(), plugin, read, |node| host.kind_of(node)))
        .collect::<Result<Vec<DocRead>, String>>()?;
    let mut answers = host.read(&checked)?;
    for answer in &mut answers {
        if let DocInfo::Catalogue(items) = answer {
            let mut seen = std::collections::BTreeSet::new();
            items.retain(|item| seen.insert((item.kind, item.id.clone())));
        }
    }
    let fits = answers.len() == checked.len() && checked.iter().zip(&answers).all(|(read, answer)| read.answered_by(answer));
    fits.then_some(answers).ok_or_else(|| "the app answered the document reads out of order".into())
}

fn made_by(op: &DocOp, made: &DocMade) -> bool {
    matches!(
        (op, made),
        (DocOp::Create { .. } | DocOp::Duplicate { .. }, DocMade::Node(_))
            | (DocOp::Command { .. }, DocMade::Command(_))
            | (
                DocOp::Delete { .. }
                    | DocOp::Move { .. }
                    | DocOp::Set { .. }
                    | DocOp::SetKeys { .. }
                    | DocOp::RemoveKeys { .. }
                    | DocOp::Select { .. }
                    | DocOp::SetData { .. },
                DocMade::Nothing
            )
    )
}

/// Checks the edit against the app's schema first, then has the app apply it; the app never sees an edit the check refuses.
pub(super) fn edit(host: &mut dyn DocHost, plugin: &str, edit: &DocEdit) -> Result<Vec<DocMade>, String> {
    let checked = crate::doc_check::check_edit(host.schema(), plugin, edit, |node| host.kind_of(node))?;
    let made = host.edit(&checked)?;
    let fits = made.len() == checked.ops.len() && checked.ops.iter().zip(&made).all(|(op, made)| made_by(op, made));
    fits.then_some(made).ok_or_else(|| "the app reported results that do not match the edit's steps".into())
}
