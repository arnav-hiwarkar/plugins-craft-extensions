use std::collections::BTreeMap;

use craft_plugin::Permission;
use craft_plugin_host::{Access, CoreHost};
use serde_json::Value;

use crate::UndoGroup;

/// What running an app command does, as far as a plugin's permissions care.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    Query,
    EditDocument,
    WriteFiles,
    RunsCode,
    OpensApps,
    Refused,
}

impl Class {
    fn parse(decision: &str) -> Result<Class, String> {
        match decision {
            "query" => return Ok(Class::Query),
            "edit_document" => return Ok(Class::EditDocument),
            "write_files" => return Ok(Class::WriteFiles),
            "runs_code" => return Ok(Class::RunsCode),
            "opens_apps" => return Ok(Class::OpensApps),
            "refused" => return Ok(Class::Refused),
            _ => {}
        }
        let mut class = Class::Query;
        for permission in decision.split('+') {
            class = class.max(match permission {
                "document.read" => Class::Query,
                "document.write" => Class::EditDocument,
                "files.read" | "files.write" => Class::WriteFiles,
                other => return Err(format!("`{other}` is not an access class or a permission")),
            });
        }
        Ok(class)
    }
}

/// The decision an app records for each of its commands a plugin may ask for. A command with no row is refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessTable {
    exact: BTreeMap<String, Class>,
    prefixes: BTreeMap<String, Class>,
}

fn covers(pattern: &str, command: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => !prefix.is_empty() && command.starts_with(prefix),
        None => pattern == command,
    }
}

impl AccessTable {
    /// Reads rows of `command<TAB>decision`. A command ending in `*` decides every command that starts with the
    /// text before it. A decision is a class (`query`, `edit_document`, `write_files`, `runs_code`, `opens_apps`,
    /// `refused`) or the permissions the command needs joined by `+`, read as the strongest class among them.
    pub fn from_tsv(rows: &str) -> Result<AccessTable, String> {
        let mut table = AccessTable::default();
        for (number, row) in rows.lines().enumerate().filter(|(_, row)| !row.trim().is_empty()) {
            let at = |why: String| format!("row {}: {why}", number + 1);
            let (command, decision) = row.split_once('\t').ok_or_else(|| at("no tab between the command and its decision".into()))?;
            let class = Class::parse(decision.trim()).map_err(at)?;
            let known = match command.strip_suffix('*') {
                Some("") => return Err(at("`*` alone would decide every command".into())),
                Some(prefix) => table.prefixes.insert(prefix.into(), class),
                None => table.exact.insert(command.into(), class),
            };
            if known.is_some() {
                return Err(at(format!("`{command}` is decided twice")));
            }
        }
        Ok(table)
    }

    fn decision(&self, command: &str) -> Option<Class> {
        let longest = || self.prefixes.iter().filter(|(prefix, _)| command.starts_with(prefix.as_str())).max_by_key(|(prefix, _)| prefix.len());
        self.exact.get(command).copied().or_else(|| longest().map(|(_, class)| *class))
    }

    /// The class of `command`: its own row, else the longest prefix row it starts with, else [`Class::Refused`].
    pub fn class(&self, command: &str) -> Class {
        self.decision(command).unwrap_or(Class::Refused)
    }

    /// [`AccessTable::class`] for a plugin whose manifest lists the commands it uses (`layer.*`, `comp.list`):
    /// a command none of them names is refused.
    pub fn class_within(&self, command: &str, listed: &[String]) -> Class {
        if listed.iter().any(|pattern| covers(pattern, command)) { self.class(command) } else { Class::Refused }
    }

    /// The commands of `commands` with no row, for the app's test that fails when a new command has no decision.
    pub fn undecided<'a>(&self, commands: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        commands.into_iter().filter(|command| self.decision(command).is_none()).collect()
    }

    /// The answer to [`CoreHost::access`] for `command`: the permission its class needs, or a refusal.
    pub fn access(&self, command: &str, _params: &Value) -> Access {
        match self.class(command) {
            Class::Query => Access::Needs(vec![Permission::DocumentRead]),
            Class::EditDocument => Access::Needs(vec![Permission::DocumentWrite]),
            Class::WriteFiles => Access::Needs(vec![Permission::FilesWrite]),
            Class::RunsCode => Access::Refused(format!("`{command}` runs code, which plugins may not ask for")),
            Class::OpensApps => Access::Refused(format!("`{command}` opens other apps, which plugins may not ask for")),
            Class::Refused => Access::Refused(format!("`{command}` is not offered to plugins")),
        }
    }

    /// Runs `command` through `run`. A command classed [`Class::Query`] that changed `host`'s revision is undone,
    /// as one group that fails, and refused, so a wrong row in the table cannot let a reading plugin write.
    pub fn run<H>(&self, host: &mut H, command: &str, run: impl FnOnce(&mut H) -> Result<Value, String>) -> Result<Value, String>
    where
        H: CoreHost + UndoGroup<Error = String>,
    {
        if self.class(command) != Class::Query {
            return run(host);
        }
        let before = host.revision();
        host.group(command, |host| {
            let answer = run(host)?;
            if host.revision() == before {
                Ok(answer)
            } else {
                Err(format!("`{command}` is listed as a query but changed the document, so it was undone and refused"))
            }
        })
    }
}
