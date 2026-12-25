//! A note as the bytes of its file: `FXNOTE`, the version, the nonce, the sealed JSON.

use zeroize::Zeroizing;

use crate::model::crypto::{NONCE, SecretKey, open, seal};
use crate::model::vault::{Content, Note, NoteId, Revision, VaultError};

const MARK: &[u8; 6] = b"FXNOTE";

const VERSION: u8 = 1;

/// The mark and the version.
const HEAD: usize = MARK.len() + 1;

pub(in crate::model::vault) fn write(
    key: &SecretKey,
    id: NoteId,
    note: &Note,
) -> Result<Vec<u8>, VaultError> {
    // Room for the whole of it at once: a buffer that grows leaves pieces of the text behind.
    let room = (note.title.len() + note.text.len()) * 2 + 256;
    let mut plain = Zeroizing::new(Vec::with_capacity(room));
    serde_json::to_writer(&mut *plain, note).map_err(|_| VaultError::Damaged)?;
    let sealed = seal(key, &about(id), &plain)?;
    let mut bytes = Vec::with_capacity(HEAD + sealed.len());
    bytes.extend_from_slice(MARK);
    bytes.push(VERSION);
    bytes.extend_from_slice(&sealed);
    Ok(bytes)
}

pub(in crate::model::vault) fn read(key: &SecretKey, id: NoteId, bytes: &[u8]) -> Content {
    let Some((version, sealed)) = bytes.strip_prefix(MARK).and_then(<[u8]>::split_first) else {
        return Content::Unreadable;
    };
    match *version {
        VERSION => {}
        later if later > VERSION => return Content::Newer,
        _ => return Content::Unreadable,
    }
    open(key, &about(id), sealed)
        .and_then(|plain| serde_json::from_slice(&plain).ok())
        .map_or(Content::Unreadable, Content::Note)
}

/// Which writing of the note the file is; none — it is too short to be a note.
pub(in crate::model::vault) fn revision(bytes: &[u8]) -> Option<Revision> {
    let nonce = bytes.get(HEAD..HEAD + NONCE)?;
    Some(Revision(nonce.try_into().ok()?))
}

fn about(id: NoteId) -> Vec<u8> {
    let mut about = b"flux.notes/note/".to_vec();
    about.push(VERSION);
    about.extend_from_slice(&id.0);
    about
}
