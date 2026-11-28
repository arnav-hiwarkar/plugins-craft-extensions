use craft_plugin::DocHostCall;
use craft_plugin::doc::{DocEdit, DocInfo, DocMade, DocOp, DocRead};
use craft_plugin::{HostCall, Permission};

use crate::host::{Access, CoreHost, DocHost, Origin};

pub(super) fn access(call: &HostCall, host: &dyn CoreHost, origin: Origin) -> Access {
    if origin == Origin::Render {
        return Access::Refused("an effect cannot read or edit the document while it renders; do it from a command, panel or task".into());
    }
    let HostCall::Doc(DocHostCall::Edit { edit }) = call else { return Access::Needs(vec![Permission::DocumentRead]) };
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

pub(super) fn read(host: &mut dyn DocHost, reads: &[DocRead]) -> Result<Vec<DocInfo>, String> {
    let answers = host.read(reads)?;
    let fits = answers.len() == reads.len() && reads.iter().zip(&answers).all(|(read, answer)| read.answered_by(answer));
    fits.then_some(answers).ok_or_else(|| "the app answered the document reads out of order".into())
}

pub(super) fn edit(host: &mut dyn DocHost, edit: &DocEdit) -> Result<Vec<DocMade>, String> {
    edit.check()?;
    let made = host.edit(edit)?;
    let fits = made.len() == edit.ops.len() && edit.ops.iter().zip(&made).all(|(op, made)| op.made_by(made));
    fits.then_some(made).ok_or_else(|| "the app reported results that do not match the edit's steps".into())
}
