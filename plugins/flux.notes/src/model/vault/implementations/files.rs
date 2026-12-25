//! Files that are whole or aren't there.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::model::crypto::random;
use crate::model::hex;
use crate::model::vault::VaultError;

/// What a file is called until it is whole.
const UNFINISHED: &str = "tmp";

/// An unfinished file this old was left by a writing that was cut off.
const LEFT_BEHIND: Duration = Duration::from_secs(24 * 60 * 60);

/// Writes `bytes` beside `path` and renames over it: whoever reads it sees the old file or the new
/// one, and a writing cut off leaves the old one.
pub(in crate::model::vault) fn write(path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    let aside = path.with_extension(format!("{}.{UNFINISHED}", hex::encode(&random::<6>()?)));
    let written = write_new(&aside, bytes).and_then(|()| Ok(fs::rename(&aside, path)?));
    if written.is_err() {
        fs::remove_file(&aside).ok();
    }
    written
}

/// Writes a file that isn't there yet, down to the disk.
pub(in crate::model::vault) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), VaultError> {
    let mut file: File = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// The file's bytes; none — there is no file.
pub(in crate::model::vault) fn read(path: &Path) -> Result<Option<Vec<u8>>, VaultError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// The files of `folder` with the extension; removes what cut off writings left long ago.
pub(in crate::model::vault) fn list(
    folder: &Path,
    extension: &str,
) -> Result<Vec<PathBuf>, VaultError> {
    let mut found = Vec::new();
    for file in fs::read_dir(folder)? {
        let path = file?.path();
        match path.extension().and_then(|extension| extension.to_str()) {
            Some(its) if its == extension => found.push(path),
            Some(UNFINISHED) if left_behind(&path) => {
                fs::remove_file(&path).ok();
            }
            _ => {}
        }
    }
    Ok(found)
}

fn left_behind(path: &Path) -> bool {
    let age = fs::metadata(path)
        .and_then(|about| about.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok());
    age.is_some_and(|age| age > LEFT_BEHIND)
}
