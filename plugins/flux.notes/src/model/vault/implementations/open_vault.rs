use std::fs;
use std::path::PathBuf;

use crate::model::crypto::SecretKey;
use crate::model::vault::implementations::vault::{NOTES, read_keys};
use crate::model::vault::{
    Content, Entry, Note, NoteId, OpenVault, Revision, Saved, VaultError, files, note_file,
};

const EXTENSION: &str = "note";

impl OpenVault {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The main key: to seal it another way.
    pub(crate) fn main(&self) -> &SecretKey {
        &self.main
    }

    /// Every note there is; one that can't be read is among them and hides no other.
    pub(crate) fn list(&self) -> Result<Vec<Entry>, VaultError> {
        self.check_same()?;
        let paths = files::list(&self.folder.join(NOTES), EXTENSION)?;
        Ok(paths
            .iter()
            .filter_map(|path| NoteId::parse(path.file_stem()?.to_str()?))
            .filter_map(|id| self.read(id))
            .collect())
    }

    /// A note as it is on the disk now; none — it isn't there.
    pub(crate) fn read(&self, id: NoteId) -> Option<Entry> {
        let (revision, content) = match files::read(&self.path(id)) {
            Ok(bytes) => {
                let bytes = bytes?;
                (
                    note_file::revision(&bytes),
                    note_file::read(&self.main, id, &bytes),
                )
            }
            Err(_) => (None, Content::Unreadable),
        };
        Some(Entry {
            id,
            revision,
            content,
        })
    }

    pub(crate) fn add(&self, note: &Note) -> Result<Entry, VaultError> {
        self.check_same()?;
        self.put(NoteId::random()?, note)
    }

    /// Writes a note over the writing `known` of it. When the disk has another by now, both stay:
    /// `note` becomes a new one, `other_version` makes its title. One removed meanwhile comes back
    /// with the text the person was writing.
    pub(crate) fn save(
        &self,
        id: NoteId,
        known: Option<Revision>,
        note: &Note,
        other_version: impl FnOnce(&str) -> String,
    ) -> Result<Saved, VaultError> {
        self.check_same()?;
        let there = files::read(&self.path(id))?;
        match there {
            Some(bytes) if note_file::revision(&bytes) != known => {
                let mut beside = note.clone();
                beside.title = other_version(&note.title);
                Ok(Saved::Beside(self.put(NoteId::random()?, &beside)?))
            }
            _ => Ok(Saved::Written(self.put(id, note)?)),
        }
    }

    /// Removes the note's file, unless another writing of it is there: `Changed`.
    pub(crate) fn remove(&self, id: NoteId, known: Option<Revision>) -> Result<(), VaultError> {
        self.check_same()?;
        let path = self.path(id);
        match files::read(&path) {
            Ok(None) => Ok(()),
            Ok(Some(bytes)) if note_file::revision(&bytes) != known => Err(VaultError::Changed),
            _ => Ok(fs::remove_file(path)?),
        }
    }

    fn put(&self, id: NoteId, note: &Note) -> Result<Entry, VaultError> {
        let bytes = note_file::write(&self.main, id, note)?;
        files::write(&self.path(id), &bytes)?;
        Ok(Entry {
            id,
            revision: note_file::revision(&bytes),
            content: Content::Note(note.clone()),
        })
    }

    /// The vault in the folder is the one the key is of: another window may have begun anew.
    fn check_same(&self) -> Result<(), VaultError> {
        match read_keys(&self.folder)?.vault == self.name {
            true => Ok(()),
            false => Err(VaultError::Replaced),
        }
    }

    fn path(&self, id: NoteId) -> PathBuf {
        self.folder
            .join(NOTES)
            .join(id.text())
            .with_extension(EXTENSION)
    }
}
