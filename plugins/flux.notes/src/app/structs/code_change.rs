use zeroize::Zeroizing;

use crate::model::vault::KeyFile;

/// A new recovery code that takes the old one's place when the person says so.
pub(crate) struct CodeChange {
    pub(crate) code: Zeroizing<String>,
    pub(in crate::app) before: KeyFile,
    pub(in crate::app) after: KeyFile,
}
