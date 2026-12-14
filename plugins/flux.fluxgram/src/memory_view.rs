//! The Agent Memory dialog (`chat-memory`): inspects, adds, deletes, and clears the encrypted
//! long-term notes an agent remembers for a chat.

use flux_plugin_api::UiEvent;
use flux_plugin_api::dialog::Ask;
use flux_plugin_api::host::ui::{self, View};
use flux_plugin_api::view::*;
use flux_plugin_api::{service, tr};

use crate::memory::{DIALOG, MemoryAsk, MemoryView};
use crate::model::{ChatKey, Request};

const LIST: &str = "memory-list";
const ADD_FIELD: &str = "memory-add-field";
const ADD_BTN: &str = "memory-add-btn";
const CLEAR_BTN: &str = "memory-clear-btn";
const CLOSE_BTN: &str = "memory-close-btn";
const DELETE_ACTION: &str = "delete";

/// Window-side controller for the Agent Memory dialog.
#[derive(Default)]
pub struct MemoryDialog {
    open: bool,
    data: Option<MemoryView>,
    draft: String,
    view: Option<View>,
    clear_asked: Option<(u64, ChatKey)>,
}

impl MemoryDialog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests the chat's decrypted memory snapshot from the service and opens the dialog.
    pub fn open(&mut self, key: &ChatKey) {
        self.open = true;
        self.draft.clear();
        self.data = None;
        self.view = None;
        let _ = service::send_json(&Request::Memory(MemoryAsk::Open { key: key.clone() }));
        self.render();
        ui::show(DIALOG);
    }

    /// Updates the dialog with a fresh snapshot from the service.
    pub fn told(&mut self, data: MemoryView) {
        // Ignore stale updates if the user switched to another chat or closed the dialog.
        if !self.open {
            return;
        }
        if let Some(current) = &self.data
            && current.key != data.key
        {
            return;
        }
        self.data = Some(data);
        self.render();
    }

    pub fn shown(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.data = None;
            self.draft.clear();
            self.view = None;
        }
    }

    /// Closes the dialog if it currently displays a hidden chat (e.g. when hidden chats lock).
    pub fn close_if_hidden(&mut self) {
        if self.open && self.data.as_ref().is_some_and(|d| d.hidden) {
            ui::hide(DIALOG);
            self.shown(false);
        }
    }

    pub fn dialog_answered(&mut self, id: u64, answer: Option<u32>) -> bool {
        let Some((asked_id, key)) = self.clear_asked.take() else {
            return false;
        };
        if asked_id != id {
            self.clear_asked = Some((asked_id, key));
            return false;
        }
        if answer == Some(0) {
            let _ = service::send_json(&Request::Memory(MemoryAsk::Clear { key }));
        }
        true
    }

    pub fn ui(&mut self, element: &str, event: UiEvent) {
        match (element, event) {
            (ADD_FIELD, UiEvent::Changed(text)) => {
                self.draft = text;
                self.render();
            }
            (ADD_FIELD, UiEvent::Submitted(text)) => {
                self.draft = text;
                self.submit_draft();
            }
            (ADD_BTN, UiEvent::Clicked) => self.submit_draft(),
            (LIST, UiEvent::RowAction((item_key, action))) if action == DELETE_ACTION => {
                if let Some(data) = &self.data {
                    let _ = service::send_json(&Request::Memory(MemoryAsk::Remove {
                        key: data.key.clone(),
                        item_key,
                    }));
                }
            }
            (CLEAR_BTN, UiEvent::Clicked) => {
                if let Some(data) = &self.data
                    && !data.items.is_empty()
                {
                    let id = Ask::warning(&tr("Clear this chat's agent memory?"))
                        .message(&tr(
                            "All encrypted notes saved for this chat will be deleted.",
                        ))
                        .danger(&tr("Clear"))
                        .cancel(&tr("Cancel"))
                        .send();
                    self.clear_asked = Some((id, data.key.clone()));
                }
            }
            (CLOSE_BTN, UiEvent::Clicked) => {
                ui::hide(DIALOG);
                self.shown(false);
            }
            _ => {}
        }
    }

    fn submit_draft(&mut self) {
        let trimmed = self.draft.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Some(data) = &self.data {
            let _ = service::send_json(&Request::Memory(MemoryAsk::Add {
                key: data.key.clone(),
                text: trimmed,
            }));
            self.draft.clear();
            self.render();
        }
    }

    fn render(&mut self) {
        let mut children: Vec<Element> = Vec::new();
        let Some(data) = &self.data else {
            children.push(text(
                "memory-loading",
                [span(&tr("Loading…")).tone(Tone::Dim)],
            ));
            let view = column("memory-root", children).into_view();
            self.put(view);
            return;
        };

        if !data.title.is_empty() {
            children.push(text("memory-title", [span(&data.title).bold()]));
        }

        let cipher_note = if data.hidden {
            tr("Encrypted with your hidden-chats phrase.")
        } else {
            tr("Encrypted with a local key.")
        };
        children.push(text("memory-cipher", [span(&cipher_note).tone(Tone::Dim)]));

        if !data.enabled {
            children.push(text(
                "memory-disabled",
                [span(&tr(
                    "Disabled in Settings → FluxGram → Experimental. Agents can't read or update this memory until enabled.",
                ))
                .tone(Tone::Warning)],
            ));
        }

        if data.locked {
            children.push(text(
                "memory-locked",
                [span(&tr(
                    "Hidden chats are locked — enter your hidden-chats phrase in FluxGram first.",
                ))
                .tone(Tone::Dim)],
            ));
        } else {
            children.push(divider("memory-div-top"));
            if data.items.is_empty() {
                children.push(text(
                    "memory-empty",
                    [span(&tr("No remembered facts for this chat yet.")).tone(Tone::Dim)],
                ));
            } else {
                let mut tree = Tree::new().two_line();
                for item in &data.items {
                    let subtitle = match &item.date {
                        Some(date) => format!("{date} · {}", item.key),
                        None => item.key.clone(),
                    };
                    let row = RowSpec::new(&item.key, &item.text)
                        .icon("agents")
                        .subtitle(vec![span(&subtitle).tone(Tone::Dim)])
                        .action(DELETE_ACTION, Some(&tr("Delete")), Some("close"), false);
                    tree.add(row);
                }
                children.push(tree.into_element(LIST));
            }

            children.push(divider("memory-div-add"));
            children.push(row(
                "memory-add-row",
                [
                    text_field(ADD_FIELD, &self.draft, Some(&tr("Add a note…"))),
                    button(ADD_BTN, &tr("Add"))
                        .enabled(!self.draft.trim().is_empty())
                        .into(),
                ],
            ));
        }

        let mut footer: Vec<Element> = Vec::new();
        if !data.locked && !data.items.is_empty() {
            footer.push(button(CLEAR_BTN, &tr("Clear Memory")).into());
        }
        footer.push(spacer("memory-footer-gap"));
        footer.push(button(CLOSE_BTN, &tr("Close")).primary().into());
        children.push(row("memory-footer", footer));

        let view = column("memory-root", children).into_view();
        self.put(view);
    }

    fn put(&mut self, view: View) {
        if self.view.as_ref() == Some(&view) {
            return;
        }
        ui::set_view(DIALOG, &view);
        self.view = Some(view);
    }
}
