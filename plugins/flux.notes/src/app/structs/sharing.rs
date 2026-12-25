use flux_plugin_api::agent::OpenChat;

use crate::model::vault::Note;

/// A note on its way to a chat's field.
pub(crate) struct Sharing {
    pub(crate) note: Note,
    /// The chats open in the window.
    pub(crate) chats: Vec<OpenChat>,
    /// The one chosen; none — a new chat.
    pub(crate) chat: Option<usize>,
    pub(crate) failed: bool,
}
