//! A request that failed, as a window says it in the middle of its room: what happened in a few
//! words, and what to do about it.

use crate::client::ClientError;
use crate::i18n::{tr, trf};

/// What happened, and what to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    pub title: String,
    pub hint: String,
}

impl Trouble {
    pub fn new(title: &str, hint: &str) -> Self {
        Trouble {
            title: title.to_string(),
            hint: hint.to_string(),
        }
    }

    pub fn of(error: &ClientError) -> Self {
        let again = tr("Try again in a minute.");
        match error {
            ClientError::Status(status, words) => Trouble::new(
                &trf("Tracker answered {0}", &[status]),
                match words.is_empty() {
                    true => &again,
                    false => words,
                },
            ),
            ClientError::Offline(words) => Trouble::new(&tr("No connection to Tracker"), words),
            ClientError::TooMany => Trouble::new(
                &tr("Too many requests to Tracker"),
                &tr("Try again in a moment."),
            ),
            ClientError::Unauthorized => Trouble::new(
                &tr("Yandex didn't accept the sign-in"),
                &tr("Sign in again to keep Tracker working."),
            ),
            ClientError::Forbidden(words) if words.is_empty() => Trouble::new(
                &tr("No access"),
                &tr("Check the organization in the plugin's settings."),
            ),
            ClientError::Forbidden(words) => Trouble::new(&tr("No access"), words),
            ClientError::BadRequest(words) if !words.is_empty() => {
                Trouble::new(&tr("Tracker didn't take the request"), words)
            }
            ClientError::NotFound => Trouble::new(
                &tr("Not found"),
                &tr("Tracker has nothing at this address."),
            ),
            error => Trouble::new(&error.message(), &again),
        }
    }
}
