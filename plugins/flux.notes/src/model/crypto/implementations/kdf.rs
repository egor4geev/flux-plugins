use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

use crate::model::crypto::{Kdf, SecretKey};
use crate::model::vault::VaultError;

/// A file that asks for more than this is damaged: the plugin wouldn't have the memory or the time.
const MOST_MEMORY: u32 = 256 * 1024;

const MOST_PASSES: u32 = 64;

impl Kdf {
    /// For new passwords and codes: about 0.4 s inside the plugin on an Apple M5. The memory stays
    /// with the plugin for good, so it asks for passes and not for more memory.
    pub(crate) const NEW: Kdf = Kdf {
        memory: 32 * 1024,
        passes: 24,
    };

    /// The key a secret makes with its salt; `pepper` — the key without which guessing the secret
    /// is useless (Argon2's own secret parameter).
    pub(crate) fn key(
        &self,
        secret: &str,
        salt: &[u8],
        pepper: Option<&SecretKey>,
    ) -> Result<SecretKey, VaultError> {
        if self.memory > MOST_MEMORY || self.passes > MOST_PASSES {
            return Err(VaultError::Damaged);
        }
        let params =
            Params::new(self.memory, self.passes, 1, Some(32)).map_err(|_| VaultError::Damaged)?;
        let argon = match pepper {
            Some(pepper) => {
                Argon2::new_with_secret(pepper.bytes(), Algorithm::Argon2id, Version::V0x13, params)
                    .map_err(|_| VaultError::Damaged)?
            }
            None => Argon2::new(Algorithm::Argon2id, Version::V0x13, params),
        };
        let mut key = Zeroizing::new([0; 32]);
        argon
            .hash_password_into(secret.as_bytes(), salt, &mut key[..])
            .map_err(|_| VaultError::Damaged)?;
        Ok(SecretKey(key))
    }
}
