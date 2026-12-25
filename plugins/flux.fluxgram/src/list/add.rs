//! Add Chat: a page in place of the list — the people, bots, groups and channels of the accounts
//! shown ([`Request::SearchChats`] each → [`Note::Found`](crate::model::Note::Found)), a click adds
//! one and leads back to the list.

use flux_plugin_api::host::ui::{self, RowAction, TreeRow};
use flux_plugin_api::view::*;
use flux_plugin_api::{UiEvent, notify, tr, trf};

use super::draw::{empty, two_line_tree};
use super::{Go, List, Searched, ask, matches};
use crate::chats::FolderAsk;
use crate::model::{ChatKey, FoundChat, Request, account_labels};
use crate::window::MAIN;

const BACK: &str = "main-add-back";
pub const SEARCH: &str = "main-add-search";

/// The page: a search per account.
pub(super) struct Adding {
    query: String,
    pub(super) searches: Vec<Searched>,
}

impl List {
    /// Add Chat… (the command, the header's +, ⋯).
    pub fn add_chat(&mut self) {
        if self.accounts.is_empty() {
            notify::info(&tr("Sign in to Telegram to add chats."));
            return;
        }
        let labels = account_labels(&self.accounts);
        let several = self.shown_accounts().count() > 1;
        let searches = self.shown_accounts().map(|account| Searched {
            account: account.key.clone(),
            group: several.then(|| labels[&account.key].clone()),
            request: 0,
            answered: false,
            chats: Vec::new(),
        });
        self.adding = Some(Adding {
            query: String::new(),
            searches: searches.collect(),
        });
        self.search_to_add();
        ui::set_title(MAIN, &tr("Add Chat"));
        self.render();
        if !self.shown {
            ui::show(MAIN);
        }
        focus(MAIN, SEARCH);
    }

    /// Back to the list.
    pub(super) fn leave_adding(&mut self) {
        if self.adding.take().is_some() {
            ui::set_title(MAIN, "");
            self.render();
        }
    }

    /// The page's query to every account: a request each.
    fn search_to_add(&mut self) {
        let Some(adding) = &mut self.adding else {
            return;
        };
        for search in &mut adding.searches {
            self.requests += 1;
            search.ask(self.requests, adding.query.trim());
        }
    }

    pub(super) fn draw_adding(&self, adding: &Adding) -> Element {
        let head = toolbar(
            "main-add-header",
            [icon_button(BACK, "arrow-left", &tr("Back"))],
        );
        let search = bar(
            "main-add-bar",
            [search_field(
                SEARCH,
                &adding.query,
                &tr("Search people and groups"),
            )],
        );
        let rows: Vec<TreeRow> = adding
            .searches
            .iter()
            .flat_map(|search| search.chats.iter().map(|chat| found_row(search, chat)))
            .collect();
        let answered = adding.searches.iter().all(|search| search.answered);
        let list = if rows.is_empty() && answered {
            let hint = tr("Check the name or the @username.");
            let name = tr("No people or groups found");
            empty("main-add-none", "search", &name, &hint, None)
        } else {
            two_line_tree(rows)
        };
        column("main-root", [head, search, list])
    }

    /// The user did something on the page; none — it isn't the page's.
    pub(super) fn adding_ui(&mut self, element: &str, event: &UiEvent) -> Option<Vec<Go>> {
        let adding = self.adding.as_mut()?;
        match (element, event) {
            (BACK, UiEvent::Clicked) | (SEARCH, UiEvent::Cancelled) => self.leave_adding(),
            (SEARCH, UiEvent::Changed(text)) if *text != adding.query => {
                adding.query = text.clone();
                self.search_to_add();
                self.render();
            }
            (SEARCH, UiEvent::Submitted(_)) => {
                // ↵: the first chat that isn't in the list yet.
                let first = adding.searches.iter().find_map(|search| {
                    let new = search.chats.iter().find(|chat| !chat.added)?;
                    Some(ChatKey::new(&search.account, new.chat))
                });
                return Some(first.map_or_else(Vec::new, |key| self.add_found(&key)));
            }
            (super::CHATS, UiEvent::Activated(key) | UiEvent::RowAction((key, _))) => {
                let key = ChatKey::parse(key)?;
                return Some(self.add_found(&key));
            }
            _ => {}
        }
        Some(Vec::new())
    }

    /// The chat goes into the list, and into the folder shown; one there already opens.
    fn add_found(&mut self, key: &ChatKey) -> Vec<Go> {
        let found = self.adding.as_ref().and_then(|adding| {
            let mut searches = adding.searches.iter();
            let search = searches.find(|search| search.account == key.account)?;
            search.chats.iter().find(|chat| chat.chat == key.chat)
        });
        let Some(found) = found else {
            return Vec::new();
        };
        if found.added {
            return vec![Go::Open(key.clone())];
        }
        let title = found.title.clone();
        ask(Request::AddChat { key: key.clone() });
        // After the list has it: the requests keep their order.
        let folder = self.current_folder().map(|folder| folder.id);
        if let Some(id) = folder {
            let key = key.clone();
            ask(Request::Folders(FolderAsk::Add { id, key }));
        }
        // The chat is shown: the search that would hide it goes.
        if !self.filter.is_empty() && !matches(&title, &self.filter) {
            self.filter.clear();
        }
        notify::info(&trf("“{0}” is in the list of chats", &[&title]));
        self.leave_adding();
        Vec::new()
    }
}

impl Searched {
    pub(super) fn ask(&mut self, request: u64, query: &str) {
        self.request = request;
        self.answered = false;
        ask(Request::SearchChats {
            account: self.account.clone(),
            query: query.to_string(),
            request,
        });
    }
}

/// "@anna" or "5 members", the account with several of them; + or Added.
fn found_row(search: &Searched, chat: &FoundChat) -> TreeRow {
    let details = [chat.detail.as_deref(), search.group.as_deref()];
    let details: Vec<&str> = details.into_iter().flatten().collect();
    let add = RowAction {
        id: "add".to_string(),
        label: None,
        icon: Some("plus".to_string()),
        tooltip: Some(tr("Add")),
        primary: true,
    };
    TreeRow {
        key: ChatKey::new(&search.account, chat.chat).tab(),
        parent: None,
        icon: None,
        label: vec![span(&chat.title)],
        detail: None,
        badge: chat.added.then(|| tr("Added")),
        expanded: false,
        subtitle: (!details.is_empty()).then(|| vec![span(&details.join(" · "))]),
        tags: Vec::new(),
        actions: if chat.added { Vec::new() } else { vec![add] },
        avatar: Some(chat.avatar.clone()),
        badge_tone: Some(Tone::Success),
        label_icons: Vec::new(),
        mention: false,
    }
}
