use crate::model::vault::Entry;

/// What came of writing a note.
#[derive(Debug)]
pub(crate) enum Saved {
    Written(Entry),
    /// The note on the disk had changed meanwhile (another window): it stays, and this text is a note
    /// of its own.
    Beside(Entry),
}
