use crate::model::vault::{Content, Entry, Note};

impl Entry {
    /// The note, when it could be opened.
    pub(crate) fn note(&self) -> Option<&Note> {
        match &self.content {
            Content::Note(note) => Some(note),
            Content::Unreadable | Content::Newer => None,
        }
    }
}
