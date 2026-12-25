use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use zeroize::Zeroizing;

use crate::model::crypto::{SecretKey, random};
use crate::model::vault::VaultError;

/// A nonce's bytes at the start of what [`seal`] gives.
pub(crate) const NONCE: usize = 12;

/// `plain` sealed with a new random nonce, the nonce first; `about` is checked at [`open`], not kept.
pub(crate) fn seal(key: &SecretKey, about: &[u8], plain: &[u8]) -> Result<Vec<u8>, VaultError> {
    let nonce: [u8; NONCE] = random()?;
    let sealed = ChaCha20Poly1305::new(key.bytes().into())
        .encrypt(
            &nonce.into(),
            Payload {
                msg: plain,
                aad: about,
            },
        )
        .map_err(|_| VaultError::Damaged)?;
    let mut out = Vec::with_capacity(NONCE + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// What [`seal`] sealed; none — another key, another `about`, or changed bytes.
pub(crate) fn open(key: &SecretKey, about: &[u8], sealed: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (nonce, sealed) = sealed.split_at_checked(NONCE)?;
    let nonce: [u8; NONCE] = nonce.try_into().ok()?;
    ChaCha20Poly1305::new(key.bytes().into())
        .decrypt(
            &nonce.into(),
            Payload {
                msg: sealed,
                aad: about,
            },
        )
        .ok()
        .map(Zeroizing::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_with_its_key_and_what_it_is_about() {
        let key = SecretKey::random().unwrap();
        let sealed = seal(&key, b"note 1", b"text").unwrap();
        assert_eq!(&open(&key, b"note 1", &sealed).unwrap()[..], b"text");
        assert!(open(&key, b"note 2", &sealed).is_none());
        assert!(open(&SecretKey::random().unwrap(), b"note 1", &sealed).is_none());
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(open(&key, b"note 1", &changed).is_none());
        assert!(open(&key, b"note 1", &sealed[..5]).is_none());
    }

    #[test]
    fn every_seal_has_a_nonce_of_its_own() {
        let key = SecretKey::random().unwrap();
        let (one, two) = (
            seal(&key, b"", b"a").unwrap(),
            seal(&key, b"", b"a").unwrap(),
        );
        assert_ne!(one[..NONCE], two[..NONCE]);
        assert_ne!(one[NONCE..], two[NONCE..]);
    }
}
