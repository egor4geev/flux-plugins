//! The screens before the notes: over the landscape, without a word of any note.

use flux_plugin_api::view::*;
use flux_plugin_api::{tr, trf};

use crate::app::{Notes, Screen};
use crate::ui::parts::{code, error, field, labelled, new_password, secret};

/// The width of what stands over the landscape.
const WIDTH: u32 = 410;

/// How the notes are open to an agent without a password: told plainly wherever it is chosen.
pub(super) const WITHOUT_PASSWORD: &str = "Without a password the key lies on this computer too, and an agent you let run commands could, in theory, decrypt the notes. A password closes that way.";

const WITH_PASSWORD: &str = "While the notes are locked, neither an agent nor another program can decrypt them without the password. The longer the password, the safer.";

pub(super) fn gate(notes: &Notes) -> Element {
    let (icon, title_text, about, parts) = match &notes.screen {
        Screen::Setup { password } => setup(notes, *password),
        Screen::Code { new, kept } => (
            "lock",
            "Keep the recovery code",
            "It opens the notes if the key is lost or you forget the password. Flux won't show it again.".to_string(),
            vec![
                code(new.code()),
                checkbox("kept", &tr("The code is kept in a safe place"), *kept),
                go(vec![
                    button("begin", &tr("Open the Notes"))
                        .primary()
                        .enabled(*kept)
                        .into(),
                ]),
            ],
        ),
        Screen::Forgot => (
            "lock",
            "Recovery code",
            "Enter the code Flux showed when the notes were set up, and a new password.".into(),
            recovery(notes, true, button("back", &tr("Back")).look(Look::Quiet)),
        ),
        Screen::Lost { password } => (
            "warning",
            "The notes' key isn't found",
            "The notes are in their place, but they can't be read without the key. Enter the recovery code.".into(),
            recovery(notes, *password, button("start-over", &tr("Start Over…")).look(Look::Quiet)),
        ),
        Screen::NoSecrets => (
            "warning",
            "Flux's secrets are out of reach",
            "The key can't be read now. The notes are on the disk, encrypted, and Flux doesn't touch them.".into(),
            vec![go(vec![
                button("settings", &tr("Settings")).into(),
                button("retry", &tr("Try Again")).primary().into(),
            ])],
        ),
        Screen::Damaged => (
            "warning",
            "The notes' key file is damaged",
            "The notes stay on the disk as they are. If you have a copy of the folder, put it back and try again.".into(),
            vec![go(vec![
                button("start-over", &tr("Start Over…")).look(Look::Quiet).into(),
                spacer("go-gap"),
                button("retry", &tr("Try Again")).primary().into(),
            ])],
        ),
        Screen::Newer => (
            "warning",
            "The notes are from a newer version",
            "Update the plugin to open them. Nothing in them is changed.".into(),
            vec![go(vec![button("retry", &tr("Try Again")).primary().into()])],
        ),
        Screen::NoDisk => (
            "warning",
            "The notes can't be read now",
            "The disk doesn't answer. The notes stay as they are.".into(),
            vec![go(vec![button("retry", &tr("Try Again")).primary().into()])],
        ),
        Screen::Locked | Screen::Closed | Screen::Open(_) => locked(notes),
    };
    let mut children = vec![
        title("gate-title", &tr(title_text)),
        note("gate-about", &tr(&about)),
    ];
    if let Some(folder) = &notes.set_aside
        && matches!(notes.screen, Screen::Setup { .. })
    {
        let kept = trf("The old notes are kept in the folder “{0}”.", &[folder]);
        children.push(note("gate-kept", &kept));
    }
    children.extend(parts);
    landscape("gate", WIDTH, children).icon(icon)
}

type Gate = (&'static str, &'static str, String, Vec<Element>);

fn setup(notes: &Notes, password: bool) -> Gate {
    let way = |id: &str, name: &str, about: &str, chosen: bool| {
        choice_card(
            id,
            chosen,
            [
                text(&format!("{id}-name"), [span(&tr(name)).bold()]),
                note(&format!("{id}-about"), &tr(about)),
            ],
        )
    };
    let mut parts = vec![row(
        "ways",
        [
            way(
                "way-key",
                "A key on this computer",
                "The notes open together with Flux",
                !password,
            ),
            way(
                "way-password",
                "A key and a password",
                "Flux asks for the password",
                password,
            ),
        ],
    )];
    if password {
        parts.push(row("passwords", new_password("Password", notes.fresh)));
    }
    parts.extend(notes.error.map(error));
    let protection = if password {
        WITH_PASSWORD
    } else {
        WITHOUT_PASSWORD
    };
    parts.push(go(vec![
        spacer("go-gap"),
        button("continue", &tr("Continue"))
            .primary()
            .busy(notes.busy)
            .into(),
    ]));
    (
        "lock",
        "Notes for you alone",
        tr("They are kept encrypted on this computer.") + " " + &tr(protection),
        parts,
    )
}

fn locked(notes: &Notes) -> Gate {
    let about = match notes.waiting.is_empty() {
        true => "Enter the password to open them.",
        false => "Enter the password, and the suggested note is yours.",
    };
    let mut parts = vec![secret("password", "Password", notes.fresh)];
    parts.extend(notes.error.map(error));
    parts.push(go(vec![
        button("forgot", &tr("Forgot the password?"))
            .look(Look::Link)
            .into(),
        spacer("go-gap"),
        button("unlock", &tr("Open"))
            .primary()
            .busy(notes.busy)
            .into(),
    ]));
    ("lock", "The notes are locked", about.into(), parts)
}

/// The code's field, the new password's where there is to be one, a way out at the left.
fn recovery(notes: &Notes, password: bool, out: Button) -> Vec<Element> {
    let typed = text_field(
        &field("code", notes.fresh),
        "",
        Some("FLUX-0000-0000-0000-0000"),
    );
    let mut parts = vec![labelled("code", "Recovery code", typed)];
    if password {
        parts.push(row("passwords", new_password("New password", notes.fresh)));
    }
    parts.extend(notes.error.map(error));
    parts.push(go(vec![
        out.into(),
        spacer("go-gap"),
        button("recover", &tr("Restore"))
            .primary()
            .busy(notes.busy)
            .into(),
    ]));
    parts
}

/// The buttons of a step.
fn go(buttons: Vec<Element>) -> Element {
    row("go", buttons)
}
