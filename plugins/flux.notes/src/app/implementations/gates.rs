//! Before the notes: setting them up, the password, the recovery code, what can go wrong.

use flux_plugin_api::dialog::Ask as Question;
use flux_plugin_api::{UiEvent, system, tr};

use crate::app::{Ask, Notes, Screen, Session, Typed, WINDOW};
use crate::model::crypto::{Kdf, SecretKey};
use crate::model::vault::{KeyFile, NewVault, VaultError, VaultState};
use crate::services::{device_keys, shared_lock};
use crate::ui;

const CANT_WRITE: &str = "The disk doesn't let the notes be written. Try again.";

const NO_SECRETS: &str = "Flux couldn't keep the key. Try again.";

impl Notes {
    /// What there is on the disk now: another window may have changed it.
    pub(in crate::app) fn look_again(&mut self) {
        if matches!(self.screen, Screen::Open(_)) {
            return self.reload();
        }
        if !matches!(self.screen, Screen::Code { .. }) {
            self.look_at_disk();
        }
    }

    pub(in crate::app) fn look_at_disk(&mut self) {
        self.screen = match self.vault.state() {
            Ok(VaultState::Missing) => Screen::Setup { password: false },
            Ok(VaultState::Damaged) => Screen::Damaged,
            Ok(VaultState::Newer) => Screen::Newer,
            Err(_) => Screen::NoDisk,
            Ok(VaultState::Ready(keys)) => match device_keys::get(keys.vault()) {
                None if !device_keys::available() => Screen::NoSecrets,
                None => lost(&keys),
                Some(_) if keys.has_password() => Screen::Locked,
                Some(device) => match keys.unlock(&device, None) {
                    Ok(main) => return self.enter(&keys, main),
                    Err(_) => lost(&keys),
                },
            },
        };
    }

    /// The key is in hand: the notes open, what waited for them is done.
    fn enter(&mut self, keys: &KeyFile, main: SecretKey) {
        self.fresh += 1;
        let open = self.vault.opened(keys, main);
        self.typed = Typed::default();
        self.error = None;
        self.screen = match Session::new(open, keys.has_password(), self.fresh) {
            Ok(session) => Screen::Open(session),
            Err(_) => Screen::NoDisk,
        };
        self.mark = shared_lock::mark();
        self.touched = system::now();
        self.start_watch();
        self.write_waiting();
    }

    pub(in crate::app) fn on_gate(&mut self, element: &str, event: &UiEvent) {
        let pressed = matches!(event, UiEvent::Clicked | UiEvent::Submitted(_));
        match (&mut self.screen, element, event) {
            (Screen::Setup { password }, "way-key", UiEvent::Clicked) => {
                *password = false;
                self.error = None;
                self.render();
            }
            (Screen::Setup { password }, "way-password", UiEvent::Clicked) => {
                *password = true;
                self.render();
                self.focus_first();
            }
            (Screen::Setup { password: true }, "password", UiEvent::Submitted(_)) => {
                self.focus("again");
            }
            (Screen::Setup { .. }, "continue" | "again", _) if pressed => self.set_up(),
            (Screen::Code { new, .. }, "copy", UiEvent::Clicked) => system::copy_text(new.code()),
            (Screen::Code { kept, .. }, "kept", UiEvent::Toggled(on)) => {
                *kept = *on;
                self.render();
            }
            (Screen::Code { kept: true, .. }, "begin", UiEvent::Clicked) => self.begin(),
            (Screen::Locked, "unlock" | "password", _) if pressed => self.unlock(),
            (Screen::Locked, "forgot", UiEvent::Clicked) => self.go(Screen::Forgot),
            (Screen::Forgot, "back", UiEvent::Clicked) => self.go(Screen::Locked),
            (Screen::Forgot | Screen::Lost { password: true }, "code", UiEvent::Submitted(_)) => {
                self.focus("password");
            }
            (Screen::Forgot | Screen::Lost { .. }, "password", UiEvent::Submitted(_)) => {
                self.focus("again");
            }
            (Screen::Forgot | Screen::Lost { .. }, "recover" | "again" | "code", _) if pressed => {
                self.recover();
            }
            (screen @ (Screen::Lost { .. } | Screen::Damaged), "start-over", UiEvent::Clicked) => {
                let text = match screen {
                    // The code opens nothing without the key file.
                    Screen::Damaged => {
                        "Flux will make an empty storage. The old notes stay on the disk, encrypted."
                    }
                    _ => {
                        "Flux will make an empty storage. The old notes stay on the disk, encrypted: the recovery code opens them."
                    }
                };
                let question = Question::warning(&tr("Start over?"))
                    .message(&tr(text))
                    .danger(&tr("Start Over"))
                    .cancel(&tr("Cancel"));
                self.asked = Some((question.send(), Ask::StartOver));
            }
            (_, "retry", UiEvent::Clicked) => {
                self.look_at_disk();
                self.render();
                self.focus_first();
            }
            (_, "settings", UiEvent::Clicked) => system::open_settings(),
            _ => {}
        }
    }

    fn go(&mut self, screen: Screen) {
        self.typed = Typed::default();
        self.error = None;
        self.fresh += 1;
        self.screen = screen;
        self.render();
        self.focus_first();
    }

    fn focus(&self, field: &str) {
        flux_plugin_api::view::focus(WINDOW, &ui::field(field, self.fresh));
    }

    pub(in crate::app) fn fail(&mut self, error: &'static str, field: &str) {
        self.busy = false;
        self.error = Some(error);
        match &self.dialog {
            Some(dialog) => {
                self.render_dialog();
                flux_plugin_api::view::focus(ui::window_of(dialog), &ui::field(field, self.fresh));
            }
            None => {
                self.render();
                self.focus(field);
            }
        }
    }

    /// Keys take a moment to make: the button says so meanwhile.
    pub(in crate::app) fn work(&mut self) {
        self.error = None;
        self.busy = true;
        match self.dialog {
            Some(_) => self.render_dialog(),
            None => self.render(),
        }
    }

    fn set_up(&mut self) {
        let password = match &self.screen {
            Screen::Setup { password: true } => match self.typed.new_password() {
                Ok(password) => Some(password),
                Err((error, field)) => return self.fail(error, field),
            },
            _ => None,
        };
        self.work();
        let made = NewVault::new(password.as_deref().map(String::as_str), Kdf::NEW);
        self.busy = false;
        match made {
            Ok(new) => self.go(Screen::Code { new, kept: false }),
            Err(_) => self.fail("The keys couldn't be made. Try again.", "password"),
        }
    }

    /// The code is kept: the vault goes to the disk, its device key to the secrets first.
    fn begin(&mut self) {
        let Screen::Code { new, .. } = &self.screen else {
            return;
        };
        let keys = new.keys().clone();
        if !device_keys::set(keys.vault(), new.device()) {
            return self.fail(NO_SECRETS, "");
        }
        match self.vault.create(new) {
            Ok(open) => {
                let main = open.main().clone();
                self.set_aside = None;
                self.enter(&keys, main);
            }
            // Another window was first: its vault stays.
            Err(VaultError::Exists) => self.look_at_disk(),
            Err(_) => return self.fail(CANT_WRITE, ""),
        }
        self.render();
        self.focus_first();
    }

    fn unlock(&mut self) {
        if self.busy {
            return;
        }
        if self.typed.password.is_empty() {
            return self.fail("Enter the password.", "password");
        }
        self.work();
        // As it is now: another window may have changed the password.
        let keys = match self.vault.state() {
            Ok(VaultState::Ready(keys)) => keys,
            _ => {
                self.busy = false;
                self.look_at_disk();
                return self.render();
            }
        };
        let device = device_keys::get(keys.vault());
        let main = device.map(|device| keys.unlock(&device, Some(&self.typed.password)));
        self.busy = false;
        match main {
            Some(Ok(main)) => self.enter(&keys, main),
            Some(Err(VaultError::WrongSecret)) => {
                return self.fail("Wrong password.", "password");
            }
            _ => self.look_at_disk(),
        }
        self.render();
        self.focus_first();
    }

    /// The recovery code: a new device key when there is none, a new password where there was one.
    fn recover(&mut self) {
        if self.busy {
            return;
        }
        let password = match self.screen {
            Screen::Forgot | Screen::Lost { password: true } => {
                if self.typed.code.trim().is_empty() {
                    return self.fail("Enter the recovery code.", "code");
                }
                match self.typed.new_password() {
                    Ok(password) => Some(password),
                    Err((error, field)) => return self.fail(error, field),
                }
            }
            _ => None,
        };
        self.work();
        let recovered = self.recovered(password.as_deref().map(String::as_str));
        self.busy = false;
        match recovered {
            Ok((keys, main)) => self.enter(&keys, main),
            Err(error) => return self.fail(error, "code"),
        }
        self.render();
        self.focus_first();
    }

    fn recovered(&self, password: Option<&str>) -> Result<(KeyFile, SecretKey), &'static str> {
        let Ok(VaultState::Ready(mut keys)) = self.vault.state() else {
            return Err(CANT_WRITE);
        };
        let main = keys
            .recover(&self.typed.code)
            .map_err(|_| "The code doesn't fit. Check the letters and the digits.")?;
        let device = device_key(&keys)?;
        keys.protect(&main, &device, password, Kdf::NEW)
            .and_then(|()| self.vault.write_keys(&keys))
            .map_err(|_| CANT_WRITE)?;
        Ok((keys, main))
    }

    pub(in crate::app) fn start_over(&mut self) {
        let day = system::local_time(system::now()).date();
        match self.vault.set_aside(&day) {
            Ok(folder) => {
                self.set_aside = Some(folder);
                self.look_at_disk();
            }
            Err(VaultError::Replaced) => self.look_at_disk(),
            Err(_) => return self.fail(CANT_WRITE, "code"),
        }
        self.typed = Typed::default();
        self.error = None;
        self.fresh += 1;
        self.render();
    }
}

fn lost(keys: &KeyFile) -> Screen {
    Screen::Lost {
        password: keys.has_password(),
    }
}

/// The vault's device key; a new one, kept already, when there is none.
pub(in crate::app) fn device_key(keys: &KeyFile) -> Result<SecretKey, &'static str> {
    if let Some(device) = device_keys::get(keys.vault()) {
        return Ok(device);
    }
    let device = SecretKey::random().map_err(|_| NO_SECRETS)?;
    match device_keys::set(keys.vault(), &device) {
        true => Ok(device),
        false => Err(NO_SECRETS),
    }
}
