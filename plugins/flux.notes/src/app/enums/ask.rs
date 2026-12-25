use crate::model::vault::{NoteId, Revision};

/// A question the person is asked.
pub(in crate::app) enum Ask {
    /// To remove the note.
    Remove(NoteId, Option<Revision>),
    /// To put the vault aside and begin anew.
    StartOver,
}
