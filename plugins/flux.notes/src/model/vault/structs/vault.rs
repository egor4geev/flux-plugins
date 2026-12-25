use std::path::PathBuf;

/// The place of the notes: the plugin's folder.
#[derive(Debug, Clone)]
pub(crate) struct Vault {
    pub(in crate::model::vault) root: PathBuf,
}
