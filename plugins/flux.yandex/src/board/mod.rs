//! The board of tasks (agent F2), an editor tab (`board`, `location = "editor"`), as boards are in
//! Tracker: the user's boards (`GET /v3/boards`, the last one remembered), the board's columns —
//! the statuses each takes — side by side, the cards of the board's tasks (key, title, type,
//! priority, assignee; the active task marked); the toolbar: the board (a menu badge → a picker),
//! Only Mine, the favorite action's button (the selected card, as the Tracker says it is named),
//! Refresh, Open in Browser; the tab's title "Board: <name>" (`ui.set-title`). A chosen card opens
//! in the Tracker window ([`crate::Intent::OpenCard`]); its button takes it to work
//! ([`crate::Intent::RunFavorite`]). Scrum boards — the current sprint.
//!
//! The board loads when its tab shows (`open-board` opens it), refreshes every two minutes while
//! it's shown and when the Tracker changes a task on it; requests go one at a time (Tracker's
//! limits) and block only the plugin. Only Mine filters here, by the user's ids from
//! `GET /v3/myself`; the board's choice, the favorite boards (☆ in the toolbar: first in the
//! board's menu) and Only Mine are kept in the plugin's storage. The tab opens the board chosen
//! last, else the first favorite, else the most recently changed one.
//!
//! The filters (part 10.5, [`filter`]): a menu badge per facet opens the values the board's tasks
//! have, with how many tasks have each; a choice adds the value or takes it away, and the menu
//! opens again for the next one (Esc closes it), as a dropdown of checkboxes; words of the key or
//! the title filter as they're typed. Each board keeps its filter, and its saved filters — named
//! (Save Current Filter…), chosen or deleted in the saved filters' menu — in the plugin's storage.
//!
//! The cache ([`crate::cache`]): the boards, and each board read — its columns, its sprint, its
//! tasks (only the fields a card and the filters use). The tab shows the cached board at once and
//! refreshes it over the columns; a board another window read a moment ago isn't read again.

pub(crate) mod api;
mod filter;
mod load;
mod menus;
pub(crate) mod model;
mod view;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime};

use flux_plugin_api::host::{i18n, system, ui};
use flux_plugin_api::picker;
use flux_plugin_api::{CommandContext, Event, UiEvent, UiInput, log, storage, timers, tr};
use serde_json::Value;

use crate::Intent;
use crate::auth::{Auth, Entry};
use crate::cache::{self, Cache};
use crate::client;
use crate::time;
use crate::tracker::model::Issue;
use crate::tracker::poll::{NEWS, News};
use crate::trouble::Trouble;

use filter::{BoardFilter, Facet, SavedFilter};
use model::{BoardInfo, Column, Lane, Me, Sprint};
use view::{Content, Screen};

/// Opens (or brings forward) the board's tab.
pub const OPEN_BOARD: &str = "open-board";

/// The board's window (the manifest's `[[tool-windows]]`, in the editor).
pub(crate) const WINDOW: &str = "board";
/// Storage: the board shown last, the favorite boards (keys, in the order added), Only Mine.
const LAST_BOARD: &str = "board.last";
const FAVORITES: &str = "board.favorites";
const ONLY_MINE: &str = "board.only-mine";
/// Storage: each board's filter, and its saved filters, by the board's key.
const FILTERS: &str = "board.filters";
const SAVED_FILTERS: &str = "board.saved-filters";
/// Storage: the active task, as the Tracker keeps it (its key, or an object with `key`).
const ACTIVE_TASK: &str = "active-task";
/// While the tab shows, the board refreshes this often — once for all the windows: a window reads
/// the tasks another one has just read from the cache.
const REFRESH_EVERY: Duration = Duration::from_secs(60);
/// The tab shown again within this many seconds of a read (any window's) reads nothing.
const FRESH: i64 = 30;
/// Re-read board definitions, columns and sprints at least this often (seconds) so sprint
/// rollovers, column edits and board filter changes appear without restarting Flux. The cache
/// keeps when, so the windows share it too.
const META_REFRESH_AGE: i64 = 5 * 60;
/// The poller's news reaches every window: the polling one reads the board at once, the others
/// wait this many seconds and most often find its read in the cache.
const NEWS_GRACE: i64 = 10;
/// A failed refresh isn't tried again by itself before this many seconds.
const RETRY: i64 = 60;
/// The cache's files: the boards, who the user is (shared with the Tracker), a board read.
const CACHED_BOARDS: &str = "boards";
const CACHED_MYSELF: &str = "myself";

/// A board as the cache keeps it.
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedBoard {
    board: BoardInfo,
    columns: Vec<Column>,
    sprint: Option<Sprint>,
    tasks: Vec<Issue>,
    total: usize,
    /// When the board, its columns and sprint were read from Tracker (0 — unknown, a cache of an
    /// older version).
    #[serde(default)]
    meta_at: i64,
}

/// The file of a board: `board-<its key>`.
fn board_name(key: &str) -> String {
    format!("board-{}", cache::hash(key))
}

/// What a refresh reads.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    /// The tasks of the shown board.
    Tasks,
    /// The board's columns and sprint too (another board, Refresh).
    Board,
    /// The list of boards too (the first load, a sign-in, Try Again).
    All,
}

/// Where the board is.
enum Phase {
    /// Not loaded yet.
    Idle,
    SignedOut,
    Loading,
    Failed(Trouble),
    NoBoards,
    Ready,
}

pub struct Board {
    shown: bool,
    /// Where the sign-in is.
    entry: Entry,
    phase: Phase,
    boards: Option<Vec<BoardInfo>>,
    current: Option<BoardInfo>,
    columns: Vec<Column>,
    /// The board `columns` and `sprint` are of.
    columns_of: Option<String>,
    sprint: Option<Sprint>,
    tasks: Vec<Issue>,
    /// How many tasks the board has: more than `tasks` when only the first pages were read.
    total: usize,
    me: Option<Me>,
    /// The favorite boards' keys, in the order added.
    favorites: Vec<String>,
    only_mine: bool,
    selected: Option<String>,
    /// The favorite action's name and icon, as the Tracker says.
    favorite: String,
    favorite_icon: String,
    picker: Option<u64>,
    timer: Option<u64>,
    /// A refresh over the shown columns runs, or failed (why).
    refreshing: bool,
    stale: Option<Trouble>,
    /// The strip of the filters is open.
    filters_open: bool,
    /// Each board's filter, by its key.
    filters: HashMap<String, BoardFilter>,
    /// Each board's saved filters, by its key.
    saved: HashMap<String, Vec<SavedFilter>>,
    /// The open menu of a facet's values.
    facet_picker: Option<(u64, Facet)>,
    /// The open menu of the saved filters.
    saved_picker: Option<u64>,
    /// The question of a name for the filter being saved.
    naming: Option<u64>,
    /// The account's cache; the account — taken at the start (`started`).
    cache: Cache,
    account: Option<String>,
    started: bool,
    /// When the tasks in memory were fetched (or read from cache), in unix seconds.
    saved_at: i64,
    /// When boards/columns/sprints were last fetched from Tracker, by any window (0 = unknown).
    meta_loaded_at: i64,
    /// The last sprints' read failed: the next refresh reads them again (the sprint shown stays).
    sprints_due: bool,
    /// Modified time of the current board's cache file when we last read/wrote it.
    board_stamp: Option<SystemTime>,
    /// Tracker poller's `news` file as last seen so remote task updates invalidate the board.
    news_stamp: Option<SystemTime>,
    news_seen: i64,
    /// The tasks read before this (unix seconds) are stale: a change of ours or the poller's
    /// news ([`Board::dirty`]).
    stale_since: i64,
    /// This window polls for all ([`crate::lead`]): it reads the board on news first.
    leading: bool,
    /// A failed refresh: the next one by itself not before this (unix seconds).
    retry_at: i64,
}

impl Board {
    pub fn new() -> Self {
        Board {
            shown: false,
            entry: Entry::Out(None),
            phase: Phase::Idle,
            boards: None,
            current: None,
            columns: Vec::new(),
            columns_of: None,
            sprint: None,
            tasks: Vec::new(),
            total: 0,
            me: None,
            favorites: Vec::new(),
            only_mine: false,
            selected: None,
            favorite: String::new(),
            favorite_icon: "agents".to_string(),
            picker: None,
            timer: None,
            refreshing: false,
            stale: None,
            filters_open: false,
            filters: HashMap::new(),
            saved: HashMap::new(),
            facet_picker: None,
            saved_picker: None,
            naming: None,
            cache: Cache::none(),
            account: None,
            started: false,
            saved_at: 0,
            meta_loaded_at: 0,
            sprints_due: false,
            board_stamp: None,
            news_stamp: None,
            news_seen: 0,
            stale_since: 0,
            leading: false,
            retry_at: 0,
        }
    }

    pub fn activate(&mut self, auth: &Auth) {
        self.entry = auth.entry();
        self.only_mine = storage::get(ONLY_MINE).unwrap_or(false);
        self.favorites = storage::get(FAVORITES).unwrap_or_default();
        self.filters = storage::get(FILTERS).unwrap_or_default();
        self.saved = storage::get(SAVED_FILTERS).unwrap_or_default();
        self.use_account(auth);
    }

    /// Takes the account of `auth` (the Tracker deletes the other accounts' files): its cache.
    /// Returns whether it changed.
    fn use_account(&mut self, auth: &Auth) -> bool {
        let account = cache::account(auth);
        if self.started && account == self.account {
            return false;
        }
        self.started = true;
        self.cache = match &account {
            Some(name) => Cache::at(&cache::root(), name),
            None => Cache::none(),
        };
        self.account = account;
        self.news_stamp = self.cache.stamp(NEWS);
        self.news_seen = self.cache.load::<News>(NEWS).map_or(0, |news| news.data.at);
        true
    }

    /// The tasks shown predate a change: a refresh is due. The cache's snapshot stays — a window
    /// that reads after the change shares its read with the others.
    fn dirty(&self) -> bool {
        self.saved_at < self.stale_since
    }

    /// The tasks read before `at` are stale.
    fn stale_after(&mut self, at: i64) {
        self.stale_since = self.stale_since.max(at);
    }

    /// The shown board refreshes by itself: stale tasks — at once in the polling window, after
    /// [`NEWS_GRACE`] in the others unless they've found a newer read in the cache — or tasks
    /// older than [`REFRESH_EVERY`]; not before a failed refresh may be tried again.
    fn refresh_due(&self, now: i64) -> bool {
        if !self.shown || !matches!(self.phase, Phase::Ready) || now < self.retry_at {
            return false;
        }
        if self.dirty() {
            return self.leading || now - self.stale_since >= NEWS_GRACE;
        }
        let age = now - self.saved_at;
        age < 0 || age >= REFRESH_EVERY.as_secs() as i64 - 5
    }

    pub fn deactivate(&mut self) {
        self.stop_timer();
        for picker in self.open_pickers() {
            picker::close(picker);
        }
    }

    /// Key of the currently shown or last-opened board (used by MCP tools when `board` is omitted).
    pub fn active_board_key(&self) -> Option<String> {
        self.current
            .as_ref()
            .map(BoardInfo::key)
            .or_else(|| storage::get::<String>(LAST_BOARD))
    }

    /// Keys of favorite boards in user-defined order.
    pub fn favorites(&self) -> &[String] {
        &self.favorites
    }

    /// The board's pickers that are open.
    fn open_pickers(&mut self) -> Vec<u64> {
        [
            self.picker.take(),
            self.facet_picker.take().map(|(id, _)| id),
            self.saved_picker.take(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn settings_changed(&mut self, auth: &Auth) {
        let _ = auth;
    }

    /// A sign-in, a sign-out, another organization: the boards are someone else's now. (The
    /// start has taken the account already: nothing changes.)
    pub fn auth_changed(&mut self, auth: &Auth) {
        self.entry = auth.entry();
        if !self.use_account(auth) {
            return;
        }
        self.boards = None;
        self.current = None;
        self.columns.clear();
        self.columns_of = None;
        self.sprint = None;
        self.tasks.clear();
        self.me = None;
        self.selected = None;
        self.stale = None;
        self.saved_at = 0;
        self.meta_loaded_at = 0;
        self.sprints_due = false;
        self.board_stamp = None;
        self.stale_since = 0;
        self.phase = Phase::Idle;
        if self.shown {
            self.refresh(auth, Scope::All);
        }
    }

    /// The sign-in is at another step: the tab shows it.
    pub fn entry_changed(&mut self, auth: &Auth) {
        self.entry = auth.entry();
        if self.shown {
            self.render();
        }
    }

    pub fn run_command(
        &mut self,
        command: &str,
        context: &CommandContext,
        auth: &Auth,
    ) -> Vec<Intent> {
        let _ = context;
        if command == OPEN_BOARD {
            ui::show(WINDOW);
            // A tab already open doesn't hear "shown" again: the command refreshes it.
            if self.shown {
                self.refresh(auth, Scope::All);
            }
        }
        Vec::new()
    }

    /// Periodic check shared with Tracker's poller tick: picks up remote updates (`news`) and
    /// newer snapshots written by other Flux windows so statuses stay live without restarting.
    /// The news carries no keys: any of my tasks may be on the board.
    pub fn tick(&mut self, leading: bool, auth: &Auth) {
        self.leading = leading;
        if auth.headers().is_none() || auth.organization().is_none() {
            return;
        }
        self.sync_from_newer_cache();
        let news = self.cache.stamp(NEWS);
        if news != self.news_stamp {
            self.news_stamp = news;
            if let Some(saved) = self.cache.load::<News>(NEWS)
                && saved.data.at > self.news_seen
            {
                self.news_seen = saved.data.at;
                self.stale_after(saved.data.at);
            }
        }
        if self.dirty() && self.refresh_due(time::now()) {
            self.refresh(auth, Scope::Tasks);
        }
    }

    /// The event is the board's: its window's input and visibility, its timer and picker.
    pub fn claims(&self, event: &Event) -> bool {
        match event {
            Event::Ui(input) => input.window == WINDOW,
            Event::ToolWindowShown(window) | Event::ToolWindowHidden(window) => window == WINDOW,
            Event::Timer(timer) => Some(*timer) == self.timer,
            Event::PickerChosen((picker, _)) | Event::PickerQuery((picker, _)) => {
                Some(*picker) == self.picker
                    || Some(*picker) == self.facet_picker.map(|(id, _)| id)
                    || Some(*picker) == self.saved_picker
            }
            Event::TextAnswered((question, _)) => Some(*question) == self.naming,
            _ => false,
        }
    }

    pub fn on_event(&mut self, event: Event, auth: &Auth) -> Vec<Intent> {
        match event {
            Event::ToolWindowShown(_) => {
                self.shown = true;
                self.start_timer();
                // The cached view first; the refresh below reconciles it (the board's columns and
                // sprint too when they're old).
                if self.current.is_none() && auth.headers().is_some() && self.load_cached() {
                    self.render();
                }
                if matches!(self.phase, Phase::Ready) {
                    self.sync_from_newer_cache();
                    let age = time::now() - self.saved_at;
                    if !self.dirty() && self.meta_loaded_at > 0 && (0..=FRESH).contains(&age) {
                        return Vec::new();
                    }
                }
                let scope = if self.current.is_none() || self.meta_loaded_at == 0 {
                    Scope::All
                } else {
                    Scope::Tasks
                };
                self.refresh(auth, scope);
                Vec::new()
            }
            Event::ToolWindowHidden(_) => {
                self.shown = false;
                self.stop_timer();
                for picker in self.open_pickers() {
                    picker::close(picker);
                }
                Vec::new()
            }
            Event::Timer(_) => {
                if self.shown && matches!(self.phase, Phase::Ready) {
                    self.sync_from_newer_cache();
                    if self.refresh_due(time::now()) {
                        self.refresh(auth, Scope::Tasks);
                    }
                }
                Vec::new()
            }
            Event::PickerChosen((picker, choice)) => {
                if let Some((_, facet)) = self.facet_picker.filter(|(id, _)| *id == picker) {
                    self.facet_picker = None;
                    if let Some(choice) = choice {
                        self.facet_chosen(facet, &choice);
                    }
                } else if self.saved_picker == Some(picker) {
                    self.saved_picker = None;
                    if let Some(choice) = choice {
                        self.saved_chosen(&choice);
                    }
                } else {
                    self.picker = None;
                    if let Some(key) = choice {
                        self.choose_board(&key, auth);
                    }
                }
                Vec::new()
            }
            Event::TextAnswered((_, name)) => {
                self.naming = None;
                if let Some(name) = name {
                    self.save_filter(&name);
                }
                Vec::new()
            }
            Event::Ui(UiInput { element, event, .. }) => self.on_ui(&element, event, auth),
            _ => Vec::new(),
        }
    }

    /// After every call of the plugin: the favorite action's label and icon for the button, and
    /// the tasks the Tracker (or an MCP tool) changed — when they may show on the board
    /// ([`touches`]), its tasks are stale even while hidden, and a shown board refreshes at once.
    pub fn tracker_changed(
        &mut self,
        favorite: &str,
        favorite_icon: &str,
        changed: &[String],
        auth: &Auth,
    ) {
        let mut redraw = false;
        if favorite != self.favorite || favorite_icon != self.favorite_icon {
            self.favorite = favorite.to_string();
            self.favorite_icon = favorite_icon.to_string();
            redraw = true;
        }
        if !changed.is_empty() && touches(&self.tasks, self.total, changed) {
            self.stale_after(time::now());
            if self.shown && matches!(self.phase, Phase::Ready) {
                self.refresh(auth, Scope::Tasks);
                return;
            }
        }
        if redraw && self.shown {
            self.render();
        }
    }

    fn on_ui(&mut self, element: &str, event: UiEvent, auth: &Auth) -> Vec<Intent> {
        match (element, event) {
            (view::BOARD_PICKER, UiEvent::Clicked) => self.open_picker(),
            (view::STAR, UiEvent::Clicked) => self.toggle_favorite(),
            (view::FILTERS, UiEvent::Clicked) => {
                self.filters_open = !self.filters_open;
                self.render();
            }
            (view::ONLY_MINE, UiEvent::Clicked) => {
                self.only_mine = !self.only_mine;
                storage::set(ONLY_MINE, &self.only_mine);
                self.after_filter();
            }
            (facet, UiEvent::Clicked) if Facet::of(facet).is_some() => {
                if let Some(facet) = Facet::of(facet) {
                    self.open_facet_picker(facet);
                }
            }
            (view::SEARCH, UiEvent::Changed(text) | UiEvent::Submitted(text)) => {
                let mut filter = self.filter();
                if filter.text != text {
                    filter.text = text;
                    self.set_filter(filter);
                }
            }
            (view::SAVED, UiEvent::Clicked) => self.open_saved_picker(),
            (view::CLEAR, UiEvent::Clicked) => {
                self.only_mine = false;
                storage::set(ONLY_MINE, &false);
                self.set_filter(BoardFilter::default());
            }
            // The favorite action's button on a card: that card's task, selected or not.
            (cards, UiEvent::RowAction((key, action)))
                if cards.starts_with(view::CARDS) && action == view::TAKE =>
            {
                return vec![Intent::RunFavorite(key)];
            }
            (view::REFRESH | view::RETRY, UiEvent::Clicked) => self.refresh(auth, Scope::All),
            (view::BROWSER, UiEvent::Clicked) => {
                let url = match &self.current {
                    Some(board) => format!("{}agile/board/{}", client::WEB, board.key()),
                    None => client::WEB.to_string(),
                };
                if let Err(err) = system::open_url(&url) {
                    log::warn(&err);
                }
            }
            (view::CREATE_BOARD, UiEvent::Clicked) => {
                if let Err(err) = system::open_url(client::WEB) {
                    log::warn(&err);
                }
            }
            (cards, UiEvent::Selected(key)) if cards.starts_with(view::CARDS) => {
                if self.selected.as_deref() != Some(key.as_str()) {
                    self.selected = Some(key);
                    self.render();
                }
            }
            (cards, UiEvent::Activated(key)) if cards.starts_with(view::CARDS) => {
                if self.selected.as_deref() != Some(key.as_str()) {
                    self.selected = Some(key.clone());
                    self.render();
                }
                return vec![Intent::OpenCard(key)];
            }
            _ => {}
        }
        Vec::new()
    }

    fn choose_board(&mut self, key: &str, auth: &Auth) {
        let Some(board) = self
            .boards
            .as_ref()
            .and_then(|boards| boards.iter().find(|board| board.key() == key))
            .cloned()
        else {
            return;
        };
        storage::set(LAST_BOARD, &board.key());
        if self.current.as_ref().map(BoardInfo::key).as_deref() == Some(key) {
            return;
        }
        self.current = Some(board);
        self.columns.clear();
        self.columns_of = None;
        self.sprint = None;
        self.selected = None;
        self.tasks.clear();
        self.saved_at = 0;
        self.board_stamp = None;
        self.stale_since = 0;
        self.phase = Phase::Loading;
        self.refresh(auth, Scope::Board);
    }

    /// The tasks of the board before the filters: the sprint's.
    fn board_tasks(&self) -> Vec<Issue> {
        visible_tasks(
            &self.tasks,
            self.sprint.as_ref(),
            false,
            None,
            &BoardFilter::default(),
        )
    }

    /// The tasks a facet's values are counted on: those the other filters (and Only mine) let
    /// through — a value's count is how many tasks choosing it shows, as faceted search counts.
    fn facet_tasks(&self, facet: Facet) -> Vec<Issue> {
        let mut others = self.filter();
        others.clear(facet);
        visible_tasks(
            &self.tasks,
            self.sprint.as_ref(),
            self.only_mine,
            self.me.as_ref(),
            &others,
        )
    }

    /// The tasks the columns show: the sprint's, the user's with Only Mine, those the filter lets
    /// through.
    fn visible(&self) -> Vec<Issue> {
        visible_tasks(
            &self.tasks,
            self.sprint.as_ref(),
            self.only_mine,
            self.me.as_ref(),
            &self.filter(),
        )
    }

    fn render(&mut self) {
        let lanes: Vec<Lane> = match self.phase {
            Phase::Ready => model::arrange(&self.columns, &self.visible(), &tr("Other statuses")),
            _ => Vec::new(),
        };
        // The board's tasks before the filters and Only mine: "2 of 5".
        let all = self.board_tasks().len();
        let filter = self.filter();
        let saved = self
            .saved_filters()
            .iter()
            .find(|saved| !filter.is_empty() && saved.filter.same_as(&filter))
            .map(|saved| saved.name.clone());
        self.selected = view::keep_selection(self.selected.as_deref(), &lanes);
        let sprint = self.sprint.as_ref().map(sprint_line);
        let active = active_task();
        let content = match &self.phase {
            _ if self.entry != Entry::Ready => Content::SignedOut(&self.entry),
            Phase::Idle | Phase::Loading => Content::Loading,
            Phase::SignedOut => Content::SignedOut(&self.entry),
            Phase::Failed(problem) => Content::Failed(problem),
            Phase::NoBoards => Content::NoBoards,
            Phase::Ready => Content::Lanes(&lanes),
        };
        let favorite_board = self
            .current
            .as_ref()
            .is_some_and(|board| self.favorites.contains(&board.key()));
        let now = crate::time::now();
        let language = flux_plugin_api::host::i18n::language();
        let screen = Screen {
            board: self.current.as_ref().map(|board| board.name.as_str()),
            favorite_board,
            only_mine: self.only_mine,
            favorite: &self.favorite,
            favorite_icon: &self.favorite_icon,
            me: self.me.as_ref(),
            today: crate::tracker::facts::today(now, crate::time::offset_at(now)),
            language: &language,
            active: active.as_deref(),
            sprint: sprint.as_deref(),
            truncated: (self.total > self.tasks.len()).then_some((self.tasks.len(), self.total)),
            refreshing: self.refreshing,
            stale: self.stale.as_ref(),
            filters_open: self.filters_open,
            filter: &filter,
            saved: saved.as_deref(),
            all,
            content,
        };
        flux_plugin_api::view::set_view(WINDOW, view::render(&screen));
    }

    fn start_timer(&mut self) {
        if self.timer.is_none() {
            self.timer = Some(timers::every(REFRESH_EVERY));
        }
    }

    fn stop_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            timers::cancel(timer);
        }
    }
}

/// The board the tab opens: the one asked for (shown, chosen last) while it exists, else the first
/// favorite, else the most recently changed board, else the first.
fn opening_board<'a>(
    boards: &'a [BoardInfo],
    wanted: Option<&str>,
    favorites: &[String],
) -> Option<&'a BoardInfo> {
    let find = |key: &str| boards.iter().find(|board| board.key() == key);
    wanted
        .and_then(find)
        .or_else(|| favorites.iter().find_map(|key| find(key)))
        .or_else(|| {
            boards
                .iter()
                .filter(|board| board.updated_at.is_some())
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        })
        .or_else(|| boards.first())
}

/// The sprint a board filters by after a read of its sprints (`None` — the read failed), and
/// whether they're due another read: the current one; after a failure the one shown stays —
/// else the board would show every sprint till the next good read — another board's goes.
fn sprint_after(
    shown: Option<Sprint>,
    read: Option<&[Sprint]>,
    another_board: bool,
    today: &str,
) -> (Option<Sprint>, bool) {
    match read {
        Some(sprints) => (model::current_sprint(sprints, today), false),
        None if another_board => (None, true),
        None => (shown, true),
    }
}

/// Whether a change of these tasks may show on the board: one of them is of a queue its tasks are
/// of (on it, or planned into its sprint, say). A board read in part, or empty, may have any. A
/// task of another queue that comes to match the board's filter shows at the periodic refresh.
fn touches(tasks: &[Issue], total: usize, changed: &[String]) -> bool {
    if tasks.is_empty() || total > tasks.len() {
        return true;
    }
    let queue = |key: &str| {
        key.trim()
            .rsplit_once('-')
            .map_or(key.trim(), |(queue, _)| queue)
            .to_ascii_uppercase()
    };
    let queues: HashSet<String> = tasks.iter().map(|task| queue(&task.key)).collect();
    changed.iter().any(|key| queues.contains(&queue(key)))
}

/// The tasks a board shows: of the sprint (when the tasks say which — a server that filtered by
/// the sprint may leave the field out), the user's with Only Mine (when the user is known), those
/// the board's filter lets through.
fn visible_tasks(
    tasks: &[Issue],
    sprint: Option<&Sprint>,
    only_mine: bool,
    me: Option<&Me>,
    filter: &BoardFilter,
) -> Vec<Issue> {
    let sprints_known = tasks.iter().any(|task| task.sprint.is_some());
    tasks
        .iter()
        .filter(|task| match sprint {
            Some(sprint) if sprints_known => model::in_sprint(task, sprint),
            _ => true,
        })
        .filter(|task| match (only_mine, me) {
            (true, Some(me)) => me.owns(task),
            _ => true,
        })
        .filter(|task| filter.matches(task))
        .cloned()
        .collect()
}

/// The active task's key, as the Tracker keeps it in the storage (a key, or `{"key": …}`).
fn active_task() -> Option<String> {
    match storage::get::<Value>(ACTIVE_TASK)? {
        Value::String(key) => Some(key),
        Value::Object(task) => task.get("key")?.as_str().map(str::to_string),
        _ => None,
    }
}

/// Today in the user's time: "2026-10-14".
fn today() -> String {
    let now = time::now();
    let date = time::civil(now, time::offset_at(now));
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// "Sprint 8 · 7 Oct – 20 Oct".
fn sprint_line(sprint: &Sprint) -> String {
    let language = i18n::language();
    let this_year = {
        let now = time::now();
        time::civil(now, time::offset_at(now)).year
    };
    let date = |text: &Option<String>| {
        text.as_deref()
            .and_then(time::parse_date)
            .map(|(year, month, day)| time::day_month(year, month, day, this_year, &language))
    };
    match (date(&sprint.start_date), date(&sprint.end_date)) {
        (Some(start), Some(end)) => format!("{} · {start} – {end}", sprint.name),
        _ => sprint.name.clone(),
    }
}

#[cfg(test)]
mod tests;
