use std::collections::HashMap;

use crate::app::{Ask, Dialog, Offer, Screen, Typed};
use crate::model::vault::Vault;

/// The plugin in a window.
pub(crate) struct Notes {
    pub(in crate::app) vault: Vault,
    pub(crate) screen: Screen,
    pub(in crate::app) dialog: Option<Dialog>,
    /// Passwords and codes being typed.
    pub(in crate::app) typed: Typed,
    /// What is wrong with what was typed, in English: the view translates it.
    pub(crate) error: Option<&'static str>,
    /// Keys are being made.
    pub(crate) busy: bool,
    /// The folder the old notes were put aside in.
    pub(crate) set_aside: Option<String>,
    pub(in crate::app) visible: bool,
    /// Agents' suggestions with a card in a chat, by the call.
    pub(in crate::app) offers: HashMap<u64, Offer>,
    /// Suggestions the person took while the notes were closed.
    pub(crate) waiting: Vec<Offer>,
    /// Suggestions being edited, by the form.
    pub(in crate::app) forms: HashMap<u64, Offer>,
    pub(in crate::app) asked: Option<(u64, Ask)>,
    /// The open menu: of the protection, of the chats.
    pub(in crate::app) menu: Option<u64>,
    /// Looks whether it is time to lock.
    pub(in crate::app) watch: Option<u64>,
    /// When the notes were touched last, in seconds since 1970.
    pub(in crate::app) touched: i64,
    /// The other windows' lock as the notes opened.
    pub(in crate::app) mark: Vec<u8>,
    /// Numbers the fields and lists that begin afresh.
    pub(crate) fresh: u32,
}
