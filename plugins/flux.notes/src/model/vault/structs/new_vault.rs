use zeroize::Zeroizing;

use crate::model::crypto::SecretKey;
use crate::model::vault::KeyFile;

/// A vault thought of and not on the disk yet: the person has the code to write down first.
#[derive(Debug)]
pub(crate) struct NewVault {
    pub(in crate::model::vault) keys: KeyFile,
    pub(in crate::model::vault) device: SecretKey,
    pub(in crate::model::vault) main: SecretKey,
    pub(in crate::model::vault) code: Zeroizing<String>,
}
