/// A note's number: random, the name of its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct NoteId(pub(in crate::model::vault) [u8; 16]);
