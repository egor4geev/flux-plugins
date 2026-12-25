use std::fmt;

use crate::model::vault::Note;

impl Note {
    /// Nothing was written in it.
    pub(crate) fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.text.trim().is_empty()
    }
}

impl fmt::Debug for Note {
    /// Without a word of it: what is printed may end in a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Note(…)")
    }
}
