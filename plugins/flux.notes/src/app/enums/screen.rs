use crate::app::Session;
use crate::model::vault::NewVault;

/// What the window shows.
pub(crate) enum Screen {
    /// Before the window was shown first.
    Closed,
    /// How to protect the notes.
    Setup {
        password: bool,
    },
    /// The recovery code of a vault that is made once the person has kept the code.
    Code {
        new: NewVault,
        kept: bool,
    },
    Locked,
    /// The code instead of a forgotten password.
    Forgot,
    /// The device's key is gone; `password` — the vault had one, and gets a new one.
    Lost {
        password: bool,
    },
    /// Flux's secrets can't be read or written.
    NoSecrets,
    /// The vault's own file can't be read.
    Damaged,
    Newer,
    /// The disk doesn't answer.
    NoDisk,
    Open(Session),
}
