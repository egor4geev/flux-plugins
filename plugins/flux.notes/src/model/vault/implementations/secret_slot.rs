use crate::model::crypto::{Kdf, SecretKey, open, random, seal};
use crate::model::vault::{SecretSlot, VaultError};

impl SecretSlot {
    /// Seals `main` with a key made of `secret`, a new salt and `pepper`.
    pub(in crate::model::vault) fn new(
        main: &SecretKey,
        secret: &str,
        pepper: Option<&SecretKey>,
        about: &[u8],
        kdf: Kdf,
    ) -> Result<Self, VaultError> {
        let salt = random::<16>()?.to_vec();
        let key = kdf.key(secret, &salt, pepper)?;
        Ok(Self {
            sealed: seal(&key, about, main.bytes())?,
            salt,
            kdf,
        })
    }

    pub(in crate::model::vault) fn open(
        &self,
        secret: &str,
        pepper: Option<&SecretKey>,
        about: &[u8],
    ) -> Result<SecretKey, VaultError> {
        let key = self.kdf.key(secret, &self.salt, pepper)?;
        let main = open(&key, about, &self.sealed).ok_or(VaultError::WrongSecret)?;
        SecretKey::from_bytes(&main).ok_or(VaultError::Damaged)
    }
}
