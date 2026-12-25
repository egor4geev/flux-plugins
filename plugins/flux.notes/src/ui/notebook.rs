//! The notes: the list with its search, the open one, the strip at the foot.

use flux_plugin_api::host::ui::Span;
use flux_plugin_api::view::*;
use flux_plugin_api::{tr, trf};

use crate::app::{Editor, Page, SaveState, Session};
use crate::model::list;
use crate::model::vault::{Content, Entry, NoteId, Source};
use crate::ui::parts::{field, name, told};

/// The side with the list, as the prototype has it: a third of the window.
const LIST: u32 = 262;

const PAGE: u32 = 640;

const MIDDLE: u32 = 340;

pub(super) fn notebook(session: &Session) -> Element {
    let page = match &session.page {
        Page::Nothing => nothing(session),
        Page::Note(editor) => writing(editor),
        Page::Unreadable { id, newer } => unreadable(*id, *newer),
    };
    column(
        "root",
        [row("body", [index(session), page]), foot(session.password)],
    )
}

/// The search and the list.
fn index(session: &Session) -> Element {
    let search = search_field(&field("search", session.search), "", &tr("Find a note"));
    let list = match session.found().next() {
        Some(_) => rows(session),
        None if session.query.is_empty() => middle(
            "no-notes",
            200,
            [note("no-notes-text", &tr("No notes yet"))],
        ),
        None => middle(
            "not-found",
            200,
            [
                text("not-found-text", [span(&tr("Nothing found")).bold()]),
                button("clear", &tr("Clear the Search")).into(),
            ],
        ),
    };
    pane(
        "index",
        LIST,
        [
            bar(
                "index-bar",
                [search, icon_button("new", "plus", &tr("New Note"))],
            ),
            list,
        ],
    )
}

fn rows(session: &Session) -> Element {
    let mut tree = Tree::new().two_line();
    let shown = session.shown();
    for entry in session.found() {
        // Flux marks the row a person chose; one the plugin opened is told by its color.
        let open = shown == Some(entry.id) && session.chosen != shown;
        tree.add(line(entry, &session.query, open));
    }
    tree.into_element(&field("list", session.list))
}

fn line(entry: &Entry, query: &str, open: bool) -> RowSpec {
    let key = entry.id.text();
    let Content::Note(note) = &entry.content else {
        let label = span(&tr("Can't be read")).tone(Tone::Warning);
        let about = span(&tr("The file stays where it is")).tone(Tone::Muted);
        return RowSpec::spans(&key, vec![label.bold()]).subtitle(vec![about]);
    };
    let tone = if open { Tone::Accent } else { Tone::Normal };
    let mut about = vec![span(&format!("{}  ", told(note.changed)))];
    let text = list::line(&note.text, query);
    match text.is_empty() {
        true => about.push(span(&tr("An empty note")).tone(Tone::Muted)),
        false => about.extend(marked(&text, query, Tone::Muted)),
    }
    let title = marked(&name(&note.title), query, tone);
    let row = RowSpec::spans(&key, title.into_iter().map(Span::bold).collect()).subtitle(about);
    match note.pinned {
        true => row.label_icon("icons/pinned.svg"),
        false => row,
    }
}

/// The text with what the search found in it marked.
fn marked(text: &str, query: &str, tone: Tone) -> Vec<Span> {
    let Some(found) = list::find(text, query) else {
        return vec![span(text).tone(tone)];
    };
    [
        (&text[..found.start], false),
        (&text[found.clone()], true),
        (&text[found.end..], false),
    ]
    .into_iter()
    .filter(|(part, _)| !part.is_empty())
    .map(|(part, found)| match found {
        true => span(part).tone(tone).highlight(),
        false => span(part).tone(tone),
    })
    .collect()
}

fn pin(pinned: bool) -> (&'static str, &'static str) {
    match pinned {
        true => ("icons/pinned.svg", "Unpin"),
        false => ("icons/pin.svg", "Pin to the Top"),
    }
}

fn nothing(session: &Session) -> Element {
    let (name, about) = match session.entries.is_empty() {
        true => (
            "Your notes will be here",
            "Thoughts, decisions and finds that only you need.",
        ),
        false => ("A place of your own", "Choose a note or start a new one."),
    };
    landscape(
        "nothing",
        MIDDLE,
        [
            title("nothing-title", &tr(name)),
            note("nothing-about", &tr(about)),
            // The one in the list's strip has the shortcut.
            button("new", &tr("New Note")).icon("plus").into(),
        ],
    )
    .icon("lock")
}

fn writing(editor: &Editor) -> Element {
    let mut parts = vec![
        name_field(
            &field("title", editor.field),
            &editor.shown.title,
            &tr("Untitled"),
        ),
        note("meta", &meta(editor)),
    ];
    if editor.state == SaveState::Failed {
        parts.push(group(
            "failed",
            [column(
                "failed-part",
                [
                    label("failed-text", &tr("Not saved. The text is in this window."))
                        .icon("warning"),
                    row(
                        "failed-buttons",
                        [
                            button("again", &tr("Try Again")).into(),
                            button("copy", &tr("Copy the Text"))
                                .look(Look::Quiet)
                                .into(),
                        ],
                    ),
                ],
            )],
        ));
    } else {
        parts.push(divider("line"));
    }
    parts.push(paper(
        &field("text", editor.field),
        &editor.shown.text,
        &tr("Write down a thought…"),
    ));
    let (icon, tooltip) = pin(editor.note.pinned);
    parts.push(footer(
        "page-foot",
        [
            icon_button("trash", "trash", &tr("Delete the Note")),
            icon_button("pin", icon, &tr(tooltip)),
            spacer("page-gap"),
            button("send", &tr("To a Chat…"))
                .icon("chat")
                .look(Look::Quiet)
                .tooltip(&tr("Add to a chat's field"))
                .enabled(!editor.note.is_empty())
                .into(),
            button("done", &tr("Done")).primary().into(),
        ],
    ));
    page("page", PAGE, parts)
}

/// Whose note it is and where its text is.
fn meta(editor: &Editor) -> String {
    let source = match editor.note.source {
        Source::Person => "A private note",
        Source::Agent => "Suggested by an agent",
    };
    let state = match editor.state {
        SaveState::Saving => tr("Saving…"),
        SaveState::Saved => tr("Saved"),
        SaveState::Failed => tr("Not saved"),
        SaveState::Untouched if editor.id.is_none() => tr("A new note"),
        SaveState::Untouched => trf("Changed: {0}", &[&told(editor.note.changed)]),
    };
    format!("{} · {state}", tr(source))
}

fn unreadable(id: NoteId, newer: bool) -> Element {
    let about = match newer {
        true => "It was written by a newer version of the plugin. Update the plugin to open it.",
        false => "Its file is damaged. The other notes are fine, and Flux doesn't touch this one.",
    };
    middle(
        "unreadable",
        MIDDLE,
        [
            title("unreadable-title", &tr("The note can't be read")),
            note("unreadable-about", &tr(about)),
            text(
                "unreadable-file",
                [span(&format!("{}.note", id.text())).code().tone(Tone::Dim)],
            ),
        ],
    )
    .icon("warning")
}

fn foot(password: bool) -> Element {
    let lock = match password {
        true => "Lock the Notes",
        false => "Set a Password to Lock the Notes",
    };
    footer(
        "foot",
        [
            label("kept", &tr("Encrypted on this computer")).icon("lock"),
            spacer("foot-gap"),
            icon_button("lock", "lock", &tr(lock)),
            button("guard", &tr("Protection")).look(Look::Menu).into(),
            icon_button("settings", "settings", &tr("Plugin Settings")),
        ],
    )
}
