/// The app's document, as far as making a plugin's edits one undo step goes.
pub trait UndoGroup: Sized {
    type Error;

    /// Runs `edits` as one undo step named `label`. When `edits` fails the document is put back as it was before
    /// the call and no step is recorded.
    fn group<R>(&mut self, label: &str, edits: impl FnOnce(&mut Self) -> Result<R, Self::Error>) -> Result<R, Self::Error>;
}
