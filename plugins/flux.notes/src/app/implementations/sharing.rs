//! "To a Chat…": one note, the one that is open, goes to a chat's field. The person sends it.

use flux_plugin_api::host::ui as host;
use flux_plugin_api::{UiEvent, agent};
use zeroize::Zeroizing;

use crate::app::{Dialog, Notes, Sharing, WINDOW};
use crate::model::vault::Note;

impl Notes {
    pub(in crate::app) fn share(&mut self) {
        let Some(editor) = self.editor() else {
            return;
        };
        if editor.note.is_empty() {
            return;
        }
        let note = editor.note.clone();
        let chats = agent::open_chats();
        let chat = chats
            .iter()
            .position(|chat| chat.active)
            .or((!chats.is_empty()).then_some(0));
        self.open_dialog(Dialog::Send(Sharing {
            note,
            chats,
            chat,
            failed: false,
        }));
    }

    pub(in crate::app) fn on_send_dialog(&mut self, element: &str, event: &UiEvent) {
        // `chat:<its place>`, `chat:new`.
        if let (Some(at), UiEvent::Clicked) = (element.strip_prefix("chat:"), event) {
            return self.choose_chat(at.parse().ok());
        }
        match (element, event) {
            ("back", UiEvent::Clicked) => self.close_dialog(),
            ("add", UiEvent::Clicked) => self.add_to_chat(),
            _ => {}
        }
    }

    /// `None` — a chat that isn't there yet.
    fn choose_chat(&mut self, chat: Option<usize>) {
        if let Some(Dialog::Send(sharing)) = &mut self.dialog {
            sharing.chat = chat;
            sharing.failed = false;
            self.render_dialog();
        }
    }

    fn add_to_chat(&mut self) {
        let Some(Dialog::Send(sharing)) = &mut self.dialog else {
            return;
        };
        let text = message(&sharing.note);
        let chat = sharing.chat.and_then(|at| sharing.chats.get(at));
        let added = match chat {
            Some(chat) => agent::add_to_draft(&chat.id, &text).is_ok(),
            None => agent::session().prompt(&text).start().is_ok(),
        };
        if added {
            self.close_dialog();
            host::hide(WINDOW);
            return;
        }
        // The chat was closed meanwhile: the ones there are now.
        sharing.chats = agent::open_chats();
        sharing.chat = (!sharing.chats.is_empty()).then_some(0);
        sharing.failed = true;
        self.render_dialog();
    }
}

fn message(note: &Note) -> Zeroizing<String> {
    let (title, text) = (note.title.trim(), note.text.trim());
    Zeroizing::new(match (title, text) {
        ("", text) => text.to_string(),
        (title, "") => title.to_string(),
        (title, text) => format!("{title}\n\n{text}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_has_the_note_and_nothing_else() {
        let said = |title: &str, text: &str| {
            let mut note = Note::default();
            (note.title, note.text) = (title.into(), text.into());
            message(&note).to_string()
        };
        assert_eq!(said("Prism", "One\n"), "Prism\n\nOne");
        assert_eq!(said("", "One"), "One");
        assert_eq!(said("Prism", " "), "Prism");
    }
}
