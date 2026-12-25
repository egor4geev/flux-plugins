//! The device's keys: among the plugin's secrets, a key a vault. They stay when the plugin is
//! uninstalled, as the notes do (`keep-secrets` in the manifest); without its key a vault is opened by
//! the recovery code.

use flux_plugin_api::secrets;

use crate::model::crypto::SecretKey;

/// The key of the vault; none — there is none, or it can't be read now ([`available`]).
pub(crate) fn get(vault: &str) -> Option<SecretKey> {
    SecretKey::from_hex(&zeroize::Zeroizing::new(secrets::get(&name(vault))?))
}

/// Keeps the key, and makes sure it is there. False — the secrets can't be written.
pub(crate) fn set(vault: &str, key: &SecretKey) -> bool {
    secrets::set(&name(vault), &key.to_hex()).is_ok()
        && get(vault).is_some_and(|kept| kept.bytes() == key.bytes())
}

/// Flux's secrets can be written: a key that isn't there is lost, not out of reach for now.
pub(crate) fn available() -> bool {
    secrets::set("check", "1").is_ok()
}

fn name(vault: &str) -> String {
    format!("key-{vault}")
}
