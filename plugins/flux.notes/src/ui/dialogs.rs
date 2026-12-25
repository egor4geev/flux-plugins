//! The dialogs over the notes: a password, a new recovery code, a note for a chat.

use flux_plugin_api::agents::{self, AgentInfo};
use flux_plugin_api::view::*;
use flux_plugin_api::{host, tr, trf};

use crate::app::{CODE, Dialog, Notes, PASSWORD, PasswordChange, SEND, Sharing};
use crate::model::list;
use crate::ui::gates::WITHOUT_PASSWORD;
use crate::ui::parts::{code, error, labelled, name, new_password, secret};

pub(crate) fn window_of(dialog: &Dialog) -> &'static str {
    match dialog {
        Dialog::Password(_) => PASSWORD,
        Dialog::Code(_) => CODE,
        Dialog::Send(_) => SEND,
    }
}

pub(crate) fn render_dialog(dialog: &Dialog, notes: &Notes) {
    let view = match dialog {
        Dialog::Password(change) => password(*change, notes),
        Dialog::Code(change) => new_code(&change.code, notes),
        Dialog::Send(sharing) => sending(sharing),
    };
    set_view(window_of(dialog), view);
}

fn password(change: PasswordChange, notes: &Notes) -> Element {
    let (title, about, save) = match change {
        PasswordChange::Set => ("Set a Password", WITHOUT_PASSWORD, "Set the Password"),
        PasswordChange::Change => (
            "Change the Password",
            "The recovery code stays the same.",
            "Change",
        ),
        PasswordChange::Remove => ("Remove the Password", WITHOUT_PASSWORD, "Remove"),
    };
    host::ui::set_title(PASSWORD, &tr(title));
    let mut parts = vec![note("about", &tr(about))];
    if change != PasswordChange::Set {
        parts.push(secret("current", "Current password", notes.fresh));
    }
    if change != PasswordChange::Remove {
        // One over another: a dialog is narrow.
        parts.extend(new_password("New password", notes.fresh));
    }
    parts.extend(notes.error.map(error));
    let save = button("save", &tr(save)).primary().busy(notes.busy);
    parts.push(footer(
        "foot",
        [
            spacer("foot-gap"),
            button("cancel", &tr("Cancel")).look(Look::Quiet).into(),
            save.into(),
        ],
    ));
    column("root", parts)
}

fn new_code(text: &str, notes: &Notes) -> Element {
    let about = "The old code will stop working. Keep the new one in a safe place: Flux won't show it again.";
    let mut parts = vec![note("about", &tr(about)), code(text)];
    parts.extend(notes.error.map(error));
    parts.push(footer(
        "foot",
        [
            spacer("foot-gap"),
            button("cancel", &tr("Keep the Old One"))
                .look(Look::Quiet)
                .into(),
            button("replace", &tr("Replace the Code")).primary().into(),
        ],
    ));
    column("root", parts)
}

fn sending(sharing: &Sharing) -> Element {
    let chat = sharing.chat.and_then(|at| sharing.chats.get(at));
    let whose = match chat {
        Some(chat) => agent(&chat.agent),
        None => agents::default().unwrap_or_else(|| unknown("")),
    };
    let text_shown = list::line(&sharing.note.text, "");
    let mut preview = vec![text(
        "preview-name",
        [span(&name(&sharing.note.title)).bold()],
    )];
    if !text_shown.is_empty() {
        preview.push(note("preview-text", &text_shown));
    }
    let after = trf(
        "Only this note is added, and nothing is sent until you send it. Then {0} gets the text, and it stays in the chat's history.",
        &[&whose.name],
    );
    let mut parts = vec![
        group("preview", [column("preview-part", preview)]),
        labelled("chats", "Chat", chats(sharing)),
        note("whose", &after).icon(&whose.icon),
    ];
    if sharing.failed {
        parts.push(error("It couldn't be added. Choose another chat."));
    }
    parts.push(footer(
        "foot",
        [
            spacer("foot-gap"),
            button("back", &tr("Back")).look(Look::Quiet).into(),
            button("add", &tr("Add to the Field")).primary().into(),
        ],
    ));
    column("root", parts)
}

/// The chats to choose from: a menu can't open over a dialog, so they are all here.
fn chats(sharing: &Sharing) -> Element {
    let row = |id: &str, title: &str, icon: &str, chosen: bool| {
        let row = button(id, title).icon(icon);
        if chosen { row.primary() } else { row }
    };
    let mut rows: Vec<Button> = sharing
        .chats
        .iter()
        .enumerate()
        .map(|(at, chat)| {
            let icon = agent(&chat.agent).icon;
            row(
                &format!("chat:{at}"),
                &chat.title,
                &icon,
                sharing.chat == Some(at),
            )
        })
        .collect();
    let new = sharing.chat.is_none();
    rows.push(row("chat:new", &tr("In a New Chat"), "plus", new));
    navigation("chat-list", rows)
}

/// The agent of a chat, by its id.
fn agent(id: &str) -> AgentInfo {
    let known = agents::list().into_iter().find(|agent| agent.id == id);
    known.unwrap_or_else(|| unknown(id))
}

fn unknown(id: &str) -> AgentInfo {
    AgentInfo {
        id: id.to_string(),
        name: tr("the agent"),
        full_name: String::new(),
        icon: "agents".to_string(),
        enabled: false,
        ready: false,
        is_default: false,
        supports_limits: false,
    }
}
