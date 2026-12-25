use serde::{Deserialize, Serialize};

use crate::model::crypto::Kdf;

/// The main key sealed with a key made of a secret a person knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::model::vault) struct SecretSlot {
    #[serde(with = "crate::model::hex::text")]
    pub(in crate::model::vault) salt: Vec<u8>,
    pub(in crate::model::vault) kdf: Kdf,
    #[serde(with = "crate::model::hex::text")]
    pub(in crate::model::vault) sealed: Vec<u8>,
}
