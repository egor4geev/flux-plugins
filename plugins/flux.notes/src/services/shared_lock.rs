//! Locking in one window locks the others: each has an instance of the plugin and a key of its own
//! in the memory. A file in the plugin's folder changes with every lock by hand.

use std::fs;
use std::path::PathBuf;

use flux_plugin_api::storage;

use crate::model::crypto::random;

/// What the file has now; the notes lock when it isn't what it was as they opened.
pub(crate) fn mark() -> Vec<u8> {
    fs::read(path()).unwrap_or_default()
}

/// Tells the other windows.
pub(crate) fn tell() {
    if let Ok(mark) = random::<8>() {
        fs::write(path(), mark).ok();
    }
}

fn path() -> PathBuf {
    PathBuf::from(storage::dir()).join("locked")
}
