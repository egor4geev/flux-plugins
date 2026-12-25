use crate::model::vault::KeyFile;

/// What there is on the disk.
#[derive(Debug)]
pub(crate) enum VaultState {
    /// Nothing yet: the first step.
    Missing,
    Ready(KeyFile),
    /// The folder is there, its key file can't be read.
    Damaged,
    /// Written by a newer version of the plugin.
    Newer,
}
