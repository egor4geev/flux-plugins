use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::model::vault::Source;

/// A note, open. Its text is wiped from the memory when it is dropped.
#[derive(Clone, PartialEq, Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub(crate) struct Note {
    pub(crate) title: String,
    pub(crate) text: String,
    #[serde(default)]
    #[zeroize(skip)]
    pub(crate) source: Source,
    /// Seconds since 1970.
    pub(crate) created: i64,
    pub(crate) changed: i64,
    #[serde(default)]
    pub(crate) pinned: bool,
}
