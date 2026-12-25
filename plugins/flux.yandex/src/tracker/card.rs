//! The open tasks: the card in the Tracker window (with the way back through the tasks opened from
//! one another) and the cards in tabs of their own; what each has read, the comment being written
//! in it. A card is kept while something shows it or its comment isn't sent.

use flux_plugin_api::host::ui;
use flux_plugin_api::view::open_tab;
use flux_plugin_api::{log, notify, tr};

use super::model::{ChangelogEntry, Comment, FieldMeta, Issue, IssueLink};
use super::{TASK, Tracker, WINDOW, api};
use crate::auth::Auth;
use crate::trouble::Trouble;

/// Changes a page of the history shows.
const HISTORY_PAGE: u32 = 50;

/// The tabs under the card's links.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Comments,
    History,
}

/// The card of a task.
pub(super) struct Card {
    pub issue: Option<Issue>,
    pub links: Vec<IssueLink>,
    pub comments: Vec<Comment>,
    pub history: Vec<ChangelogEntry>,
    pub history_loaded: bool,
    pub history_more: bool,
    pub tab: Tab,
    pub trouble: Option<Trouble>,
    /// The comment being written.
    pub draft: String,
}

impl Card {
    fn new() -> Self {
        Card {
            issue: None,
            links: Vec::new(),
            comments: Vec::new(),
            history: Vec::new(),
            history_loaded: false,
            history_more: false,
            tab: Tab::Comments,
            trouble: None,
            draft: String::new(),
        }
    }
}

/// Where the cards are.
#[derive(Default)]
pub(super) struct Places {
    /// The card in the Tracker window; none — the list.
    pub side: Option<String>,
    /// The tasks the side's one was opened from, the nearest last.
    trail: Vec<String>,
    /// The tasks with a tab, and those of them in sight, the last shown at the end.
    tabs: Vec<String>,
    pub shown: Vec<String>,
}

impl Places {
    fn hold(&self, key: &str) -> bool {
        let has = |keys: &[String]| keys.iter().any(|known| known == key);
        self.side.as_deref() == Some(key) || has(&self.trail) || has(&self.tabs)
    }
}

fn take_out(keys: &mut Vec<String>, key: &str) {
    keys.retain(|known| known != key);
}

/// The task a window shows by its name: "task/TRACK-1".
fn tab_key(window: &str) -> Option<&str> {
    window.strip_prefix(TASK)?.strip_prefix('/')
}

/// The window of a task's tab.
pub(super) fn tab_window(key: &str) -> String {
    format!("{TASK}/{key}")
}

impl Tracker {
    /// The Tracker's own window, or a tab of a task.
    pub(super) fn owns_window(&self, window: &str) -> bool {
        window == WINDOW || tab_key(window).is_some()
    }

    /// The task `window` shows.
    pub(super) fn task_in(&self, window: &str) -> Option<String> {
        match tab_key(window) {
            Some(key) => Some(key.to_string()),
            None => self.places.side.clone(),
        }
    }

    /// The task before the user: of a tab in sight, else of the window.
    pub(super) fn card_key(&self) -> Option<String> {
        self.places
            .shown
            .last()
            .or(self.places.side.as_ref())
            .cloned()
    }

    /// The task as last read.
    pub(super) fn issue_of(&self, key: &str) -> Option<Issue> {
        self.cards.get(key)?.issue.clone()
    }

    /// The task's card: in a tab when tasks are read in tabs now, else in the Tracker window (the
    /// board's click, a link, a notification).
    pub fn open_card(&mut self, key: &str, auth: &Auth) {
        if self.places.shown.is_empty() {
            self.open_beside(key, auth);
        } else {
            self.open_in_tab(key, auth);
        }
    }

    pub(super) fn open_beside(&mut self, key: &str, auth: &Auth) {
        if let Some(before) = self.places.side.replace(key.to_string())
            && before != key
        {
            self.places.trail.push(before);
        }
        self.tidy();
        if !self.shown {
            ui::show(WINDOW);
            self.shown = true;
        }
        self.read_card(key, auth);
    }

    pub(super) fn open_in_tab(&mut self, key: &str, auth: &Auth) {
        let known = self.places.tabs.iter().any(|tab| tab == key);
        if !known {
            self.places.tabs.push(key.to_string());
        }
        self.cards.entry(key.to_string()).or_insert_with(Card::new);
        open_tab(TASK, key, key, true);
        self.tab_shown(key, auth);
    }

    /// A click on "back": the task this one was opened from, else the list.
    pub(super) fn back(&mut self, auth: &Auth) {
        self.places.side = self.places.trail.pop();
        self.tidy();
        if self.places.side.is_none() && self.list.stale {
            self.load_list(auth);
        }
        self.render(auth);
    }

    /// The task leaves the window for a tab of its own.
    pub(super) fn move_to_tab(&mut self, key: &str, auth: &Auth) {
        self.places.side = None;
        self.places.trail.clear();
        self.open_in_tab(key, auth);
        if self.shown && self.list_due(crate::time::now()) {
            self.queue_list_first();
        }
    }

    pub(super) fn window_shown(&mut self, window: &str, auth: &Auth) {
        if let Some(key) = tab_key(window) {
            // One Flux brought back with the project isn't known yet.
            let key = key.to_string();
            if !self.places.tabs.contains(&key) {
                self.places.tabs.push(key.clone());
            }
            return self.tab_shown(&key, auth);
        }
        self.shown = true;
        self.render(auth);
        if self.places.side.is_none() && self.list_due(crate::time::now()) {
            self.queue_list_first();
        }
    }

    fn tab_shown(&mut self, key: &str, auth: &Auth) {
        let already = self.places.shown.last().is_some_and(|shown| shown == key);
        take_out(&mut self.places.shown, key);
        self.places.shown.push(key.to_string());
        let read = self.cards.get(key).is_some_and(|card| card.issue.is_some());
        if read && already {
            self.render(auth);
        } else {
            self.read_card(key, auth);
        }
    }

    pub(super) fn window_hidden(&mut self, window: &str) {
        match tab_key(window) {
            Some(key) => take_out(&mut self.places.shown, key),
            None => self.shown = false,
        }
    }

    pub(super) fn tab_closed(&mut self, window: &str) {
        if let Some(key) = tab_key(window) {
            take_out(&mut self.places.shown, key);
            take_out(&mut self.places.tabs, key);
            self.tidy();
        }
    }

    /// Another account: its tasks aren't the ones before; the tabs stay, to be read again.
    pub(super) fn forget_cards(&mut self) {
        self.places.side = None;
        self.places.trail.clear();
        self.cards.clear();
    }

    /// The tabs in sight, read after a sign-in.
    pub(super) fn read_tabs(&mut self, auth: &Auth) {
        for key in self.places.shown.clone() {
            self.read_card(&key, auth);
        }
    }

    /// Drops the cards nothing shows, but not a comment being written.
    fn tidy(&mut self) {
        let places = &self.places;
        self.cards
            .retain(|key, card| places.hold(key) || !card.draft.trim().is_empty());
    }

    /// Shows the card as it's known, then reads the task and shows it again.
    pub(super) fn read_card(&mut self, key: &str, auth: &Auth) {
        self.cards.entry(key.to_string()).or_insert_with(Card::new);
        self.render(auth);
        self.load_card(key, auth);
        self.render(auth);
    }

    /// Loads the card's task, its links and comments (the history when its tab opens).
    pub(super) fn load_card(&mut self, key: &str, auth: &Auth) {
        if auth.headers().is_none() || !self.cards.contains_key(key) {
            return;
        }
        let result = api::issue(auth, key);
        if let Ok(issue) = &result {
            let queue = issue.queue.as_ref().and_then(|queue| queue.key.clone());
            self.learn_fields(queue.as_deref(), auth);
        }
        let Some(card) = self.cards.get_mut(key) else {
            return;
        };
        match result {
            Ok(issue) => {
                card.issue = Some(issue);
                card.trouble = None;
                card.links = api::links(auth, key).unwrap_or_default();
                card.comments = api::comments(auth, key).unwrap_or_default();
                card.history_loaded = false;
                card.history.clear();
                if card.tab == Tab::History {
                    self.load_history(key, auth, false);
                }
            }
            Err(err) => card.trouble = Some(Trouble::of(&err)),
        }
    }

    /// The history's first page, or the next one (`more`).
    pub(super) fn load_history(&mut self, key: &str, auth: &Auth, more: bool) {
        let Some(card) = self.cards.get_mut(key) else {
            return;
        };
        let after = more
            .then(|| card.history.last().map(|entry| entry.id.clone()))
            .flatten();
        match api::changelog(auth, key, after.as_deref(), HISTORY_PAGE) {
            Ok(entries) => {
                card.history_more = entries.len() as u32 >= HISTORY_PAGE;
                if !more {
                    card.history.clear();
                }
                card.history.extend(entries);
            }
            Err(err) => {
                notify::warning(&tr("Couldn't read the history"), Some(&err.message()));
                card.history_more = false;
            }
        }
        card.history_loaded = true;
    }

    pub(super) fn show_tab(&mut self, key: &str, tab: Tab, auth: &Auth) {
        let Some(card) = self.cards.get_mut(key) else {
            return;
        };
        card.tab = tab;
        let unread = tab == Tab::History && !card.history_loaded;
        self.render(auth);
        if unread {
            self.load_history(key, auth, false);
            self.render(auth);
        }
    }

    pub(super) fn draft_changed(&mut self, key: &str, text: String, auth: &Auth) {
        let Some(card) = self.cards.get_mut(key) else {
            return;
        };
        let was_empty = card.draft.trim().is_empty();
        card.draft = text;
        if was_empty != card.draft.trim().is_empty() {
            self.render(auth);
        }
    }

    pub(super) fn send_comment(&mut self, key: &str, auth: &Auth) {
        let Some(text) = self
            .cards
            .get(key)
            .map(|card| card.draft.trim().to_string())
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        match api::add_comment(auth, key, &text) {
            Ok(comment) => {
                if let Some(card) = self.cards.get_mut(key) {
                    card.draft.clear();
                    card.comments.push(comment);
                    card.history_loaded = false;
                }
                self.mark_changed(key);
            }
            Err(err) => {
                notify::warning(&tr("Couldn't send the comment"), Some(&err.message()));
            }
        }
        self.render(auth);
    }

    /// The fields the task can have: the system ones and its queue's own, as far as they're read.
    pub(super) fn metas_of(&self, issue: &Issue) -> Vec<FieldMeta> {
        let mut metas = self.field_meta.clone().unwrap_or_default();
        if let Some(queue) = issue.queue.as_ref().and_then(|queue| queue.key.as_ref())
            && let Some(local) = self.local_fields.get(queue)
        {
            metas.extend(local.iter().cloned());
        }
        metas
    }

    /// Reads what the fields of a task of `queue` are, once: the system ones and the queue's own.
    /// Without them the card still shows the values, named by their ids.
    fn learn_fields(&mut self, queue: Option<&str>, auth: &Auth) {
        if self.field_meta.is_none() {
            match api::fields(auth) {
                Ok(metas) => {
                    self.save_fields(&metas);
                    self.field_meta = Some(metas);
                }
                Err(err) => {
                    log::warn(&format!("Fields: {}", err.message()));
                    self.field_meta = Some(Vec::new());
                }
            }
        }
        if let Some(queue) = queue
            && !self.local_fields.contains_key(queue)
        {
            let local = api::local_fields(auth, queue).unwrap_or_else(|err| {
                log::warn(&format!("Fields of {queue}: {}", err.message()));
                Vec::new()
            });
            self.local_fields.insert(queue.to_string(), local);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_names_its_task() {
        assert_eq!(tab_key("task/TRACK-1"), Some("TRACK-1"));
        assert_eq!(tab_key(&tab_window("WEB-7")), Some("WEB-7"));
        assert_eq!(tab_key("tracker"), None);
        assert_eq!(tab_key("task"), None);
    }

    #[test]
    fn a_card_is_held_by_the_window_its_way_back_and_the_tabs() {
        let places = Places {
            side: Some("A-1".into()),
            trail: vec!["A-2".into()],
            tabs: vec!["A-3".into()],
            shown: Vec::new(),
        };
        assert!(["A-1", "A-2", "A-3"].iter().all(|key| places.hold(key)));
        assert!(!places.hold("A-4"));
    }
}
