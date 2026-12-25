use std::collections::HashMap;

use flux_plugin_api::dialog::Values;
use flux_plugin_api::host::ui as host;
use flux_plugin_api::{Event, UiEvent, UiInput, storage, system, view};

use crate::app::{Ask, CODE, Dialog, Notes, PASSWORD, Page, SEND, Screen, Typed, WINDOW};
use crate::model::vault::Vault;
use crate::ui;

impl Notes {
    pub(crate) fn new() -> Self {
        Self {
            vault: Vault::new(storage::dir()),
            screen: Screen::Closed,
            dialog: None,
            typed: Typed::default(),
            error: None,
            busy: false,
            set_aside: None,
            visible: false,
            offers: HashMap::new(),
            waiting: Vec::new(),
            forms: HashMap::new(),
            asked: None,
            menu: None,
            watch: None,
            touched: 0,
            mark: Vec::new(),
            fresh: 0,
        }
    }

    /// The plugin goes: what was typed is written.
    pub(crate) fn stop(&mut self) {
        self.write_now();
    }

    pub(crate) fn run_command(&mut self, command: &str) {
        match command {
            "open" => host::show(WINDOW),
            "new" => {
                self.look_again();
                self.new_note();
                host::show(WINDOW);
            }
            "lock" => self.lock_or_set_password(),
            _ => {}
        }
    }

    pub(crate) fn on_event(&mut self, event: Event) {
        match event {
            Event::ToolWindowShown(window) => self.shown(&window),
            Event::ToolWindowHidden(window) => self.hidden(&window),
            Event::Ui(input) => self.on_input(input),
            Event::Timer(timer) => self.on_timer(timer),
            Event::PickerChosen((menu, choice)) if self.menu == Some(menu) => {
                self.menu = None;
                if let Some(choice) = choice {
                    self.on_menu(&choice);
                }
            }
            Event::DialogAnswered((question, button)) => {
                let (_, ask) = match self.asked.take() {
                    Some(asked) if asked.0 == question => asked,
                    other => return self.asked = other,
                };
                if button == Some(0) {
                    match ask {
                        Ask::Remove(id, revision) => self.remove(id, revision),
                        Ask::StartOver => self.start_over(),
                    }
                }
            }
            Event::FormAnswered((form, values)) => {
                self.offer_edited(form, values.map(Values::from));
            }
            Event::ToolCalled(call) => self.tool_called(&call),
            Event::ToolConfirmed((call, choice)) => self.tool_confirmed(call, choice),
            Event::ToolCancelled(call) => {
                self.offers.remove(&call);
                self.waiting.retain(|offer| offer.call != call);
            }
            Event::AgentAction((session, action)) if action == "suggest" => {
                self.ask_for_a_suggestion(&session);
            }
            _ => {}
        }
    }

    fn shown(&mut self, window: &str) {
        match window {
            WINDOW => {
                self.visible = true;
                self.touched = system::now();
                self.look_again();
                self.render();
                self.focus_first();
            }
            _ => self.render_dialog(),
        }
    }

    fn hidden(&mut self, window: &str) {
        if window != WINDOW {
            // One that is open already may be the next: its word comes after.
            if self.dialog.as_ref().map(ui::window_of) == Some(window) {
                self.dialog = None;
                self.typed = Typed::default();
                self.error = None;
            }
            // A code or a note's text doesn't stay in a window that is closed.
            return ui::clear(window);
        }
        self.visible = false;
        self.write_now();
        self.error = None;
        self.typed = Typed::default();
        self.fresh += 1;
        if !matches!(self.screen, Screen::Open(_)) {
            // A code not taken yet is forgotten: the next time there is another.
            self.screen = Screen::Closed;
            self.return_offers();
        }
        self.render();
    }

    fn on_input(&mut self, input: UiInput) {
        self.touched = system::now();
        if input.event == UiEvent::Find && matches!(self.screen, Screen::Open(_)) {
            return self.focus_search();
        }
        let element = ui::name_of(&input.element);
        if let UiEvent::Changed(text) = &input.event
            && self.typed.change(element, text)
        {
            return;
        }
        // The last word of a field that is gone (an accent finished by the click on another row) isn't the text of the
        // note that is open now.
        if matches!(element, "title" | "text") && !self.has_field(&input.element) {
            return;
        }
        match input.window.as_str() {
            PASSWORD => self.on_password_dialog(element, &input.event),
            CODE => self.on_code_dialog(element, &input.event),
            SEND => self.on_send_dialog(element, &input.event),
            _ if matches!(self.screen, Screen::Open(_)) => self.on_notebook(element, input.event),
            _ => self.on_gate(element, &input.event),
        }
    }

    /// `element` is a field of the open note.
    fn has_field(&mut self, element: &str) -> bool {
        self.editor()
            .is_some_and(|editor| ui::is_field_of(element, editor.field))
    }

    fn on_timer(&mut self, timer: u64) {
        if self.watch == Some(timer) {
            return self.watch_lock();
        }
        if let Screen::Open(session) = &mut self.screen
            && let Page::Note(editor) = &mut session.page
            && editor.timer == Some(timer)
        {
            editor.timer = None;
            self.write_now();
            self.render();
        }
    }

    /// The window as it is now. Drawn out of sight too: what is locked isn't left in it.
    pub(in crate::app) fn render(&self) {
        ui::render(self);
    }

    pub(in crate::app) fn render_dialog(&self) {
        if let Some(dialog) = &self.dialog {
            ui::render_dialog(dialog, self);
        }
    }

    pub(in crate::app) fn open_dialog(&mut self, dialog: Dialog) {
        let window = ui::window_of(&dialog);
        self.error = None;
        self.typed = Typed::default();
        self.fresh += 1;
        self.dialog = Some(dialog);
        self.render_dialog();
        host::show(window);
    }

    pub(in crate::app) fn close_dialog(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            let window = ui::window_of(&dialog);
            host::hide(window);
            ui::clear(window);
        }
        self.typed = Typed::default();
        self.error = None;
    }

    /// The keyboard goes to the field the screen begins with.
    pub(in crate::app) fn focus_first(&self) {
        if let Some(field) = ui::first_field(self) {
            view::focus(WINDOW, &field);
        }
    }
}
