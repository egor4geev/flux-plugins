use serde::{Deserialize, Serialize};

use crate::model::vault::SecretSlot;

/// `keys.json`: the main key, sealed in every way it may be opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeyFile {
    pub(in crate::model::vault) format: u32,
    /// Names the vault: its device key is kept among the secrets under it.
    pub(in crate::model::vault) vault: String,
    /// Sealed with the device's key alone; there is none while there is a password.
    #[serde(
        default,
        with = "crate::model::hex::text",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub(in crate::model::vault) device: Vec<u8>,
    /// With the password and the device's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::model::vault) password: Option<SecretSlot>,
    /// With the recovery code.
    pub(in crate::model::vault) recovery: SecretSlot,
}
