//! The cipher of the notes. Nothing here is of our own making: ChaCha20-Poly1305 seals, Argon2id
//! makes a key of a password, the system gives the randomness.

/// The structs, one per file.
mod structs {
    pub(super) mod kdf;
    pub(super) mod secret_key;
}
/// The code: the types' methods (named as their files) and the functions.
mod implementations {
    mod kdf;
    pub(super) mod random;
    pub(super) mod recovery_code;
    pub(super) mod sealing;
    mod secret_key;
}

pub(crate) use implementations::random::random;
pub(crate) use implementations::recovery_code::{new_code, read_code};
pub(crate) use implementations::sealing::{NONCE, open, seal};
pub(crate) use structs::kdf::Kdf;
pub(crate) use structs::secret_key::SecretKey;
