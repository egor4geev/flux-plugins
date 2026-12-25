use serde::Deserialize;
use zeroize::Zeroizing;

use crate::model::crypto::{Kdf, SecretKey, new_code, open, read_code, seal};
use crate::model::vault::{KeyFile, SecretSlot, VaultError};

/// The key file's format; a later one isn't touched.
pub(in crate::model::vault) const FORMAT: u32 = 1;

impl KeyFile {
    /// The key file of a new vault, and the code it opens with.
    pub(in crate::model::vault) fn new(
        vault: String,
        main: &SecretKey,
        device: &SecretKey,
        password: Option<&str>,
        kdf: Kdf,
    ) -> Result<(Self, Zeroizing<String>), VaultError> {
        let code = new_code()?;
        let recovery = SecretSlot::new(main, &code, None, &about("recovery", &vault), kdf)?;
        let mut keys = Self {
            format: FORMAT,
            vault,
            device: Vec::new(),
            password: None,
            recovery,
        };
        keys.protect(main, device, password, kdf)?;
        Ok((keys, code))
    }

    pub(in crate::model::vault) fn parse(bytes: &[u8]) -> Result<Self, VaultError> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let format: Format = serde_json::from_slice(bytes).map_err(|_| VaultError::Damaged)?;
        match format.format {
            FORMAT => serde_json::from_slice(bytes).map_err(|_| VaultError::Damaged),
            later if later > FORMAT => Err(VaultError::Newer),
            _ => Err(VaultError::Damaged),
        }
    }

    /// The name its device key is kept under.
    pub(crate) fn vault(&self) -> &str {
        &self.vault
    }

    pub(crate) fn has_password(&self) -> bool {
        self.password.is_some()
    }

    /// The main key by the device's key, and the password when there is one.
    pub(crate) fn unlock(
        &self,
        device: &SecretKey,
        password: Option<&str>,
    ) -> Result<SecretKey, VaultError> {
        if let Some(slot) = &self.password {
            let password = password.ok_or(VaultError::WrongSecret)?;
            return slot.open(password, Some(device), &about("password", &self.vault));
        }
        let main = open(device, &about("device", &self.vault), &self.device)
            .ok_or(VaultError::WrongKey)?;
        SecretKey::from_bytes(&main).ok_or(VaultError::Damaged)
    }

    /// The main key by the recovery code, however it is typed.
    pub(crate) fn recover(&self, typed: &str) -> Result<SecretKey, VaultError> {
        let code = read_code(typed).ok_or(VaultError::WrongSecret)?;
        self.recovery
            .open(&code, None, &about("recovery", &self.vault))
    }

    /// Seals the main key anew: with the password and the device's key, or with the device's key
    /// alone. The other way stops working.
    pub(crate) fn protect(
        &mut self,
        main: &SecretKey,
        device: &SecretKey,
        password: Option<&str>,
        kdf: Kdf,
    ) -> Result<(), VaultError> {
        match password {
            Some(password) => {
                let about = about("password", &self.vault);
                self.password = Some(SecretSlot::new(main, password, Some(device), &about, kdf)?);
                self.device = Vec::new();
            }
            None => {
                self.device = seal(device, &about("device", &self.vault), main.bytes())?;
                self.password = None;
            }
        }
        Ok(())
    }

    /// A new recovery code; the one before doesn't open the vault any more.
    pub(crate) fn renew_code(
        &mut self,
        main: &SecretKey,
        kdf: Kdf,
    ) -> Result<Zeroizing<String>, VaultError> {
        let code = new_code()?;
        self.recovery = SecretSlot::new(main, &code, None, &about("recovery", &self.vault), kdf)?;
        Ok(code)
    }
}

/// What a sealed main key is: whose, and opened in which way. One can't be put in another's place.
fn about(way: &str, vault: &str) -> Vec<u8> {
    format!("flux.notes/key/{FORMAT}/{way}/{vault}").into_bytes()
}
