use crate::model::vault::Note;

/// What a note's file turned out to be.
#[derive(Debug, PartialEq)]
pub(crate) enum Content {
    Note(Note),
    /// It can't be opened: damaged, or sealed with another key. The file stays where it is.
    Unreadable,
    /// Written by a newer version of the plugin.
    Newer,
}
