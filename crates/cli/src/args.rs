use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::str::FromStr;

use crate::{Result, USAGE};

/// The plugin directory and flags of one subcommand.
pub(crate) struct Flags {
    pub directory: PathBuf,
    given: Vec<(&'static str, OsString)>,
}

impl Flags {
    pub fn parse(args: &[OsString], valued: &[&'static str], switches: &[&'static str]) -> Result<Flags> {
        let (mut directory, mut given) = (None, Vec::new());
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let named = |flags: &[&'static str]| flags.iter().copied().find(|flag| arg == OsStr::new(flag));
            if let Some(flag) = named(valued) {
                let value = rest.next().filter(|value| !value.to_string_lossy().starts_with("--"));
                given.push((flag, value.ok_or_else(|| format!("`{flag}` needs a value\n{USAGE}"))?.clone()));
            } else if let Some(flag) = named(switches) {
                given.push((flag, OsString::new()));
            } else if arg.to_string_lossy().starts_with('-') || arg.is_empty() || directory.replace(PathBuf::from(arg)).is_some() {
                return Err(format!("unexpected argument `{}`\n{USAGE}", arg.to_string_lossy()).into());
            }
        }
        Ok(Flags { directory: directory.unwrap_or_else(|| PathBuf::from(".")), given })
    }

    pub fn has(&self, flag: &str) -> bool {
        self.given.iter().any(|(name, _)| *name == flag)
    }

    pub fn path(&self, flag: &str) -> Option<PathBuf> {
        self.given.iter().rev().find(|(name, _)| *name == flag).map(|(_, value)| PathBuf::from(value))
    }

    pub fn all(&self, flag: &str) -> Result<Vec<&str>> {
        let values = self.given.iter().filter(|(name, _)| *name == flag);
        values.map(|(_, value)| value.to_str().ok_or_else(|| format!("`{flag}` needs a UTF-8 value").into())).collect()
    }

    pub fn one(&self, flag: &str) -> Result<Option<&str>> {
        Ok(self.all(flag)?.pop())
    }

    pub fn number<T: FromStr>(&self, flag: &str, default: T) -> Result<T> {
        self.one(flag)?.map_or(Ok(default), |text| text.parse().map_err(|_| format!("{flag} {text}: not a valid number").into()))
    }
}
