use crate::app::Editor;
use crate::model::vault::NoteId;

/// What is beside the list.
pub(crate) enum Page {
    /// Nothing is open: the landscape.
    Nothing,
    Note(Editor),
    /// A file that can't be opened; `newer` — it is of a newer version of the plugin.
    Unreadable {
        id: NoteId,
        newer: bool,
    },
}
