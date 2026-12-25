//! The Tracker window's list: which tasks it shows ([`Filter`]), reading them, and the window with
//! the list — the search, the filter, the tasks by status (those that wait for the user first), the
//! task in work at the bottom; empty, failed, signed out.

use flux_plugin_api::picker::{self, Picker};
use flux_plugin_api::view::*;
use flux_plugin_api::{storage, tr, trf};

use super::api::{self, Search};
use super::model::{Issue, StatusKind};
use super::open_task::matching;
use super::{Filter, PickerPurpose, Tracker, WINDOW, facts};
use crate::auth::Auth;
use crate::board;
use crate::settings::{self, MY_QUERY};
use crate::trouble::Trouble;
use crate::{entry, text as words, time};

/// The ids of the list's parts that other code names.
pub(super) const FILTER: &str = "filter";
pub(super) const MORE: &str = "more";
/// The trees of tasks: `tasks-<generation>`.
pub(super) const TASKS: &str = "tasks-";
/// A task's row: `task:TRACK-1`.
pub(super) const TASK_ROW: &str = "task:";

/// The list of tasks.
#[derive(Default)]
pub(super) struct List {
    pub issues: Vec<Issue>,
    pub total: u32,
    /// Nothing to show: why (else a failed refresh is [`List::problem`], over the tasks shown).
    pub error: Option<Trouble>,
    /// A refresh failed: the tasks shown are older; why, quietly over them.
    pub problem: Option<Trouble>,
    pub loaded_at: Option<i64>,
    pub loading: bool,
    /// Load again before showing.
    pub stale: bool,
    /// The query the tasks are of.
    pub query: String,
    /// When they were read (here, or by the window that cached them).
    pub saved: i64,
    /// The cache's file of the list as last read or written here: another window's write
    /// changes it.
    pub stamp: Option<std::time::SystemTime>,
    /// A failed list isn't read again before this.
    pub next_try: i64,
    /// A new filter gives the tree a new id: it starts from the top.
    pub generation: u32,
}

/// The query of My Tasks: the `my-query` setting.
pub(super) fn my_query() -> String {
    settings::text(MY_QUERY).unwrap_or_else(|| "Assignee: me() Resolution: empty()".to_string())
}

/// Tasks under a heading.
struct Group<'a> {
    name: String,
    tasks: Vec<&'a Issue>,
}

/// The tasks by status, those in progress first; before them — the ones that `wait` for the
/// user, under the name of their own.
fn groups<'a>(
    issues: impl IntoIterator<Item = &'a Issue>,
    waiting: &str,
    waits: impl Fn(&Issue) -> bool,
) -> Vec<Group<'a>> {
    let mut first = Vec::new();
    let mut rest: Vec<(StatusKind, Group)> = Vec::new();
    for issue in issues {
        if waits(issue) {
            first.push(issue);
            continue;
        }
        let name = issue.status_name();
        match rest.iter_mut().find(|(_, group)| group.name == name) {
            Some((_, group)) => group.tasks.push(issue),
            None => rest.push((
                issue.status_kind(),
                Group {
                    name: name.to_string(),
                    tasks: vec![issue],
                },
            )),
        }
    }
    rest.sort_by_key(|(kind, _)| *kind);
    let first = (!first.is_empty()).then(|| Group {
        name: waiting.to_string(),
        tasks: first,
    });
    first
        .into_iter()
        .chain(rest.into_iter().map(|(_, group)| group))
        .collect()
}

impl Tracker {
    pub(super) fn filter_query(&self) -> String {
        match &self.filter {
            Filter::Mine => my_query(),
            Filter::Following => {
                "Followers: me() Resolution: empty() \"Sort by\": Updated DESC".to_string()
            }
            Filter::Queue(key) => {
                format!("Queue: {key} Resolution: empty() \"Sort by\": Updated DESC")
            }
            Filter::Query(query) => query.clone(),
        }
    }

    fn filter_title(&self) -> String {
        match &self.filter {
            Filter::Mine => tr("My Tasks"),
            Filter::Following => tr("Following"),
            Filter::Queue(key) => self
                .queues
                .iter()
                .find(|queue| queue.key == *key)
                .map(|queue| format!("{} · {}", queue.name, queue.key))
                .unwrap_or_else(|| key.clone()),
            Filter::Query(query) => words::ellipsis(query, 32),
        }
    }

    /// Reads the filter's list (only the fields it shows) and keeps it in the cache. A failure
    /// keeps the tasks shown, with a quiet line of why; only an empty list says it instead.
    pub(super) fn load_list(&mut self, auth: &Auth) {
        if auth.headers().is_none() || auth.organization().is_none() {
            return;
        }
        let query = self.filter_query();
        if self.list.query != query && !self.load_cached_list() {
            self.list.issues.clear();
            self.list.total = 0;
            self.list.query = query.clone();
            self.list.loaded_at = None;
        }
        self.list.loading = true;
        self.render(auth);
        let now = time::now();
        match api::search(auth, Search::Query(&query), api::PAGE, api::LIST_FIELDS) {
            Ok((issues, total)) => {
                self.list.issues = issues;
                self.list.total = total;
                self.list.error = None;
                self.list.problem = None;
                self.list.query = query;
                self.list.saved = now;
                self.list.loaded_at = Some(now);
                self.list.next_try = 0;
                self.list.stale = false;
                self.save_list();
            }
            Err(err) => {
                let trouble = Some(Trouble::of(&err));
                match self.list.loaded_at {
                    Some(_) => self.list.problem = trouble,
                    None => self.list.error = trouble,
                }
                self.list_failed(now, &err);
            }
        }
        self.list.loading = false;
    }

    /// Another filter: its cached tasks at once, then read (unless another window just did).
    pub(super) fn set_filter(&mut self, filter: Filter, auth: &Auth) {
        storage::set("filter", &filter);
        self.filter = filter;
        self.list.generation += 1;
        self.list.next_try = 0;
        self.list.problem = None;
        if self.load_cached_list() {
            self.render(auth);
            if !self.list_due(time::now()) {
                return;
            }
        } else {
            self.list.issues.clear();
            self.list.total = 0;
            self.list.error = None;
        }
        self.load_list(auth);
        self.render(auth);
    }

    /// The filter's menu: my tasks, the ones followed, a query; then the queues.
    pub(super) fn filter_picker(&mut self) {
        let current = match &self.filter {
            Filter::Mine => "mine".to_string(),
            Filter::Following => "following".to_string(),
            Filter::Queue(key) => format!("queue:{key}"),
            Filter::Query(_) => "query".to_string(),
        };
        let item = |key: &str, label: &str, icon: &str| {
            picker::item(key, label).icon(if key == current { "check" } else { icon })
        };
        let queues = tr("Queues");
        let mut menu = Picker::menu()
            .item(item("mine", &tr("My Tasks"), "checklist"))
            .item(item("following", &tr("Following"), "eye"))
            .item(item("query", &tr("Query…"), "filter"));
        for queue in &self.queues {
            menu = menu.item(
                item(&format!("queue:{}", queue.key), &queue.name, "hash")
                    .detail(&queue.key)
                    .group(&queues),
            );
        }
        let id = menu.under(WINDOW, FILTER).open();
        self.pickers.insert(id, PickerPurpose::Filter);
    }

    // --- The view ---

    pub(super) fn list_view(&self, auth: &Auth) -> Element {
        if let Some(entry) = entry::view(&auth.entry(), None) {
            return column("root", [entry]);
        }
        let mut children = vec![self.list_tools()];
        if let Some(trouble) = &self.list.error {
            let again = button("retry", &tr("Try Again"))
                .icon("refresh")
                .busy(self.list.loading);
            children.push(entry::state(
                "warning",
                &trouble.title,
                &trouble.hint,
                Some(again),
            ));
            return column("root", children);
        }
        children.push(bar(
            "search-bar",
            [search_field(
                "search",
                &self.typed.text,
                &tr("A key or words"),
            )],
        ));
        if self.typed.is_empty() {
            children.push(row(
                "filter-row",
                [button(FILTER, &self.filter_title())
                    .look(Look::Menu)
                    .primary()
                    .tooltip(&tr("Which tasks to show"))
                    .into()],
            ));
            children.extend(
                self.list.problem.as_ref().map(|trouble| {
                    note("problem", &trf("Couldn't refresh: {0}", &[&trouble.title]))
                }),
            );
            children.push(self.tasks());
        } else {
            children.push(self.found());
        }
        children.extend(self.foot());
        column("root", children)
    }

    /// The buttons of the window's header.
    fn list_tools(&self) -> Element {
        toolbar(
            "toolbar",
            [
                icon_button("open-board", "icons/board.svg", &tr("Open Task Board")),
                entry::refresh_button("refresh", &tr("Refresh"), self.list.loading),
                icon_button(MORE, "more", &tr("More")),
            ],
        )
    }

    fn tasks(&self) -> Element {
        if !self.list.issues.is_empty() {
            return self.tree(self.list.issues.iter());
        }
        if self.list.loading || self.list.loaded_at.is_none() {
            // Not read yet (nothing cached): a progress, never "no tasks".
            return middle("loading", 200, [progress("loading-bar", None)]);
        }
        let words = match &self.filter {
            Filter::Mine => tr("No open tasks of yours"),
            _ => tr("No tasks"),
        };
        entry::state(
            "check-circle",
            &words,
            &tr("Find a task by its key or open the board."),
            Some(button("open-board", &tr("Open the Board"))),
        )
    }

    /// The tasks of the list that match the search, then what Tracker found.
    fn all_found(&self) -> Vec<&Issue> {
        let known = matching(&self.list.issues, &self.typed.text);
        let found = self.typed.found.iter().flatten();
        let more = found.filter(|issue| !known.iter().any(|own| own.key == issue.key));
        known.iter().copied().chain(more).collect()
    }

    /// The task ↵ in the search opens: the first one it shows.
    pub(super) fn first_found(&self) -> Option<String> {
        let groups = groups(self.all_found(), "", |_| false);
        let first = groups.first()?.tasks.first()?;
        Some(first.key.clone())
    }

    /// The search: what it found, or why there is nothing.
    fn found(&self) -> Element {
        let all = self.all_found();
        if !all.is_empty() {
            return self.tree(all);
        }
        if self.typed.waiting() {
            return middle("searching", 200, [progress("searching-bar", None)]);
        }
        match &self.typed.trouble {
            Some(trouble) => entry::state(
                "warning",
                &trouble.title,
                &trouble.hint,
                Some(button("search-again", &tr("Try Again")).icon("refresh")),
            ),
            None => entry::state(
                "search",
                &tr("No tasks found"),
                &tr("Try the whole key or another word."),
                None,
            ),
        }
    }

    fn tree<'a>(&self, issues: impl IntoIterator<Item = &'a Issue>) -> Element {
        let searching = !self.typed.is_empty();
        let mine = self.filter == Filter::Mine && !searching;
        let waits = |issue: &Issue| {
            mine && issue
                .pending_reply_from
                .iter()
                .any(|person| self.my_ids.is(person))
        };
        let language = flux_plugin_api::host::i18n::language();
        let now = time::now();
        let today = facts::today(now, time::offset_at(now));
        let active = self.work.active_key();
        let mut tree = Tree::new();
        for group in groups(issues, &tr("Waiting for your reply"), waits) {
            let name = match group.name.is_empty() {
                true => tr("No status"),
                false => group.name,
            };
            let heading = tree.add(RowSpec::new(&format!("status:{name}"), &name).expanded());
            for issue in group.tasks {
                let working = active.as_deref() == Some(issue.key.as_str());
                tree.add_child(heading, task_row(issue, working, today, &language));
            }
        }
        let id = match searching {
            true => format!("{TASKS}found"),
            false => format!("{TASKS}{}", self.list.generation),
        };
        tree.into_element(&id).look(Look::Wrapped)
    }

    /// The task in work; how many tasks aren't shown.
    fn foot(&self) -> Option<Element> {
        let mut parts = Vec::new();
        if let Some(active) = self.work.active() {
            parts.push(
                button(
                    "active-task",
                    &format!("{} · {}", active.key, self.work.reading()),
                )
                .icon("clock")
                .look(Look::Quiet)
                .tooltip(&active.summary)
                .into(),
            );
        }
        let shown = self.list.issues.len();
        if self.typed.is_empty() && self.list.total as usize > shown {
            parts.push(spacer("foot-space"));
            parts.push(note(
                "count",
                &trf("{0} of {1}", &[&shown, &self.list.total]),
            ));
        }
        (!parts.is_empty()).then(|| footer("foot", parts))
    }
}

/// A task of the list: the key and how urgent it is, the deadline at the right, the title.
fn task_row(issue: &Issue, working: bool, today: facts::Day, language: &str) -> RowSpec {
    let mut label = vec![span(&issue.key).code()];
    label.extend(
        facts::priority_arrow(issue).map(|(arrow, tone)| span(&format!("  {arrow}")).tone(tone)),
    );
    let mut row = RowSpec::spans(&format!("{TASK_ROW}{}", issue.key), label)
        .subtitle(vec![span(&issue.summary)]);
    if let Some((date, tone)) = issue
        .deadline
        .as_deref()
        .and_then(|deadline| facts::deadline_value(deadline, today, language))
    {
        row = row.tag(&date, tone);
    }
    match working {
        true => row.label_icon("clock"),
        false => row,
    }
}

/// The board's window, brought forward.
pub(super) fn show_board() {
    flux_plugin_api::host::ui::show(board::WINDOW);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::model::Named;

    fn issue(key: &str, status: &str, kind: &str) -> Issue {
        let named = |name: &str| {
            Some(Named {
                key: Some(name.into()),
                display: name.into(),
                ..Named::default()
            })
        };
        Issue {
            key: key.into(),
            status: named(status),
            status_type: named(kind),
            ..Issue::default()
        }
    }

    #[test]
    fn groups_by_status_with_the_waiting_ones_first() {
        let issues = [
            issue("A-1", "Open", "new"),
            issue("A-2", "Review", "inProgress"),
            issue("A-3", "Open", "new"),
            issue("A-4", "Closed", "done"),
            issue("A-5", "Open", "new"),
        ];
        let groups = groups(&issues, "Waiting", |issue| issue.key == "A-5");
        let shown: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|group| {
                let keys = group.tasks.iter().map(|task| task.key.as_str()).collect();
                (group.name.as_str(), keys)
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Waiting", vec!["A-5"]),
                ("Review", vec!["A-2"]),
                ("Open", vec!["A-1", "A-3"]),
                ("Closed", vec!["A-4"]),
            ]
        );
    }
}
