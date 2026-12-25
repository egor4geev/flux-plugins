use crate::app::{Editor, SaveState};
use crate::model::vault::{Entry, Note};

impl Editor {
    /// A new note.
    pub(in crate::app) fn draft(field: u32) -> Self {
        Self {
            id: None,
            revision: None,
            note: Note::default(),
            shown: Note::default(),
            field,
            state: SaveState::Untouched,
            timer: None,
        }
    }

    pub(in crate::app) fn of(entry: &Entry, note: &Note, field: u32) -> Self {
        Self {
            id: Some(entry.id),
            revision: entry.revision,
            note: note.clone(),
            shown: note.clone(),
            field,
            state: SaveState::Untouched,
            timer: None,
        }
    }

    /// There is something to write.
    pub(in crate::app) fn unsaved(&self) -> bool {
        matches!(self.state, SaveState::Saving | SaveState::Failed)
    }
}
