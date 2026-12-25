use crate::model::crypto::random;
use crate::model::hex;
use crate::model::vault::{NoteId, VaultError};

impl NoteId {
    pub(in crate::model::vault) fn random() -> Result<Self, VaultError> {
        Ok(Self(random()?))
    }

    /// From a file's name or a row's key.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(Self(hex::decode(text)?.try_into().ok()?))
    }

    pub(crate) fn text(&self) -> String {
        hex::encode(&self.0)
    }
}
