/// Why something wasn't done. Never has a text, a title or a path in it: it may go to the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VaultError {
    /// The disk said no.
    Disk(std::io::ErrorKind),
    /// The password or the code doesn't open the vault.
    WrongSecret,
    /// The device's key isn't the vault's.
    WrongKey,
    Damaged,
    /// Written by a newer version of the plugin.
    Newer,
    /// A vault is there already.
    Exists,
    /// The vault this window opened isn't there any more, or another one took its place.
    Replaced,
    /// The note changed or went away on the disk meanwhile.
    Changed,
    /// The system gave no random bytes.
    NoRandomness,
}
