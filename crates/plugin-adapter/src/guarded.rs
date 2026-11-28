use std::fmt;

use craft_plugin::{HookKind, HookReply};

/// Why a guarded write put nothing on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// A plugin stopped the export; the text is its reason.
    Vetoed(String),
    /// The app could not write the file.
    Failed(String),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Vetoed(reason) | WriteError::Failed(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for WriteError {}

/// The one way an app writes a file: `ask` puts the hook to the app's plugins and `write` puts the bytes on disk,
/// so no save or export reaches the disk without the plugins being asked first.
pub struct Guarded<A, W> {
    ask: A,
    write: W,
}

impl<A, W> Guarded<A, W>
where
    A: FnMut(HookKind, &str) -> HookReply,
    W: FnMut(&str, &[u8]) -> Result<(), String>,
{
    pub fn new(ask: A, write: W) -> Self {
        Guarded { ask, write }
    }

    /// Writes an export after asking with [`HookKind::BeforeExport`]. A veto writes nothing.
    pub fn export(&mut self, path: &str, bytes: &[u8]) -> Result<(), WriteError> {
        match (self.ask)(HookKind::BeforeExport, path) {
            HookReply::Continue => (self.write)(path, bytes).map_err(WriteError::Failed),
            HookReply::Veto { reason } => Err(WriteError::Vetoed(reason)),
        }
    }

    /// Writes the document after asking with [`HookKind::BeforeSave`]. A save always goes ahead; a plugin's
    /// objection comes back as the reason to show.
    pub fn save(&mut self, path: &str, bytes: &[u8]) -> Result<Option<String>, WriteError> {
        let objection = match (self.ask)(HookKind::BeforeSave, path) {
            HookReply::Continue => None,
            HookReply::Veto { reason } => Some(reason),
        };
        (self.write)(path, bytes).map_err(WriteError::Failed)?;
        Ok(objection)
    }
}
