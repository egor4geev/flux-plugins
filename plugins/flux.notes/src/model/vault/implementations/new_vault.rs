use crate::model::crypto::{Kdf, SecretKey, random};
use crate::model::hex;
use crate::model::vault::{KeyFile, NewVault, VaultError};

impl NewVault {
    /// Makes the keys; nothing is written.
    pub(crate) fn new(password: Option<&str>, kdf: Kdf) -> Result<Self, VaultError> {
        let (main, device) = (SecretKey::random()?, SecretKey::random()?);
        let name = hex::encode(&random::<8>()?);
        let (keys, code) = KeyFile::new(name, &main, &device, password, kdf)?;
        Ok(Self {
            keys,
            device,
            main,
            code,
        })
    }

    pub(crate) fn keys(&self) -> &KeyFile {
        &self.keys
    }

    /// The key to keep among the secrets.
    pub(crate) fn device(&self) -> &SecretKey {
        &self.device
    }

    pub(crate) fn code(&self) -> &str {
        &self.code
    }
}
