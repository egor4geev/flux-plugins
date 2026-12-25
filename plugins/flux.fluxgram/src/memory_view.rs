//! The Agent Memory dialog (`chat-memory`): inspects, adds, deletes, and clears the encrypted
//! long-term notes an agent remembers for a chat.

use flux_plugin_api::UiEvent;
use flux_plugin_api::dialog::Ask;
use flux_plugin_api::host::ui::{self, Style, View};
use flux_plugin_api::view::*;
use flux_plugin_api::{service, tr};

use crate::memory::{DIALOG, MemoryAsk, MemoryItem, MemoryView};
use crate::model::{ChatKey, Request};

const ADD_FIELD: &str = "memory-add-field";
const ADD_BTN: &str = "memory-add-btn";
const CLEAR_BTN: &str = "memory-clear-btn";
/// Deletes a note: `memory-delete/<key>`.
const DELETE: &str = "memory-delete/";

/// Window-side controller for the Agent Memory dialog.
#[derive(Default)]
pub struct MemoryDialog {
    open: bool,
    data: Option<MemoryView>,
    draft: String,
    view: Option<(View, Vec<Style>)>,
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
        let title = match data.title.as_str() {
            "" => String::new(),
            chat => format!("{} · {chat}", tr("Agent Memory")),
        };
        ui::set_title(DIALOG, &title);
        self.data = Some(data);
        self.render();
    }

    pub fn shown(&mut self, open: bool) {
        self.open = open;
        if !open {
            ui::set_title(DIALOG, "");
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
            (element, UiEvent::Clicked) => {
                if let (Some(item), Some(data)) = (element.strip_prefix(DELETE), &self.data) {
                    let _ = service::send_json(&Request::Memory(MemoryAsk::Remove {
                        key: data.key.clone(),
                        item_key: item.to_string(),
                    }));
                }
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
        let Some(data) = &self.data else {
            let loading = note("memory-loading", &tr("Loading…"));
            return self.put(column("memory-root", [loading]));
        };
        let mut children: Vec<Element> = Vec::new();
        if !data.enabled {
            let words = tr(
                "Disabled in Settings → FluxGram → Experimental. Agents can't read or update this memory until enabled.",
            );
            let words = [span(&words).tone(Tone::Warning)];
            children.push(text("memory-disabled", words).look(Look::Note).icon("info"));
        }
        if data.locked {
            children.push(label(
                "memory-locked",
                &tr("Hidden chats are locked — enter your hidden-chats phrase in FluxGram first."),
            ));
        } else {
            children.push(match data.items.is_empty() {
                true => label(
                    "memory-empty",
                    &tr("The agent remembers nothing about this chat yet."),
                ),
                false => group("memory-notes", data.items.iter().map(memory_row)),
            });
            children.push(row(
                "memory-add-row",
                [
                    text_field(ADD_FIELD, &self.draft, Some(&tr("Add a note…"))),
                    button(ADD_BTN, &tr("Add"))
                        .primary()
                        .enabled(!self.draft.trim().is_empty())
                        .into(),
                ],
            ));
        }
        let cipher = match data.hidden {
            true => tr("Encrypted with your hidden-chats phrase"),
            false => tr("Encrypted with a local key"),
        };
        let mut foot = vec![
            note("memory-cipher", &cipher).icon("lock"),
            spacer("memory-footer-gap"),
        ];
        if !data.locked && !data.items.is_empty() {
            let clear = button(CLEAR_BTN, &tr("Clear Memory")).look(Look::Danger);
            foot.push(clear.into());
        }
        children.push(footer("memory-footer", foot));
        self.put(column("memory-root", children));
    }

    fn put(&mut self, root: Element) {
        let view = root.into_styled_view();
        if self.view.as_ref() == Some(&view) {
            return;
        }
        ui::set_styled_view(DIALOG, &view.0, &view.1);
        self.view = Some(view);
    }
}

/// A note, whole, when it was made, and the button that deletes it.
fn memory_row(item: &MemoryItem) -> Element {
    let id = |part: &str| format!("memory-{part}/{}", item.key);
    let date = item.date.as_ref().map(|date| note(&id("date"), date));
    let words = std::iter::once(label(&id("text"), &item.text)).chain(date);
    setting(
        &id("row"),
        [
            column(&id("words"), words),
            icon_button(
                &format!("{DELETE}{}", item.key),
                "trash",
                &tr("Delete Note"),
            ),
        ],
    )
}
