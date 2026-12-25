use std::fmt;

use zeroize::Zeroizing;

use crate::model::crypto::{SecretKey, random};
use crate::model::hex;
use crate::model::vault::VaultError;

impl SecretKey {
    pub(crate) fn random() -> Result<Self, VaultError> {
        Ok(Self(Zeroizing::new(random()?)))
    }

    /// Exactly 32 bytes, or none.
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self(Zeroizing::new(bytes.try_into().ok()?)))
    }

    pub(crate) fn from_hex(text: &str) -> Option<Self> {
        Self::from_bytes(&Zeroizing::new(hex::decode(text)?))
    }

    pub(crate) fn to_hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex::encode(&self.0[..]))
    }

    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(…)")
    }
}
