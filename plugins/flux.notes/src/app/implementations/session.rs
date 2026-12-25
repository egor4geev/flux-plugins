use crate::app::{Page, Session};
use crate::model::list;
use crate::model::vault::{Entry, NoteId, OpenVault, VaultError};

impl Session {
    pub(in crate::app) fn new(
        open: OpenVault,
        password: bool,
        fresh: u32,
    ) -> Result<Self, VaultError> {
        let mut session = Self {
            open,
            password,
            entries: Vec::new(),
            query: Default::default(),
            page: Page::Nothing,
            chosen: None,
            search: fresh,
            list: fresh,
        };
        session.entries = session.read_again()?;
        Ok(session)
    }

    /// The notes as they are on the disk now.
    pub(in crate::app) fn read_again(&self) -> Result<Vec<Entry>, VaultError> {
        let mut entries = self.open.list()?;
        list::sort(&mut entries);
        Ok(entries)
    }

    pub(in crate::app) fn entry(&self, id: NoteId) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// The note that is open beside the list.
    pub(crate) fn shown(&self) -> Option<NoteId> {
        match &self.page {
            Page::Nothing => None,
            Page::Note(editor) => editor.id,
            Page::Unreadable { id, .. } => Some(*id),
        }
    }

    /// A note as it was just written, in its place in the list.
    pub(in crate::app) fn put(&mut self, entry: Entry) {
        self.entries.retain(|other| other.id != entry.id);
        self.entries.push(entry);
        list::sort(&mut self.entries);
    }

    /// The rows of the list: what the search finds.
    pub(crate) fn found(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| match entry.note() {
            Some(note) => list::matches(note, &self.query),
            None => self.query.is_empty(),
        })
    }
}
