use std::path::PathBuf;

use crate::model::crypto::SecretKey;

/// The vault with its main key in hand; dropped — the key is gone from the memory.
#[derive(Debug)]
pub(crate) struct OpenVault {
    pub(in crate::model::vault) folder: PathBuf,
    /// The vault's name in its key file.
    pub(in crate::model::vault) name: String,
    pub(in crate::model::vault) main: SecretKey,
}
