use crate::model::vault::{Content, NoteId, Revision};

/// A note's file as it was read or written.
#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) id: NoteId,
    /// None — the file couldn't be read at all.
    pub(crate) revision: Option<Revision>,
    pub(crate) content: Content,
}
