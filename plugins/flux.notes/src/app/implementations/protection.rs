//! The password, the lock's time, the recovery code: the menu at the window's foot and its dialogs.

use flux_plugin_api::picker::{Picker, item};
use flux_plugin_api::{UiEvent, system, tr};

use crate::app::implementations::gates::device_key;
use crate::app::{CodeChange, Dialog, Notes, PasswordChange, Screen, WINDOW};
use crate::model::crypto::Kdf;
use crate::model::vault::{KeyFile, VaultError, VaultState};
use crate::services::preferences::{self, AUTO_LOCKS};

const NOT_WRITTEN: &str = "It couldn't be saved. Everything stays as it was.";

impl Notes {
    pub(in crate::app) fn open_guard_menu(&mut self) {
        let Screen::Open(session) = &self.screen else {
            return;
        };
        let mut menu = Picker::menu();
        if session.password {
            menu = menu.item(item("lock", &tr("Lock Now")).icon("lock"));
            let chosen = preferences::auto_lock();
            let names = [
                "After 5 minutes",
                "After 15 minutes",
                "After an hour",
                "By hand only",
            ];
            menu = menu.items(AUTO_LOCKS.iter().zip(names).map(|(minutes, name)| {
                let choice = item(&format!("auto-{minutes}"), &tr(name));
                let choice = choice.group(&tr("Lock by itself"));
                match *minutes == chosen {
                    true => choice.icon("check"),
                    false => choice.icon("clock"),
                }
            }));
        }
        let key = |key: &str, name: &str, icon: &str| {
            item(key, &tr(name)).icon(icon).group(&tr("Protection"))
        };
        menu = match session.password {
            true => menu
                .item(key("change", "Change the Password…", "pencil"))
                .item(key("remove", "Remove the Password…", "close")),
            false => menu.item(key("set", "Set a Password…", "lock")),
        };
        menu = menu.item(key("code", "New Recovery Code…", "refresh"));
        self.menu = Some(menu.under(WINDOW, "guard").open());
    }

    pub(in crate::app) fn on_menu(&mut self, choice: &str) {
        self.touched = system::now();
        match choice {
            "lock" => self.lock_or_set_password(),
            "set" => self.open_dialog(Dialog::Password(PasswordChange::Set)),
            "change" => self.open_dialog(Dialog::Password(PasswordChange::Change)),
            "remove" => self.open_dialog(Dialog::Password(PasswordChange::Remove)),
            "code" => self.new_code(),
            _ => {
                if let Some(minutes) = choice.strip_prefix("auto-") {
                    preferences::set_auto_lock(minutes);
                }
            }
        }
    }

    pub(in crate::app) fn on_password_dialog(&mut self, element: &str, event: &UiEvent) {
        let Some(Dialog::Password(change)) = self.dialog else {
            return;
        };
        let next = match (element, change) {
            ("current", PasswordChange::Change) => Some("password"),
            ("password", _) => Some("again"),
            _ => None,
        };
        match (event, next) {
            (UiEvent::Submitted(_), Some(next)) => {
                let field = crate::ui::field(next, self.fresh);
                flux_plugin_api::view::focus(crate::app::PASSWORD, &field);
            }
            (UiEvent::Submitted(_), None) => self.change_password(change),
            (UiEvent::Clicked, _) if element == "save" => self.change_password(change),
            (UiEvent::Clicked, _) if element == "cancel" => self.close_dialog(),
            _ => {}
        }
    }

    fn change_password(&mut self, change: PasswordChange) {
        if self.busy {
            return;
        }
        let password = match change {
            PasswordChange::Remove => None,
            _ => match self.typed.new_password() {
                Ok(password) => Some(password),
                Err((error, field)) => return self.fail(error, field),
            },
        };
        self.work();
        let changed = self.changed_password(change, password.as_deref().map(String::as_str));
        self.busy = false;
        if let Err((error, field)) = changed {
            return self.fail(error, field);
        }
        if let Screen::Open(session) = &mut self.screen {
            session.password = password.is_some();
        }
        self.start_watch();
        self.close_dialog();
        self.render();
    }

    fn changed_password(
        &self,
        change: PasswordChange,
        password: Option<&str>,
    ) -> Result<(), (&'static str, &'static str)> {
        let not_written = |_| (NOT_WRITTEN, "password");
        let mut keys = self.keys().ok_or((NOT_WRITTEN, "password"))?;
        let device = device_key(&keys).map_err(|error| (error, "password"))?;
        if change != PasswordChange::Set {
            keys.unlock(&device, Some(&self.typed.current))
                .map_err(|_| ("The current password doesn't fit.", "current"))?;
        }
        let Screen::Open(session) = &self.screen else {
            return Err((NOT_WRITTEN, "password"));
        };
        keys.protect(session.open.main(), &device, password, Kdf::NEW)
            .map_err(not_written)?;
        self.vault.write_keys(&keys).map_err(not_written)
    }

    /// The key file of the vault that is open, as it is now.
    fn keys(&self) -> Option<KeyFile> {
        let Screen::Open(session) = &self.screen else {
            return None;
        };
        match self.vault.state() {
            Ok(VaultState::Ready(keys)) if keys.vault() == session.open.name() => Some(keys),
            _ => None,
        }
    }

    fn new_code(&mut self) {
        let Some(before) = self.keys() else {
            return self.reload();
        };
        let Screen::Open(session) = &self.screen else {
            return;
        };
        let mut after = before.clone();
        if let Ok(code) = after.renew_code(session.open.main(), Kdf::NEW) {
            self.open_dialog(Dialog::Code(Box::new(CodeChange {
                code,
                before,
                after,
            })));
        }
    }

    pub(in crate::app) fn on_code_dialog(&mut self, element: &str, event: &UiEvent) {
        let Some(Dialog::Code(change)) = &self.dialog else {
            return;
        };
        match (element, event) {
            ("copy", UiEvent::Clicked) => system::copy_text(&change.code),
            ("cancel", UiEvent::Clicked) => self.close_dialog(),
            ("replace", UiEvent::Clicked) => {
                // Another window has changed the protection since: its change isn't undone.
                let written = match self.keys().as_ref() == Some(&change.before) {
                    true => self.vault.write_keys(&change.after),
                    false => Err(VaultError::Changed),
                };
                match written {
                    Ok(()) => self.close_dialog(),
                    Err(_) => self.fail(NOT_WRITTEN, ""),
                }
            }
            _ => {}
        }
    }
}
