use serde::{Deserialize, Serialize};

/// What Argon2id costs; kept beside the key it made, so a later version may ask for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Kdf {
    /// Memory, KiB.
    pub(in crate::model::crypto) memory: u32,
    pub(in crate::model::crypto) passes: u32,
}
