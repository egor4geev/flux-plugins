use std::io;

use crate::model::vault::VaultError;

impl From<io::Error> for VaultError {
    fn from(err: io::Error) -> Self {
        Self::Disk(err.kind())
    }
}
