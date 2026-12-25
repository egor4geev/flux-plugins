use crate::app::SaveState;
use crate::model::vault::{Note, NoteId, Revision};

/// The open note.
pub(crate) struct Editor {
    /// None — a new one, not on the disk yet.
    pub(crate) id: Option<NoteId>,
    pub(in crate::app) revision: Option<Revision>,
    /// As it is typed.
    pub(crate) note: Note,
    /// What the fields were filled with. The view keeps saying it while the person types: another
    /// text would take the caret away.
    pub(crate) shown: Note,
    /// Names the fields: other fields for another note.
    pub(crate) field: u32,
    pub(crate) state: SaveState,
    /// Counts to the writing once the typing stops.
    pub(in crate::app) timer: Option<u64>,
}
