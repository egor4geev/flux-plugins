//! The list and the open note: what is typed is written by itself.

use flux_plugin_api::dialog::Ask as Question;
use flux_plugin_api::host::ui as host;
use flux_plugin_api::{UiEvent, system, timers, tr, trf, view};
use zeroize::Zeroizing;

use crate::app::structs::session::PAUSE;
use crate::app::{Ask, Editor, Notes, Page, SaveState, Screen, Session, WINDOW};
use crate::model::vault::{Content, NoteId, Revision, Saved};
use crate::ui;

impl Notes {
    pub(in crate::app) fn on_notebook(&mut self, element: &str, event: UiEvent) {
        match (element, event) {
            ("title", UiEvent::Changed(text)) => self.typed_in(|editor| editor.note.title = text),
            ("text", UiEvent::Changed(text)) => self.typed_in(|editor| editor.note.text = text),
            ("title", UiEvent::Submitted(_)) => self.focus_text(),
            ("text", UiEvent::Submitted(_)) => {
                self.write_now();
                self.render();
            }
            ("search", UiEvent::Changed(text)) => self.search(text),
            ("search", UiEvent::Submitted(_)) => {
                let first = match &self.screen {
                    Screen::Open(session) => session.found().next().map(|entry| entry.id),
                    _ => None,
                };
                if let Some(first) = first {
                    self.open_note(first, false);
                }
            }
            ("clear", UiEvent::Clicked) => {
                self.empty_search();
                self.render();
                self.focus_search();
            }
            ("list", UiEvent::Selected(key) | UiEvent::Activated(key)) => {
                if let Some(id) = NoteId::parse(&key) {
                    self.open_note(id, true);
                }
            }
            ("new", UiEvent::Clicked) => {
                self.new_note();
                self.render();
                self.focus_title();
            }
            ("pin", UiEvent::Clicked) => match self.shown_note() {
                Some(id) => self.pin(id),
                None => self.pin_draft(),
            },
            ("trash", UiEvent::Clicked) => self.ask_to_remove(),
            ("again", UiEvent::Clicked) => {
                self.write_now();
                self.render();
            }
            ("copy", UiEvent::Clicked) => {
                if let Some(editor) = self.editor() {
                    system::copy_text(&editor.note.text);
                }
            }
            ("done", UiEvent::Clicked) => self.done(),
            ("send", UiEvent::Clicked) => self.share(),
            ("lock", UiEvent::Clicked) => self.lock_or_set_password(),
            ("guard", UiEvent::Clicked) => self.open_guard_menu(),
            ("settings", UiEvent::Clicked) => system::open_settings(),
            _ => {}
        }
    }

    pub(in crate::app) fn editor(&mut self) -> Option<&mut Editor> {
        match &mut self.screen {
            Screen::Open(Session {
                page: Page::Note(editor),
                ..
            }) => Some(editor),
            _ => None,
        }
    }

    fn shown_note(&self) -> Option<NoteId> {
        match &self.screen {
            Screen::Open(session) => session.shown(),
            _ => None,
        }
    }

    /// A letter was typed: it is written once the typing stops.
    fn typed_in(&mut self, change: impl FnOnce(&mut Editor)) {
        let Some(editor) = self.editor() else {
            return;
        };
        let was_empty = editor.note.is_empty();
        change(editor);
        editor.note.changed = system::now();
        if let Some(timer) = editor.timer.replace(timers::after(PAUSE)) {
            timers::cancel(timer);
        }
        let was = std::mem::replace(&mut editor.state, SaveState::Saving);
        if was != SaveState::Saving || was_empty != editor.note.is_empty() {
            self.render();
        }
    }

    /// Writes the open note if there is something to write; its state says what came of it.
    pub(in crate::app) fn write_now(&mut self) {
        let Screen::Open(session) = &mut self.screen else {
            return;
        };
        let Page::Note(editor) = &mut session.page else {
            return;
        };
        if let Some(timer) = editor.timer.take() {
            timers::cancel(timer);
        }
        if !editor.unsaved() {
            return;
        }
        let written = match editor.id {
            // A new note nobody has written in isn't one.
            None if editor.note.is_empty() => {
                editor.state = SaveState::Untouched;
                return;
            }
            None => {
                editor.note.created = editor.note.changed;
                session.open.add(&editor.note).map(Saved::Written)
            }
            Some(id) => session
                .open
                .save(id, editor.revision, &editor.note, |title| {
                    trf("{0} (another version)", &[&ui::name(title)])
                }),
        };
        let entry = match written {
            Ok(Saved::Written(entry)) => entry,
            Ok(Saved::Beside(entry)) => {
                // The window goes on with its own text; the other one's is in the list again.
                if let Some(other) = editor.id.and_then(|id| session.open.read(id)) {
                    session.entries.retain(|entry| entry.id != other.id);
                    session.entries.push(other);
                }
                if let Some(note) = entry.note() {
                    editor.note = note.clone();
                    editor.shown = note.clone();
                    self.fresh += 1;
                    editor.field = self.fresh;
                    session.list = self.fresh;
                    session.chosen = None;
                }
                entry
            }
            Err(_) => return editor.state = SaveState::Failed,
        };
        (editor.id, editor.revision) = (Some(entry.id), entry.revision);
        editor.state = SaveState::Saved;
        session.put(entry);
    }

    /// Writes the open note before another takes its place; false — it couldn't be written, and
    /// the person sees it.
    fn leave_note(&mut self) -> bool {
        self.write_now();
        let left = !self.editor().is_some_and(|editor| editor.unsaved());
        if !left {
            self.render();
        }
        left
    }

    /// `chosen` — the person chose its row, and Flux shows that.
    fn open_note(&mut self, id: NoteId, chosen: bool) {
        if self.shown_note() == Some(id) || !self.leave_note() {
            return;
        }
        self.fresh += 1;
        let field = self.fresh;
        let Screen::Open(session) = &mut self.screen else {
            return;
        };
        // As it is on the disk now, another window's words too.
        if let Some(entry) = session.open.read(id) {
            session.put(entry);
        }
        let Some(entry) = session.entry(id) else {
            return;
        };
        session.page = match &entry.content {
            Content::Note(note) => Page::Note(Editor::of(entry, note, field)),
            Content::Unreadable => Page::Unreadable { id, newer: false },
            Content::Newer => Page::Unreadable { id, newer: true },
        };
        match chosen {
            true => session.chosen = Some(id),
            false => {
                session.chosen = None;
                session.list = field;
            }
        }
        self.render();
    }

    /// A page for a new note; nothing is on the disk until there is a word in it.
    pub(in crate::app) fn new_note(&mut self) {
        if !matches!(self.screen, Screen::Open(_)) || !self.leave_note() {
            return;
        }
        self.empty_search();
        self.fresh += 1;
        let fresh = self.fresh;
        if let Screen::Open(session) = &mut self.screen {
            session.page = Page::Note(Editor::draft(fresh));
            session.list = fresh;
            session.chosen = None;
        }
    }

    /// Reads the notes again; the open one too, unless something is typed in it.
    pub(in crate::app) fn reload(&mut self) {
        self.write_now();
        let Screen::Open(session) = &mut self.screen else {
            return;
        };
        let Ok(entries) = session.read_again() else {
            // The vault went away, or the disk: the first screen finds out.
            if !self.editor().is_some_and(|editor| editor.unsaved()) {
                self.look_at_disk();
            }
            return;
        };
        session.entries = entries;
        let Page::Note(editor) = &session.page else {
            return;
        };
        let (Some(id), false) = (editor.id, editor.unsaved()) else {
            return;
        };
        let known = editor.revision;
        let page = match session.entry(id) {
            Some(entry) if entry.revision == known => return,
            Some(entry) => entry
                .note()
                .map(|note| Page::Note(Editor::of(entry, note, self.fresh + 1))),
            None => None,
        };
        self.fresh += 1;
        session.page = page.unwrap_or(Page::Nothing);
    }

    fn search(&mut self, text: String) {
        if let Screen::Open(session) = &mut self.screen {
            session.query = Zeroizing::new(text.trim().to_string());
            self.render();
        }
    }

    fn empty_search(&mut self) {
        self.fresh += 1;
        if let Screen::Open(session) = &mut self.screen
            && !session.query.is_empty()
        {
            session.query = Zeroizing::default();
            session.search = self.fresh;
        }
    }

    fn pin(&mut self, id: NoteId) {
        // What is typed goes first: the pin is a part of the note.
        self.write_now();
        let Screen::Open(session) = &mut self.screen else {
            return;
        };
        let Some(entry) = session.entry(id) else {
            return;
        };
        let (Some(note), known) = (entry.note(), entry.revision) else {
            return;
        };
        let mut note = note.clone();
        note.pinned = !note.pinned;
        let pinned = note.pinned;
        let same = |title: &str| trf("{0} (another version)", &[&ui::name(title)]);
        if let Ok(Saved::Written(entry)) = session.open.save(id, known, &note, same) {
            if let Page::Note(editor) = &mut session.page
                && editor.id == Some(id)
            {
                editor.note.pinned = pinned;
                editor.revision = entry.revision;
            }
            session.put(entry);
        } else {
            self.reload();
        }
        self.render();
    }

    fn pin_draft(&mut self) {
        if let Some(editor) = self.editor() {
            editor.note.pinned = !editor.note.pinned;
            self.render();
        }
    }

    fn ask_to_remove(&mut self) {
        if !self.leave_note() {
            return;
        }
        let Some(editor) = self.editor() else {
            return;
        };
        let Some(id) = editor.id else {
            // Nothing is on the disk yet.
            return self.close_note();
        };
        let message = trf(
            "“{0}” will be gone from this computer. It can't be brought back.",
            &[&ui::name(&editor.note.title)],
        );
        let revision = editor.revision;
        let question = Question::critical(&tr("Delete the note?"))
            .message(&message)
            .danger(&tr("Delete"))
            .cancel(&tr("Cancel"));
        self.asked = Some((question.send(), Ask::Remove(id, revision)));
    }

    pub(in crate::app) fn remove(&mut self, id: NoteId, known: Option<Revision>) {
        let Screen::Open(session) = &mut self.screen else {
            return;
        };
        match session.open.remove(id, known) {
            Ok(()) => {
                session.entries.retain(|entry| entry.id != id);
                self.close_note();
            }
            // Another window has written in it since: the person sees the new text first.
            Err(_) => {
                self.reload();
                self.render();
            }
        }
    }

    fn close_note(&mut self) {
        self.fresh += 1;
        if let Screen::Open(session) = &mut self.screen {
            session.page = Page::Nothing;
            session.chosen = None;
            session.list = self.fresh;
        }
        self.render();
        self.focus_search();
    }

    fn done(&mut self) {
        if self.leave_note() {
            host::hide(WINDOW);
        }
    }

    pub(in crate::app) fn focus_search(&self) {
        if let Screen::Open(session) = &self.screen {
            view::focus(WINDOW, &ui::field("search", session.search));
        }
    }

    fn focus_title(&mut self) {
        if let Some(editor) = self.editor() {
            view::focus(WINDOW, &ui::field("title", editor.field));
        }
    }

    fn focus_text(&mut self) {
        if let Some(editor) = self.editor() {
            view::focus(WINDOW, &ui::field("text", editor.field));
        }
    }
}
