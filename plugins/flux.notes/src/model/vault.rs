//! The notes on the disk, all of them sealed.
//!
//! `vault/keys.json` — the main key, sealed: with the device's key (it is among Flux's secrets), or
//! with a key made of the password and the device's key together; and with a key made of the recovery
//! code. `vault/notes/<number>.note` — a note a file: `FXNOTE`, the format's version, the nonce, the
//! sealed title, text and dates. The number and the version are checked when it is opened, so a file
//! can't take another's place. Nothing readable is on the disk, titles neither.
//!
//! Nothing of the person's is lost by an accident: a file is written aside and renamed, a note
//! that changed on the disk meanwhile isn't written over, a vault that is there isn't set up again.

/// The enums, one per file.
mod enums {
    pub(super) mod content;
    pub(super) mod saved;
    pub(super) mod source;
    pub(super) mod vault_error;
    pub(super) mod vault_state;
}
/// The structs, one per file.
mod structs {
    pub(super) mod entry;
    pub(super) mod key_file;
    pub(super) mod new_vault;
    pub(super) mod note;
    pub(super) mod note_id;
    pub(super) mod open_vault;
    pub(super) mod revision;
    pub(super) mod secret_slot;
    pub(super) mod vault;
}
/// The code: the types' methods and trait impls (named as their files), the files.
mod implementations {
    mod entry;
    pub(super) mod files;
    mod key_file;
    mod new_vault;
    mod note;
    pub(super) mod note_file;
    mod note_id;
    mod open_vault;
    mod secret_slot;
    mod vault;
    mod vault_error;
}
#[cfg(test)]
mod tests;

pub(crate) use enums::content::Content;
pub(crate) use enums::saved::Saved;
pub(crate) use enums::source::Source;
pub(crate) use enums::vault_error::VaultError;
pub(crate) use enums::vault_state::VaultState;
pub(crate) use structs::entry::Entry;
pub(crate) use structs::key_file::KeyFile;
pub(crate) use structs::new_vault::NewVault;
pub(crate) use structs::note::Note;
pub(crate) use structs::note_id::NoteId;
pub(crate) use structs::open_vault::OpenVault;
pub(crate) use structs::revision::Revision;
pub(crate) use structs::vault::Vault;

use implementations::{files, note_file};
use structs::secret_slot::SecretSlot;
