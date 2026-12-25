use std::time::Duration;

use zeroize::Zeroizing;

use crate::app::Page;
use crate::model::vault::{Entry, NoteId, OpenVault};

/// The typing has stopped.
pub(in crate::app) const PAUSE: Duration = Duration::from_millis(450);

/// The notes, open; dropped, they and the key are wiped from the memory.
pub(crate) struct Session {
    pub(in crate::app) open: OpenVault,
    /// There is a password: the notes can be locked.
    pub(crate) password: bool,
    pub(crate) entries: Vec<Entry>,
    pub(crate) query: Zeroizing<String>,
    pub(crate) page: Page,
    /// The row Flux shows chosen.
    pub(crate) chosen: Option<NoteId>,
    /// Name the search and the list: with another name they begin afresh.
    pub(crate) search: u32,
    pub(crate) list: u32,
}
