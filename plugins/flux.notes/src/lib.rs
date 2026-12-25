//! Private notes for Flux (`flux.notes`): encrypted on this computer, written down by the person
//! alone — an agent may only suggest one.
//!
//! - [`model`] — the cipher, the files, what the list shows; without a window, tested anywhere.
//! - [`services`] — what is asked of Flux: the device's key among its secrets, the settings.
//! - [`app`] — the state of a window's instance and what the person does with it.
//! - [`ui`] — the state as views.
//!
//! No title, text, password, code or key goes to the log, a notification or an error's message.

mod app;
mod model;
mod services;
mod ui;

use flux_plugin_api::{CommandContext, Event, Plugin, register_plugin};

use app::Notes;

struct PrivateNotes(Notes);

impl Plugin for PrivateNotes {
    fn new() -> Self {
        Self(Notes::new())
    }

    fn deactivate(&mut self) {
        self.0.stop();
    }

    fn run_command(&mut self, command: &str, _: &CommandContext) {
        self.0.run_command(command);
    }

    fn on_event(&mut self, event: Event) {
        self.0.on_event(event);
    }
}

register_plugin!(PrivateNotes);
