//! The notes in a window: what is open, what is typed, what waits for an answer.

/// The enums, one per file.
mod enums {
    pub(super) mod ask;
    pub(super) mod dialog;
    pub(super) mod page;
    pub(super) mod password_change;
    pub(super) mod save_state;
    pub(super) mod screen;
}
/// The structs, one per file.
mod structs {
    pub(super) mod code_change;
    pub(super) mod editor;
    pub(super) mod notes;
    pub(super) mod offer;
    pub(super) mod session;
    pub(super) mod sharing;
    pub(super) mod typed;
}
/// The code: the window's events, and its parts by what they are for.
mod implementations {
    mod editor;
    mod gates;
    mod locking;
    mod notes;
    mod offers;
    mod protection;
    mod session;
    mod sharing;
    mod typed;
    mod writing;
}

pub(crate) use enums::dialog::Dialog;
pub(crate) use enums::page::Page;
pub(crate) use enums::password_change::PasswordChange;
pub(crate) use enums::save_state::SaveState;
pub(crate) use enums::screen::Screen;
pub(crate) use structs::editor::Editor;
pub(crate) use structs::notes::Notes;
pub(crate) use structs::session::Session;
pub(crate) use structs::sharing::Sharing;

use enums::ask::Ask;
use structs::code_change::CodeChange;
use structs::offer::Offer;
use structs::typed::Typed;

/// The window with the notes.
pub(crate) const WINDOW: &str = "notes";

/// The dialogs over it.
pub(crate) const PASSWORD: &str = "password";
pub(crate) const CODE: &str = "code";
pub(crate) const SEND: &str = "send";
