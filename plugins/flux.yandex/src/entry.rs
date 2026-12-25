//! The sign-in as the windows show it: instead of the list, the board or a task — who isn't signed
//! in is asked to, who is in the browser is told so, who has no organization chooses one. The
//! buttons are the same in every window; [`crate::Yandex`] hands them to the account
//! ([`crate::auth::Auth::press`]).

use flux_plugin_api::host::ui::{ButtonSpec, ElementKind, Tone};
use flux_plugin_api::view::*;

use crate::auth::Entry;
use crate::i18n::{tr, trf};

/// The buttons.
pub const SIGN_IN: &str = "entry-sign-in";
pub const OTHER_WAYS: &str = "entry-other-ways";
pub const CANCEL: &str = "entry-cancel";
pub const ORGANIZATION: &str = "entry-organization";

/// The width of the words in the middle of a window.
const WIDTH: u32 = 300;
const ICON: &str = "icons/board.svg";

/// What stands in place of the window's content; none — signed in, there is something to show.
/// `purpose` — what the window needs the sign-in for, its title ("Not signed in" without one).
pub fn view(entry: &Entry, purpose: Option<&str>) -> Option<Element> {
    let shown = match entry {
        Entry::Ready => return None,
        Entry::Out(trouble) => {
            let mut parts = vec![title(
                "entry-title",
                &purpose.map_or_else(|| tr("Not signed in"), str::to_string),
            )];
            match trouble {
                Some(trouble) => parts.push(text(
                    "entry-trouble",
                    [span(trouble).tone(Tone::Error)],
                )),
                None => parts.push(note(
                    "entry-note",
                    &tr(
                        "Sign in with your Yandex ID: Flux finds your organization and checks the connection by itself.",
                    ),
                )),
            }
            parts.push(
                button(SIGN_IN, &tr("Sign In with Yandex…"))
                    .primary()
                    .into(),
            );
            parts.push(
                button(OTHER_WAYS, &tr("Other Ways…"))
                    .look(Look::Quiet)
                    .into(),
            );
            middle("entry", WIDTH, parts)
        }
        Entry::Browser => middle(
            "entry",
            WIDTH,
            [
                title("entry-title", &tr("Finish the sign-in in the browser")),
                note(
                    "entry-note",
                    &tr(
                        "Flux has opened Yandex's sign-in page: allow the access there, and the browser brings you back.",
                    ),
                ),
                progress("entry-progress", None),
                button(CANCEL, &tr("Cancel")).look(Look::Quiet).into(),
            ],
        ),
        Entry::NoOrganization => middle(
            "entry",
            WIDTH,
            [
                title("entry-title", &tr("No organization chosen")),
                note(
                    "entry-note",
                    &trf(
                        "Tracker works inside an organization of {0} or {1}.",
                        &[&tr("Yandex 360"), &"Yandex Cloud"],
                    ),
                ),
                button(ORGANIZATION, &tr("Choose…")).primary().into(),
            ],
        ),
    };
    Some(shown.icon(ICON))
}

/// The state of a list or a board in the middle of its room: an icon, words, what to do.
pub fn state(icon: &str, words: &str, hint: &str, action: Option<Button>) -> Element {
    let mut parts = vec![title("state-title", words)];
    if !hint.is_empty() {
        parts.push(note("state-note", hint));
    }
    parts.extend(action.map(Element::from));
    middle("state", WIDTH, parts).icon(icon)
}

/// An icon button that turns while the window is being read.
pub fn refresh_button(id: &str, tooltip: &str, busy: bool) -> Element {
    Element::raw(
        id,
        ElementKind::Button(ButtonSpec {
            label: None,
            icon: Some("refresh".to_string()),
            tooltip: Some(tooltip.to_string()),
            primary: false,
            enabled: true,
            busy,
            badge: None,
        }),
    )
}
