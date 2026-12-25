//! The lock: by hand, in the other windows, after a while without a touch.

use std::time::Duration;

use flux_plugin_api::host::ui as host;
use flux_plugin_api::{system, timers};

use crate::app::{Dialog, Notes, Page, PasswordChange, Screen, WINDOW};
use crate::services::{preferences, shared_lock};

/// How often the watch looks at the clock.
const LOOK: Duration = Duration::from_secs(5);

impl Notes {
    /// The notes with a password are open: the watch begins.
    pub(in crate::app) fn start_watch(&mut self) {
        self.stop_watch();
        if matches!(&self.screen, Screen::Open(session) if session.password) {
            self.watch = Some(timers::every(LOOK));
        }
    }

    fn stop_watch(&mut self) {
        if let Some(watch) = self.watch.take() {
            timers::cancel(watch);
        }
    }

    pub(in crate::app) fn watch_lock(&mut self) {
        let idle = system::now() - self.touched;
        let late = preferences::auto_lock_seconds().is_some_and(|most| idle >= most);
        if late || shared_lock::mark() != self.mark {
            self.lock();
        }
    }

    /// ⌘L, the command, the menu. Without a password there is nothing to lock with: it is set first.
    pub(in crate::app) fn lock_or_set_password(&mut self) {
        match &self.screen {
            Screen::Open(session) if session.password => {
                if self.lock() {
                    shared_lock::tell();
                }
            }
            Screen::Open(_) => {
                if !self.visible {
                    host::show(WINDOW);
                }
                self.open_dialog(Dialog::Password(PasswordChange::Set));
            }
            Screen::Closed => {
                // This window hasn't opened them; another one may have.
                shared_lock::tell();
                host::show(WINDOW);
            }
            _ => host::show(WINDOW),
        }
    }

    /// The key and the notes leave the memory, the window shows none of them. False — a text that
    /// couldn't be written is still there, and stays until it is.
    pub(in crate::app) fn lock(&mut self) -> bool {
        self.write_now();
        if let Screen::Open(session) = &self.screen
            && let Page::Note(editor) = &session.page
            && editor.unsaved()
        {
            self.render();
            return false;
        }
        self.stop_watch();
        self.close_dialog();
        self.screen = Screen::Locked;
        self.asked = None;
        self.fresh += 1;
        self.render();
        if self.visible {
            self.focus_first();
        }
        true
    }
}
