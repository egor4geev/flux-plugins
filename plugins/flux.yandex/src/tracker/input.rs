//! What the user does in the Tracker's windows — the list, a card beside it, a card in a tab — and
//! chooses in their menus.

use flux_plugin_api::picker::{self, Picker};
use flux_plugin_api::{UiEvent, UiInput, agents, dialog, notify, storage, system, tr};

use super::card::Tab;
use super::card_view::{FIELDS, LINKS, PARENT};
use super::list::{self, MORE, TASK_ROW, TASKS};
use super::{
    ALL_FIELDS, Asked, Filter, PickerPurpose, Tracker, WINDOW, actions, api, open_in_browser, work,
};
use crate::Intent;
use crate::auth::Auth;

impl Tracker {
    pub(super) fn on_ui(&mut self, input: UiInput, auth: &Auth) {
        let UiInput {
            window,
            element,
            event,
        } = input;
        if window == WINDOW && self.places.side.is_none() {
            return self.on_list(&element, event, auth);
        }
        match self.task_in(&window) {
            Some(key) => self.on_card(&window, &key, &element, event, auth),
            None => self.on_list(&element, event, auth),
        }
    }

    fn on_list(&mut self, element: &str, event: UiEvent, auth: &Auth) {
        match (element, event) {
            (list::FILTER, UiEvent::Clicked) => self.filter_picker(),
            ("open-board", UiEvent::Clicked) => list::show_board(),
            (MORE, UiEvent::Clicked) => self.window_menu(),
            ("refresh" | "retry", UiEvent::Clicked) => self.refresh_list(auth),
            ("search", UiEvent::Changed(text)) => self.search_typed(text, auth),
            ("search", UiEvent::Submitted(text)) => {
                self.search_typed(text, auth);
                if self.typed.waiting() {
                    self.search_now(auth);
                }
                if let Some(key) = self.first_found() {
                    self.open_card(&key, auth);
                }
            }
            ("search-again", UiEvent::Clicked) => self.search_now(auth),
            ("active-task", UiEvent::Clicked) => {
                if let Some(key) = self.work.active_key() {
                    self.open_card(&key, auth);
                }
            }
            (tree, UiEvent::Activated(row)) if tree.starts_with(TASKS) => {
                if let Some(key) = row.strip_prefix(TASK_ROW) {
                    self.open_card(key, auth);
                }
            }
            _ => {}
        }
    }

    fn on_card(&mut self, window: &str, key: &str, element: &str, event: UiEvent, auth: &Auth) {
        match (element, event) {
            ("back", UiEvent::Clicked) => self.back(auth),
            ("open-in-tab", UiEvent::Clicked) => self.move_to_tab(key, auth),
            ("open-board", UiEvent::Clicked) => list::show_board(),
            (MORE, UiEvent::Clicked) => self.card_menu(window, key),
            ("card-refresh", UiEvent::Clicked) => self.read_card(key, auth),
            ("connect-agent", UiEvent::Clicked) => agents::open_settings(),
            ("discuss", UiEvent::Clicked) => self.discuss(key, auth),
            ("status", UiEvent::Clicked) => self.status_picker(window, key, auth),
            (FIELDS, UiEvent::Activated(id)) => self.edit_field(window, key, &id, auth),
            (LINKS, UiEvent::Activated(id)) => self.open_link(key, &id, auth),
            ("more-fields", UiEvent::Clicked) => {
                self.all_fields = !self.all_fields;
                storage::set(ALL_FIELDS, &self.all_fields);
                self.render(auth);
            }
            ("tab-comments", UiEvent::Clicked) => self.show_tab(key, Tab::Comments, auth),
            ("tab-history", UiEvent::Clicked) => self.show_tab(key, Tab::History, auth),
            ("history-more", UiEvent::Clicked) => {
                self.load_history(key, auth, true);
                self.render(auth);
            }
            ("comment", UiEvent::Changed(text)) => self.draft_changed(key, text, auth),
            ("comment", UiEvent::Submitted(text)) => {
                self.draft_changed(key, text, auth);
                self.send_comment(key, auth);
            }
            ("send-comment", UiEvent::Clicked) => self.send_comment(key, auth),
            (element, UiEvent::Clicked) => {
                // A scenario's `ui:` step can only click: `fields/<id>` stands for the property.
                if let Some(id) = element.strip_prefix("fields/") {
                    self.edit_field(window, key, id, auth);
                } else if let Some(id) = element.strip_prefix("links/") {
                    self.open_link(key, id, auth);
                } else if let Some(action) = element
                    .strip_prefix("action-")
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| actions::actions().into_iter().nth(index))
                {
                    self.run_action(key, action, work::Caller::User, auth);
                }
            }
            _ => {}
        }
    }

    /// The task at the other end of a link of `key`: beside its own card, in a tab from a tab.
    fn open_link(&mut self, key: &str, id: &str, auth: &Auth) {
        let Some(card) = self.cards.get(key) else {
            return;
        };
        let other = match id.strip_prefix("link-") {
            Some(index) => index
                .parse::<usize>()
                .ok()
                .and_then(|index| card.links.get(index)?.object.key.clone()),
            None if id == PARENT => card
                .issue
                .as_ref()
                .and_then(|issue| issue.parent.as_ref()?.key.clone()),
            None => None,
        };
        if let Some(other) = other {
            self.open_card(&other, auth);
        }
    }

    pub(super) fn refresh_list(&mut self, auth: &Auth) {
        self.list.stale = true;
        self.list.next_try = 0;
        self.load_list(auth);
        self.render(auth);
    }

    // --- The menus ---

    /// What the window can do besides the list.
    fn window_menu(&mut self) {
        let account = tr("Account");
        let menu = Picker::menu()
            .item(
                picker::item("open-task", &tr("Open Task…"))
                    .icon("search")
                    .detail("⌥⇧N"),
            )
            .item(picker::item("board", &tr("Open the Board")).icon("icons/board.svg"))
            .item(picker::item("refresh", &tr("Refresh Tasks")).icon("refresh"))
            .item(
                picker::item("check", &tr("Check Connection"))
                    .icon("plug")
                    .group(&account),
            )
            .item(
                picker::item("settings", &tr("Tracker Settings"))
                    .icon("settings")
                    .group(&account),
            )
            .item(
                picker::item("sign-out", &tr("Sign Out of Yandex…"))
                    .icon("close")
                    .group(&account),
            );
        let id = menu.under(WINDOW, MORE).open();
        self.pickers.insert(id, PickerPurpose::WindowMenu);
    }

    fn window_menu_chosen(&mut self, choice: &str, auth: &Auth) {
        match choice {
            "open-task" => self.open_task_picker(auth),
            "board" => list::show_board(),
            "refresh" => self.refresh_list(auth),
            "check" => self.intents.push(Intent::CheckConnection),
            "settings" => system::open_settings(),
            "sign-out" => self.intents.push(Intent::SignOut),
            _ => {}
        }
    }

    /// What a task can do besides its buttons.
    fn card_menu(&mut self, window: &str, key: &str) {
        let work = tr("Work");
        let mut menu = Picker::menu()
            .item(picker::item("edit", &tr("Edit…")).icon("pencil"))
            .item(picker::item("copy", &tr("Copy the Key")).icon("copy"))
            .item(
                picker::item("browser", &tr("Open in Browser"))
                    .icon("globe")
                    .detail("⌥⇧B"),
            )
            .item(picker::item("refresh", &tr("Refresh")).icon("refresh"))
            .item(
                picker::item("log", &tr("Log Time…"))
                    .icon("clock")
                    .group(&work),
            );
        if self.work.active_key().as_deref() == Some(key) {
            menu = menu.item(
                picker::item("close", &tr("Close Task…"))
                    .icon("check-circle")
                    .group(&work),
            );
        }
        let id = menu.under(window, MORE).open();
        self.pickers
            .insert(id, PickerPurpose::CardMenu(key.to_string()));
    }

    fn card_menu_chosen(&mut self, key: &str, choice: &str, auth: &Auth) {
        match choice {
            "edit" => self.edit_task(key),
            "copy" => system::copy_text(key),
            "browser" => open_in_browser(key),
            "refresh" => self.read_card(key, auth),
            "log" => self.ask_log_time(key, auth),
            "close" => self.close_active(auth),
            _ => {}
        }
    }

    fn status_picker(&mut self, window: &str, key: &str, auth: &Auth) {
        let transitions = match api::transitions(auth, key) {
            Ok(transitions) => transitions,
            Err(err) => {
                notify::warning(&tr("Couldn't read the transitions"), Some(&err.message()));
                return;
            }
        };
        if transitions.is_empty() {
            notify::info(&tr("The task's status has no transitions"));
            return;
        }
        let group = tr("Move to");
        let items = transitions.iter().map(|transition| {
            let item = picker::item(&transition.id, &transition.display).group(&group);
            match &transition.to {
                Some(to) if to.display != transition.display => {
                    item.detail(&format!("→ {}", to.display))
                }
                _ => item,
            }
        });
        let id = Picker::menu().items(items).under(window, "status").open();
        self.pickers
            .insert(id, PickerPurpose::Status(key.to_string()));
    }

    pub(super) fn picked(&mut self, purpose: PickerPurpose, key: Option<String>, auth: &Auth) {
        let Some(key) = key else {
            return;
        };
        match purpose {
            PickerPurpose::OpenTask => self.open_card(&key, auth),
            PickerPurpose::Filter => self.filter_chosen(&key, auth),
            PickerPurpose::Status(task) => {
                match api::execute(auth, &task, &key) {
                    Ok(()) => self.mark_changed(&task),
                    Err(err) => {
                        notify::warning(&tr("Couldn't change the status"), Some(&err.message()));
                    }
                }
                self.load_card(&task, auth);
                self.render(auth);
            }
            PickerPurpose::TaskMenu => self.task_menu_chosen(&key, auth),
            PickerPurpose::WindowMenu => self.window_menu_chosen(&key, auth),
            PickerPurpose::CardMenu(task) => self.card_menu_chosen(&task, &key, auth),
            PickerPurpose::Field { task, field } => self.field_picked(&task, field, &key, auth),
            PickerPurpose::OtherField { task, field } => {
                self.other_field_picked(&task, &field, &key, auth)
            }
        }
    }

    fn filter_chosen(&mut self, choice: &str, auth: &Auth) {
        match choice {
            "mine" => self.set_filter(Filter::Mine, auth),
            "following" => self.set_filter(Filter::Following, auth),
            "query" => {
                let last = match &self.filter {
                    Filter::Query(query) => query.clone(),
                    _ => self.filter_query(),
                };
                let id = dialog::AskText::new(&tr("Tasks by a Query"), &tr("Show"))
                    .message(&tr("A query in the Tracker query language"))
                    .text(&last)
                    .send();
                self.asked.insert(id, Asked::CustomQuery);
            }
            queue => {
                if let Some(queue) = queue.strip_prefix("queue:") {
                    self.set_filter(Filter::Queue(queue.to_string()), auth);
                }
            }
        }
    }
}
