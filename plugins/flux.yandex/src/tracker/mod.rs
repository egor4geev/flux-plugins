//! Tracker: the window on the left (lists of tasks; a task's card with its fields, links,
//! comments and history, and a button per agent action of the settings), the same card in a tab of
//! the editor, taking a task to work and
//! the active task, Open Task (⌥⇧N), news by polling, links to tasks.
//!
//! The author's concept (2026-10-14): the card shows links, comments and history; the actions of
//! the `actions` setting are buttons of the card; an action with `start` takes the task to work
//! first in one click — the status, the branch, the task's tabs, the timer, as the `work-*`
//! settings say, no dialog — then Claude gets its prompt filled from the card at once.
//!
//! - [`list`] — the list: its filter, its reading and its view; [`open_task`] — the search over it
//!   and Open Task's picker; [`card`] — the open tasks and where they show; [`card_view`] — how a
//!   task looks; [`input`] — the clicks and the menus.
//! - [`changes`] — a change as Tracker takes it; [`edit`] — changing the task's fields from its card: pickers under the properties, forms.
//! - [`work`] — the actions, taking to work, the active task and its timer, Close and Log Time.
//! - [`source`] — the task source (API 0.6): the user's tasks for another plugin — the bot on the
//!   phone — and its runs of the actions, asking nothing.
//! - [`poll`] — news by polling; [`links`] — `TRACK-142` in code, commits and the chat.
//! - [`api`] and [`model`] — Tracker's API; [`actions`] — the actions and their prompts.

pub mod actions;
pub mod api;
mod card;
pub(crate) mod card_view;
mod changes;
mod edit;
pub mod facts;
pub mod fields;
mod input;
mod links;
mod list;
pub mod model;
mod open_task;
pub(crate) mod poll;
mod source;
mod sync;
pub(crate) mod work;

use std::collections::HashMap;

use flux_plugin_api::automation::{self, TriggerSubscription};
use flux_plugin_api::host::ui;
use flux_plugin_api::view::set_view;
use flux_plugin_api::{CommandContext, Event};

use crate::Intent;
use crate::auth::{Auth, Entry};
use crate::board::model::Me;
use crate::cache::Cache;
use crate::client;
use model::{
    Comment, Component, FieldMeta, Issue, IssueLink, Myself, Named, Priority, Queue, User,
};

/// The window of the manifest.
pub const WINDOW: &str = "tracker";
/// The window of the manifest whose tabs are tasks: `task/TRACK-142`.
const TASK: &str = "task";
/// Storage: the card shows every field of the task, or only the main ones (by default).
const ALL_FIELDS: &str = "card.all-fields";

/// What the list shows.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Filter {
    /// The `my-query` setting.
    Mine,
    Following,
    /// A queue's open tasks.
    Queue(String),
    /// The user's own query.
    Query(String),
}

/// What a picker of the Tracker is for.
enum PickerPurpose {
    OpenTask,
    Filter,
    /// The transitions of a task's status.
    Status(String),
    /// The active task's menu.
    TaskMenu,
    /// The menu of the window's header, over the list.
    WindowMenu,
    /// The menu of a task's card.
    CardMenu(String),
    /// A property of the card being changed.
    Field {
        task: String,
        field: edit::EditField,
    },
    /// One of the other fields of the card being changed: its key in the task.
    OtherField {
        task: String,
        field: String,
    },
}

/// What a form or a text question of the Tracker is for.
enum Asked {
    CustomQuery,
    Close(String),
    LogTime(String),
    /// A deadline of one's own for the task.
    Deadline(String),
    /// Story points of one's own.
    StoryPoints(String),
    Tags(String),
    /// The title and the description.
    EditTask(String),
    /// A value of one's own for one of the other fields: the task, the field's key, how it reads.
    OtherField {
        task: String,
        field: String,
        kind: fields::EditKind,
    },
}

pub struct Tracker {
    // The window.
    shown: bool,
    /// The title of the window's header: the task's key over its card.
    titled: String,
    filter: Filter,
    list: list::List,
    /// The search over the list.
    typed: open_task::Typed,
    /// The open tasks by their keys, and where they show.
    cards: HashMap<String, card::Card>,
    places: card::Places,
    /// What the menus asked of the other parts.
    intents: Vec<Intent>,
    // Background knowledge.
    me: Option<Myself>,
    /// The ids the user goes by in tasks.
    my_ids: Me,
    /// When `me` was read (unix seconds).
    me_saved: i64,
    queues: Vec<Queue>,
    queues_saved: i64,
    /// Tooltips of links by key.
    tooltips: HashMap<String, String>,
    // What's asked of the user.
    pickers: HashMap<u64, PickerPurpose>,
    asked: HashMap<u64, Asked>,
    /// The Open Task picker's initial items: my tasks.
    open_task_items: Vec<Issue>,
    // The work.
    work: work::Work,
    poll: poll::Poll,
    // The cache, the start, the windows.
    /// The account's cache ([`crate::cache`]).
    cache: Cache,
    /// The account the cache and what's known are of; `started` — it's been taken.
    account: Option<String>,
    started: bool,
    /// The background work: one request a step.
    chain: sync::Chain,
    /// This window polls for all ([`crate::lead`]).
    leading: bool,
    /// The leader's news file as last seen, and the news it told.
    news_stamp: Option<std::time::SystemTime>,
    news_seen: i64,
    /// Tasks changed here since the board last heard.
    changed: Vec<String>,
    // What the fields take, read once.
    users: Option<Vec<User>>,
    priorities: Vec<Priority>,
    /// A queue's issue types, by its key.
    issue_types: HashMap<String, Vec<Named>>,
    /// A queue's components, by its key.
    components: HashMap<String, Vec<Component>>,
    /// The system fields (`GET /v3/fields`): their names, types and categories, read once.
    field_meta: Option<Vec<FieldMeta>>,
    /// A queue's own fields, by its key.
    local_fields: HashMap<String, Vec<FieldMeta>>,
    /// The card shows every field of the task, not only the main ones (`card.all-fields`).
    all_fields: bool,
    /// Flux's coding agents as last asked ([`Tracker::read_agents`]), and the board's button
    /// they make with the favorite action: its label and icon.
    agents: actions::Agents,
    favorite_button: (String, String),
    /// Active automation trigger subscriptions (API 0.8); empty means emit nothing.
    trigger_subs: Vec<TriggerSubscription>,
}

impl Tracker {
    pub fn new() -> Self {
        Tracker {
            shown: false,
            titled: String::new(),
            filter: flux_plugin_api::storage::get("filter").unwrap_or(Filter::Mine),
            list: list::List::default(),
            typed: open_task::Typed::default(),
            cards: HashMap::new(),
            places: card::Places::default(),
            intents: Vec::new(),
            me: None,
            my_ids: Me::default(),
            me_saved: 0,
            queues: Vec::new(),
            queues_saved: 0,
            tooltips: HashMap::new(),
            pickers: HashMap::new(),
            asked: HashMap::new(),
            open_task_items: Vec::new(),
            work: work::Work::default(),
            poll: poll::Poll::default(),
            cache: Cache::none(),
            account: None,
            started: false,
            chain: sync::Chain::default(),
            leading: false,
            news_stamp: None,
            news_seen: 0,
            changed: Vec::new(),
            users: None,
            priorities: Vec::new(),
            issue_types: HashMap::new(),
            components: HashMap::new(),
            field_meta: None,
            local_fields: HashMap::new(),
            all_fields: flux_plugin_api::storage::get(ALL_FIELDS).unwrap_or(false),
            agents: actions::Agents::default(),
            favorite_button: (String::new(), "agents".to_string()),
            trigger_subs: Vec::new(),
        }
    }

    /// The start: what the cache has shows at once — the window's content is sent before the
    /// window shows — then the network work runs in the background ([`sync`]).
    pub fn activate(&mut self, auth: &Auth) {
        self.read_agents();
        self.trigger_subs = automation::subscriptions();
        self.work.restore();
        self.poll.read_interval();
        self.use_account(auth);
        self.draw(auth);
        if auth.headers().is_some() {
            self.start();
        }
    }

    /// Updated automation trigger subscriptions from Flux (API 0.8).
    pub fn triggers_changed(&mut self, subs: Vec<TriggerSubscription>) {
        self.trigger_subs = subs;
    }

    pub fn deactivate(&mut self) {
        self.work.save_time();
        self.chain.stop();
    }

    /// New settings: the poll's interval; `my-query` — My Tasks of the new query (cached, then
    /// read). The account's settings come as [`Tracker::auth_changed`].
    pub fn settings_changed(&mut self, auth: &Auth) {
        self.read_agents();
        self.poll.read_interval();
        self.work.show_status_item();
        if self.filter == Filter::Mine && self.filter_query() != self.list.query {
            if !self.load_cached_list() {
                self.list.issues.clear();
                self.list.total = 0;
            }
            self.list.stale = true;
            self.list.next_try = 0;
            if self.shown {
                self.render(auth);
                self.queue_list_first();
            }
        }
    }

    /// A sign-in, a sign-out, another organization (and the start, which has taken the account
    /// already): another account's cache shows, then its network work.
    pub fn auth_changed(&mut self, auth: &Auth) {
        if !self.use_account(auth) {
            return;
        }
        self.chain.stop();
        if auth.headers().is_some() {
            self.start();
        } else {
            links::clear();
        }
        self.render(auth);
        self.read_tabs(auth);
    }

    /// Forgets what was known of the account.
    fn forget(&mut self) {
        self.me = None;
        self.my_ids = Me::default();
        self.me_saved = 0;
        self.queues.clear();
        self.queues_saved = 0;
        self.tooltips.clear();
        self.users = None;
        self.priorities.clear();
        self.issue_types.clear();
        self.components.clear();
        self.field_meta = None;
        self.local_fields.clear();
        self.poll.reset();
        self.list = list::List {
            stale: true,
            generation: self.list.generation + 1,
            ..list::List::default()
        };
        self.typed = open_task::Typed::default();
        self.forget_cards();
        self.news_stamp = None;
        self.news_seen = 0;
        links::clear();
    }

    pub fn run_command(&mut self, command: &str, context: &CommandContext, auth: &Auth) {
        match command {
            "open-task" => self.open_task_picker(auth),
            "close-task" => self.close_active(auth),
            "show-task" => match self.work.active_key() {
                Some(key) => self.open_card(&key, auth),
                None => self.no_active_task(),
            },
            "open-in-browser" => {
                let key = self.work.active_key().or_else(|| self.card_key());
                match key {
                    Some(key) => open_in_browser(&key),
                    None => self.no_active_task(),
                }
            }
            "log-time" => match self.work.active_key() {
                Some(key) => self.ask_log_time(&key, auth),
                None => self.no_active_task(),
            },
            "toggle-timer" => self.work.toggle_timer(),
            "discuss-task" => {
                let key = self.work.active_key().or_else(|| self.card_key());
                match key {
                    Some(key) => self.discuss(&key, auth),
                    None => self.no_active_task(),
                }
            }
            "refresh-tasks" => {
                self.list.stale = true;
                self.list.next_try = 0;
                self.load_list(auth);
                if let Some(key) = self.card_key() {
                    self.load_card(&key, auth);
                }
                self.render(auth);
            }
            "task-menu" => self.task_menu(),
            "open-notified-task" => {
                if let Some(key) = context.argument.as_deref() {
                    self.open_card(key, auth);
                }
            }
            _ => {}
        }
    }

    /// Everything the sign-in and the board don't claim: the window, links, Git, its
    /// own timers, dialogs and pickers, another plugin's queries for tasks.
    pub fn on_event(&mut self, event: Event, auth: &Auth) {
        match event {
            // Shown (again — Flux repeats it for a window open at the start): what's there shows
            // at once; the list is read in the background only if it isn't fresh.
            Event::ToolWindowShown(window) if self.owns_window(&window) => {
                self.window_shown(&window, auth)
            }
            Event::ToolWindowHidden(window) => self.window_hidden(&window),
            Event::TabClosed(window) => self.tab_closed(&window),
            Event::Ui(input) if self.owns_window(&input.window) => self.on_ui(input, auth),
            Event::PickerQuery((id, query)) => {
                if matches!(self.pickers.get(&id), Some(PickerPurpose::OpenTask)) {
                    self.open_task_query(id, &query, auth);
                }
            }
            Event::PickerChosen((id, key)) => {
                if let Some(purpose) = self.pickers.remove(&id) {
                    self.picked(purpose, key, auth);
                }
            }
            Event::FormAnswered((id, values)) => {
                if let Some(asked) = self.asked.remove(&id) {
                    self.form_answered(asked, values, auth);
                }
            }
            Event::TextAnswered((id, text)) => {
                if let (Some(Asked::CustomQuery), Some(text)) = (self.asked.remove(&id), text) {
                    let text = text.trim().to_string();
                    if !text.is_empty() {
                        self.set_filter(Filter::Query(text), auth);
                    }
                }
            }
            Event::GitDone((id, result)) => self.git_done(id, result, auth),
            Event::TaskQuery(query) => self.task_query(query, auth),
            Event::Timer(id) if self.chain.timer() == Some(id) => self.run_step(auth),
            Event::Timer(id) if self.work.tick_timer() == Some(id) => {
                self.work.tick();
                self.render(auth);
            }
            Event::Timer(id) if self.typed.timer() == Some(id) => self.search_now(auth),
            Event::LinkActivated((_, text)) => self.open_card(&text.to_ascii_uppercase(), auth),
            Event::LinkHovered((request, _, text)) => self.describe_link(request, &text, auth),
            _ => {}
        }
    }

    /// Shows the content of what is in sight: the window, the tasks' tabs.
    pub fn render(&mut self, auth: &Auth) {
        if self.shown {
            self.draw(auth);
        }
        for key in &self.places.shown {
            set_view(&card::tab_window(key), self.tab_view(key, auth));
        }
    }

    /// Sends the window's content, shown or not: at the start the cached list is there before
    /// the window opens.
    fn draw(&mut self, auth: &Auth) {
        let ready = auth.entry() == Entry::Ready;
        let side = self.places.side.clone().filter(|_| ready);
        let (title, root) = match side {
            Some(key) => (key.clone(), self.side_view(&key)),
            None => (String::new(), self.list_view(auth)),
        };
        if self.titled != title {
            ui::set_title(WINDOW, &title);
            self.titled = title;
        }
        set_view(WINDOW, root);
    }

    /// What the menus asked of the other parts since the last call.
    pub fn take_intents(&mut self) -> Vec<Intent> {
        std::mem::take(&mut self.intents)
    }

    /// Available coding agents or the default agent changed: asked again, the card re-rendered if
    /// open.
    pub fn agents_changed(&mut self, auth: &Auth) {
        self.read_agents();
        self.render(auth);
    }

    /// The favorite action (`actions`, `favorite`; else the first one) on the task: the board's
    /// button. Opens Settings → Agents if no coding agent is enabled.
    pub fn run_favorite(&mut self, key: &str, auth: &Auth) {
        let actions = actions::actions();
        if let Some(action) = actions::favorite(&actions).cloned() {
            // `run_action` asks Flux of the agents again and opens Settings → Agents without one.
            self.run_action(key, action, work::Caller::User, auth);
        }
    }

    /// The favorite action's label and icon for the board's card button, as last computed: the
    /// board asks after every event, Flux is asked only when its agents or the settings change.
    pub fn favorite_action_button(&self) -> (&str, &str) {
        (&self.favorite_button.0, &self.favorite_button.1)
    }

    /// Asks Flux of its agents and recomputes the board's button: at the start, on
    /// `AgentsChanged`, on new settings (the actions) and before an action runs.
    fn read_agents(&mut self) {
        self.agents = actions::Agents::read();
        self.favorite_button = actions::favorite_button(&actions::actions(), &self.agents);
    }

    /// The keys of the tasks the Tracker changed since the last call (a transition, taking to
    /// work, a comment): the board refreshes their cards.
    pub fn take_changed_tasks(&mut self) -> Vec<String> {
        std::mem::take(&mut self.changed)
    }

    fn no_active_task(&self) {
        flux_plugin_api::notify::info(&flux_plugin_api::tr(
            "No task is in work: open one with ⌥⇧N",
        ));
    }

    /// The task with what a prompt needs: from the open card when it's the task, else fetched.
    fn task_data(
        &mut self,
        key: &str,
        auth: &Auth,
    ) -> Result<(Issue, Vec<IssueLink>, Vec<Comment>), client::ClientError> {
        if let Some(card) = self.cards.get(key)
            && let Some(issue) = &card.issue
        {
            return Ok((issue.clone(), card.links.clone(), card.comments.clone()));
        }
        let issue = api::issue(auth, key)?;
        let links = api::links(auth, key).unwrap_or_default();
        let comments = api::comments(auth, key).unwrap_or_default();
        Ok((issue, links, comments))
    }

    pub(crate) fn mark_changed(&mut self, key: &str) {
        if !self.changed.iter().any(|known| known == key) {
            self.changed.push(key.to_string());
        }
        self.list.stale = true;
        self.list.next_try = 0;
        self.tooltips.remove(key);
        self.quiet(key);
    }
}

/// The task's page in Tracker, in the browser.
fn open_in_browser(key: &str) {
    if let Err(err) = flux_plugin_api::system::open_url(&client::web_url(key)) {
        flux_plugin_api::log::warn(&err);
    }
}
