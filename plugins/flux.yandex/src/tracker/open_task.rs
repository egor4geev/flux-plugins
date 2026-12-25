//! Finding a task: the search over the window's list, Open Task (⌥⇧N) — a live picker — and what
//! both ask Tracker for the text typed: a key, or words of the title.

use std::time::Duration;

use flux_plugin_api::picker::{self, Picker};
use flux_plugin_api::view::{SpanStyle, Tone, span};
use flux_plugin_api::{log, notify, system, timers, tr};

use super::api::{self, Search};
use super::list::my_query;
use super::model::Issue;
use super::{Filter, PickerPurpose, Tracker};
use crate::auth::Auth;
use crate::client::ClientError;
use crate::text as words;
use crate::trouble::Trouble;

/// Tasks the Open Task picker shows at first.
const OPEN_TASK_FIRST: u32 = 50;
/// The search asks Tracker this long after the last key.
const TYPING: Duration = Duration::from_millis(300);

/// The search over the list.
#[derive(Default)]
pub(super) struct Typed {
    pub text: String,
    /// What Tracker found for the text; none — not asked yet.
    pub found: Option<Vec<Issue>>,
    pub trouble: Option<Trouble>,
    timer: Option<u64>,
}

impl Typed {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn waiting(&self) -> bool {
        self.found.is_none() && self.trouble.is_none()
    }

    pub fn timer(&self) -> Option<u64> {
        self.timer
    }

    fn stop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timers::cancel(timer);
        }
    }
}

impl Tracker {
    /// The text of the list's search changed: what's known shows at once, Tracker is asked when
    /// the typing stops.
    pub(super) fn search_typed(&mut self, text: String, auth: &Auth) {
        if self.typed.text == text {
            return;
        }
        self.typed.stop();
        self.typed = Typed {
            text,
            ..Typed::default()
        };
        if !self.typed.is_empty() {
            self.typed.timer = Some(timers::after(TYPING));
        }
        self.render(auth);
    }

    /// The typing stopped.
    pub(super) fn search_now(&mut self, auth: &Auth) {
        self.typed.stop();
        if self.typed.is_empty() {
            return;
        }
        match find_typed(auth, &self.typed.text, api::LIST_FIELDS) {
            Ok(found) => {
                self.typed.found = Some(found);
                self.typed.trouble = None;
            }
            Err(err) => self.typed.trouble = Some(Trouble::of(&err)),
        }
        self.render(auth);
    }

    /// Open Task (⌥⇧N): a live picker over the tasks — mine at once, a key or words searched.
    pub(super) fn open_task_picker(&mut self, auth: &Auth) {
        if auth.headers().is_none() || auth.organization().is_none() {
            notify::info(&tr(
                "Sign in to Yandex and set the organization in the plugin's settings",
            ));
            system::open_settings();
            return;
        }
        let mine = if self.filter == Filter::Mine && self.list.loaded_at.is_some() {
            Ok(self.list.issues.clone())
        } else {
            api::search(
                auth,
                Search::Query(&my_query()),
                OPEN_TASK_FIRST,
                api::PICKER_FIELDS,
            )
            .map(|(issues, _)| issues)
        };
        self.open_task_items = mine.unwrap_or_else(|err| {
            log::warn(&format!("Open Task: {}", err.message()));
            Vec::new()
        });
        let group = tr("My Tasks");
        let id = Picker::new(&tr("Find a task by its key or words"))
            .live()
            .items(
                self.open_task_items
                    .iter()
                    .map(|issue| task_item(issue, &group)),
            )
            .empty_text(&tr("No tasks found"))
            .open();
        self.pickers.insert(id, PickerPurpose::OpenTask);
    }

    pub(super) fn open_task_query(&mut self, id: u64, query: &str, auth: &Auth) {
        let query = query.trim();
        let mine = tr("My Tasks");
        let local = matching(&self.open_task_items, query);
        if query.is_empty() {
            picker::update(id, local.iter().map(|issue| task_item(issue, &mine)), false);
            return;
        }
        picker::update(id, local.iter().map(|issue| task_item(issue, &mine)), true);
        let found = find_typed(auth, query, api::PICKER_FIELDS).unwrap_or_else(|err| {
            log::warn(&format!("Open Task: {}", err.message()));
            Vec::new()
        });
        let found_group = tr("Found");
        let mut items: Vec<picker::Item> =
            local.iter().map(|issue| task_item(issue, &mine)).collect();
        items.extend(
            found
                .iter()
                .filter(|issue| !local.iter().any(|known| known.key == issue.key))
                .map(|issue| task_item(issue, &found_group)),
        );
        picker::update(id, items, false);
    }
}

/// What Open Task asks Tracker for the text typed.
#[derive(Debug, PartialEq)]
pub(super) enum Lookup {
    /// A key: that task.
    Key(String),
    /// Words: a query of the tasks with them in the title, the latest changed first.
    Query(String),
}

/// Open Task's search for the text typed.
pub(super) fn lookup(typed: &str) -> Lookup {
    let typed = typed.trim();
    if words::is_key(typed) {
        Lookup::Key(typed.to_ascii_uppercase())
    } else {
        Lookup::Query(format!(
            "Summary: {} \"Sort by\": Updated DESC",
            words::quote(typed)
        ))
    }
}

/// The tasks Tracker finds for the text typed ([`lookup`]), with `fields` of each.
pub(super) fn find_typed(
    auth: &Auth,
    typed: &str,
    fields: &[&str],
) -> Result<Vec<Issue>, ClientError> {
    let found = match lookup(typed) {
        Lookup::Key(key) => api::search(auth, Search::Keys(&[key]), OPEN_TASK_FIRST, fields),
        Lookup::Query(query) => api::search(auth, Search::Query(&query), OPEN_TASK_FIRST, fields),
    };
    found.map(|(issues, _)| issues)
}

/// The tasks the text typed matches among `issues` (the user's): in the key or the title, in any
/// case; all of them for no text.
pub(super) fn matching<'a>(issues: &'a [Issue], typed: &str) -> Vec<&'a Issue> {
    let lower = typed.trim().to_lowercase();
    issues
        .iter()
        .filter(|issue| {
            lower.is_empty()
                || issue.key.to_lowercase().contains(&lower)
                || issue.summary.to_lowercase().contains(&lower)
        })
        .collect()
}

/// A task as an item of the Open Task picker.
fn task_item(issue: &Issue, group: &str) -> picker::Item {
    picker::item(&issue.key, &issue.summary)
        .spans([
            span(&issue.key).code().tone(Tone::Dim),
            span("  "),
            span(&issue.summary),
        ])
        .detail(issue.status_name())
        .group(group)
}
