//! The state as views.

mod dialogs;
mod gates;
mod notebook;
mod parts;

pub(crate) use dialogs::{render_dialog, window_of};
pub(crate) use parts::{field, is_field_of, name, name_of};

use flux_plugin_api::host::ui::{Style, View};
use flux_plugin_api::view::{Element, label, set_view};

use crate::app::{Notes, Page, SaveState, Screen, WINDOW};

/// The window as the state says.
pub(crate) fn render(notes: &Notes) {
    let view = match &notes.screen {
        // Out of sight, and nothing is known yet.
        Screen::Closed => return clear(WINDOW),
        Screen::Open(session) => notebook::notebook(session),
        _ => gates::gate(notes),
    };
    set_view_with_keys(WINDOW, view, &[("new", "cmd-n"), ("lock", "cmd-l")]);
}

/// Nothing of what was in the window stays in it.
pub(crate) fn clear(window: &str) {
    set_view(window, label("closed", ""));
}

/// The field the keyboard goes to when the screen comes.
pub(crate) fn first_field(notes: &Notes) -> Option<String> {
    let first = match &notes.screen {
        Screen::Open(session) => {
            return Some(match &session.page {
                // Where the writing goes on.
                Page::Note(editor) if editor.id.is_none() || editor.state == SaveState::Failed => {
                    field("title", editor.field)
                }
                _ => field("search", session.search),
            });
        }
        Screen::Setup { password: true } | Screen::Locked => "password",
        Screen::Forgot | Screen::Lost { .. } => "code",
        _ => return None,
    };
    Some(field(first, notes.fresh))
}

/// Sets the view, with shortcuts for buttons that are icons alone: the SDK has them for the ones with
/// a label.
fn set_view_with_keys(window: &str, root: Element, keys: &[(&str, &str)]) {
    let (view, mut styles): (View, Vec<Style>) = root.into_styled_view();
    for (button, keys) in keys {
        let Some(at) = view.elements.iter().position(|one| one.id == *button) else {
            continue;
        };
        let at = at as u32;
        match styles.iter_mut().find(|style| style.element == at) {
            Some(style) => style.keys = Some(keys.to_string()),
            None => styles.push(Style {
                element: at,
                look: None,
                icon: None,
                width: None,
                keys: Some(keys.to_string()),
            }),
        }
    }
    flux_plugin_api::host::ui::set_styled_view(window, &view, &styles);
}
