//! A note an agent suggests: a card in its chat, and nothing is written until the person says so.
//! The agent hears "saved" or "declined", and no more.

use std::collections::hash_map::Entry;

use flux_plugin_api::dialog::{Form, Values};
use flux_plugin_api::host::ui as host;
use flux_plugin_api::tools::{self, ConfirmChoice, Confirmation, ToolCall, ToolOutput};
use flux_plugin_api::{agent, system, tr};
use serde::Deserialize;

use crate::app::{Notes, Offer, Screen, WINDOW};
use crate::model::vault::{Note, Source};
use crate::services::preferences;

/// What an agent sends.
#[derive(Deserialize)]
struct Suggestion {
    #[serde(default)]
    title: String,
    text: String,
}

impl Notes {
    pub(in crate::app) fn tool_called(&mut self, call: &ToolCall) {
        let Ok(suggestion) = call.parse::<Suggestion>() else {
            return tools::respond(call.id, ToolOutput::error("The note needs a `text`."));
        };
        if suggestion.text.trim().is_empty() {
            return tools::respond(call.id, ToolOutput::error("The note's `text` is empty."));
        }
        if !preferences::suggestions() {
            return decline(call.id);
        }
        self.offer(
            Offer {
                call: call.id,
                title: suggestion.title.trim().to_string(),
                text: suggestion.text.trim().to_string(),
                edit: false,
            },
            false,
        );
    }

    /// The card in the chat; `failed` — the note couldn't be written.
    fn offer(&mut self, offer: Offer, failed: bool) {
        let hint = match failed {
            true => "It couldn't be saved. The text is still here.",
            false => "Notes always wait for your decision.",
        };
        let card = Confirmation::new(
            &tr("A note for the private notes"),
            &offer.text,
            &tr("Save"),
            &tr("Skip"),
        )
        .edit(&tr("Edit"))
        .hint(&tr(hint));
        let card = match offer.title.is_empty() {
            true => card,
            false => card.subtitle(&offer.title),
        };
        // A call that is gone takes its suggestion with it.
        if tools::confirm(offer.call, &card).is_ok() {
            self.offers.insert(offer.call, offer.clone());
        }
    }

    pub(in crate::app) fn tool_confirmed(&mut self, call: u64, choice: ConfirmChoice) {
        // A choice that comes twice doesn't make a second note.
        let Entry::Occupied(offer) = self.offers.entry(call) else {
            return;
        };
        let mut offer = offer.remove();
        match choice {
            ConfirmChoice::Rejected => decline(call),
            ConfirmChoice::Confirmed | ConfirmChoice::Edit => {
                offer.edit = choice == ConfirmChoice::Edit;
                self.take(offer);
            }
        }
    }

    /// The person takes the suggestion: at once, or when the notes are open.
    fn take(&mut self, offer: Offer) {
        self.waiting.push(offer);
        match &self.screen {
            Screen::Open(_) => self.write_waiting(),
            _ => {
                self.look_again();
                if !self.waiting.is_empty() {
                    self.render();
                    host::show(WINDOW);
                }
            }
        }
    }

    /// The notes are open: what waited for them is written, or edited first.
    pub(in crate::app) fn write_waiting(&mut self) {
        if !matches!(self.screen, Screen::Open(_)) || self.waiting.is_empty() {
            return;
        }
        // The notes were opened for the suggestion: the chat is what the person came from.
        if self.visible {
            host::hide(WINDOW);
        }
        for offer in std::mem::take(&mut self.waiting) {
            match offer.edit {
                true => self.edit_offer(&offer, false),
                false => self.write_offer(&offer),
            }
        }
    }

    fn write_offer(&mut self, offer: &Offer) {
        let Screen::Open(session) = &mut self.screen else {
            return;
        };
        let mut note = Note::default();
        (note.title, note.text) = (offer.title.clone(), offer.text.clone());
        note.source = Source::Agent;
        note.created = system::now();
        note.changed = note.created;
        match session.open.add(&note) {
            Ok(entry) => {
                session.put(entry);
                let said = ToolOutput::text("Saved.").summary(&tr("Saved to the private notes"));
                tools::respond(offer.call, said);
                self.render();
            }
            Err(_) => self.offer(offer.clone(), true),
        }
    }

    fn edit_offer(&mut self, offer: &Offer, empty: bool) {
        let form = Form::new(&tr("Save to the Private Notes"), &tr("Save"))
            .text("title", &tr("Title"), &offer.title)
            .placeholder(&tr("Untitled"))
            .multiline("text", &tr("Note"), &offer.text)
            .note(
                "where",
                &tr("The note stays on this computer. It doesn't go back to the chat."),
            );
        let form = match empty {
            true => form.error(&tr("Write something in the note.")),
            false => form,
        };
        self.forms.insert(form.send(), offer.clone());
    }

    pub(in crate::app) fn offer_edited(&mut self, form: u64, values: Option<Values>) {
        let Some(mut offer) = self.forms.remove(&form) else {
            return;
        };
        // Not now: the card is in the chat again.
        let Some(values) = values else {
            offer.edit = false;
            return self.offer(offer, false);
        };
        offer.title = values.text("title");
        offer.text = values.text("text");
        if offer.text.is_empty() {
            return self.edit_offer(&offer, true);
        }
        offer.edit = false;
        self.take(offer);
    }

    /// The window was closed without opening the notes: the cards are in the chats again.
    pub(in crate::app) fn return_offers(&mut self) {
        for offer in std::mem::take(&mut self.waiting) {
            self.offer(offer, false);
        }
    }

    /// The agents' menu: a request for a suggestion in the chat's field, for the person to send.
    pub(in crate::app) fn ask_for_a_suggestion(&mut self, session: &str) {
        let request = tr(
            "Suggest a note for my private notes: a short title and what is worth keeping from this chat.",
        );
        agent::add_to_draft(session, &request).ok();
    }
}

fn decline(call: u64) {
    let said = ToolOutput::text("Declined: the user didn't save the note. Don't suggest it again.");
    tools::respond(call, said.summary(&tr("The note wasn't saved")));
}
