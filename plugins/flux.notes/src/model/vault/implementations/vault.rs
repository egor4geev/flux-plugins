use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::model::crypto::{SecretKey, random};
use crate::model::hex;
use crate::model::vault::{KeyFile, NewVault, OpenVault, Vault, VaultError, VaultState, files};

/// The vault's folder in the plugin's.
const FOLDER: &str = "vault";

pub(in crate::model::vault) const KEYS: &str = "keys.json";

pub(in crate::model::vault) const NOTES: &str = "notes";

impl Vault {
    pub(crate) fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub(in crate::model::vault) fn folder(&self) -> PathBuf {
        self.root.join(FOLDER)
    }

    pub(crate) fn state(&self) -> Result<VaultState, VaultError> {
        let folder = self.folder();
        if !folder.try_exists()? {
            return Ok(VaultState::Missing);
        }
        match read_keys(&folder) {
            Ok(keys) => Ok(VaultState::Ready(keys)),
            Err(VaultError::Damaged | VaultError::Replaced) => Ok(VaultState::Damaged),
            Err(VaultError::Newer) => Ok(VaultState::Newer),
            Err(err) => Err(err),
        }
    }

    /// Puts a new vault on the disk, whole at once. One that is there stays as it is: `Exists`.
    pub(crate) fn create(&self, new: &NewVault) -> Result<OpenVault, VaultError> {
        let folder = self.folder();
        if folder.try_exists()? {
            return Err(VaultError::Exists);
        }
        fs::create_dir_all(&self.root)?;
        let aside = self
            .root
            .join(format!("{FOLDER}-new-{}", hex::encode(&random::<6>()?)));
        let made = fs::create_dir(&aside)
            .and_then(|()| fs::create_dir(aside.join(NOTES)))
            .map_err(VaultError::from)
            .and_then(|()| files::write_new(&aside.join(KEYS), &to_bytes(&new.keys)?));
        // A folder isn't renamed over one with something in it: of two windows the first wins.
        let made = made.and_then(|()| match fs::rename(&aside, &folder) {
            Err(_) if folder.exists() => Err(VaultError::Exists),
            renamed => Ok(renamed?),
        });
        if let Err(err) = made {
            fs::remove_dir_all(&aside).ok();
            return Err(err);
        }
        Ok(self.opened(&new.keys, new.main.clone()))
    }

    /// The vault with its main key in hand.
    pub(crate) fn opened(&self, keys: &KeyFile, main: SecretKey) -> OpenVault {
        OpenVault {
            folder: self.folder(),
            name: keys.vault.clone(),
            main,
        }
    }

    /// Writes the key file of the vault that is there; another one's isn't touched.
    pub(crate) fn write_keys(&self, keys: &KeyFile) -> Result<(), VaultError> {
        let folder = self.folder();
        if read_keys(&folder)?.vault != keys.vault {
            return Err(VaultError::Replaced);
        }
        files::write(&folder.join(KEYS), &to_bytes(keys)?)
    }

    /// Renames the vault to begin anew: nothing in it is lost. `day` — "2026-12-25"; returns the
    /// folder's new name.
    pub(crate) fn set_aside(&self, day: &str) -> Result<String, VaultError> {
        let folder = self.folder();
        for number in 1.. {
            let name = match number {
                1 => format!("{FOLDER}-old-{day}"),
                _ => format!("{FOLDER}-old-{day}-{number}"),
            };
            let aside = self.root.join(&name);
            if aside.try_exists()? {
                continue;
            }
            match fs::rename(&folder, &aside) {
                Ok(()) => return Ok(name),
                // Another window has just taken the name.
                Err(_) if aside.exists() && folder.exists() => {}
                Err(err) if err.kind() == ErrorKind::NotFound => return Err(VaultError::Replaced),
                Err(err) => return Err(err.into()),
            }
        }
        Err(VaultError::Exists)
    }
}

/// The key file of the vault in `folder`; `Replaced` — there is none.
pub(in crate::model::vault) fn read_keys(folder: &Path) -> Result<KeyFile, VaultError> {
    let bytes = files::read(&folder.join(KEYS))?.ok_or(VaultError::Replaced)?;
    KeyFile::parse(&bytes)
}

fn to_bytes(keys: &KeyFile) -> Result<Vec<u8>, VaultError> {
    serde_json::to_vec_pretty(keys).map_err(|_| VaultError::Damaged)
}
