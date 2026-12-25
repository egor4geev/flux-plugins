use crate::model::crypto::NONCE;

/// Which writing of a note a file is: its nonce, new every time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Revision(pub(in crate::model::vault) [u8; NONCE]);
