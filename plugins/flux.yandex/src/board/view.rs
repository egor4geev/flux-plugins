//! The board's view, built from what the board knows (pure, so tests read it): the strip — the
//! board (a menu) and ☆, the sprint, the field for words of the key or the title, Only mine, the
//! filters, Refresh, Open in Browser; under it, when they're open, the filters' own strip (part
//! 10.5) — a menu per filter (what's chosen in it, colored while it filters) and the saved
//! filters'; while something filters — how many tasks are left, and Clear. Then the columns side by
//! side, each as wide as a card even when it's empty: its status's mark, its name and count over
//! the cards — the key (the active task marked) with how urgent it is, who has it, the title, then
//! what matters on a board: the deadline, the user's reply awaited, story points, the comments;
//! the favorite action's button on the card under the pointer. Without a board — a message in the
//! middle and what to do: sign in, try again, make a board.

use flux_plugin_api::host::ui::{ButtonSpec, ElementKind};
use flux_plugin_api::view::*;

use crate::auth::Entry;
use crate::entry;
use crate::i18n::{tr, trf};
use crate::people::picture;
use crate::tracker::card_view::status_tone;
use crate::tracker::facts::{self, Day};
use crate::tracker::model::{Issue, StatusKind};
use crate::trouble::Trouble;

use super::filter::{BoardFilter, Facet};
use super::model::{Lane, Me};

/// The ids the board's events name.
pub const BOARD_PICKER: &str = "board-picker";
pub const STAR: &str = "favorite-board";
pub const ONLY_MINE: &str = "only-mine";
pub const REFRESH: &str = "refresh";
pub const BROWSER: &str = "browser";
pub const RETRY: &str = "retry";
pub const CREATE_BOARD: &str = "create-board";
/// The lists of cards: `cards-<column>`.
pub const CARDS: &str = "cards-";
/// The favorite action's button on a card (`row-action`).
pub const TAKE: &str = "take";
/// The field of words of the key or the title.
pub const SEARCH: &str = "filter-text";
/// The saved filters' menu badge.
pub const SAVED: &str = "saved-filters";
/// Opens and closes the filters' strip.
pub const FILTERS: &str = "filters";
/// Clear Filters.
pub const CLEAR: &str = "clear-filters";

/// The field of words.
const SEARCH_WIDTH: u32 = 190;
/// A column of the board is no narrower than this.
const LANE_WIDTH: u32 = 190;

/// What the board shows under the strip.
pub enum Content<'a> {
    /// Nobody signed in, no token pasted.
    SignedOut(&'a Entry),
    /// The first load (or another board's).
    Loading,
    /// The load failed.
    Failed(&'a Trouble),
    /// The user has no boards.
    NoBoards,
    /// The board's columns.
    Lanes(&'a [Lane]),
}

/// Everything the view is made of.
pub struct Screen<'a> {
    /// The shown board's name.
    pub board: Option<&'a str>,
    /// The shown board is a favorite one (★).
    pub favorite_board: bool,
    pub only_mine: bool,
    /// The favorite action's name ("Take to Work"); empty — not known yet.
    pub favorite: &'a str,
    /// Icon for the favorite action button (the resolved agent's icon or `"agents"`).
    pub favorite_icon: &'a str,
    /// Who the user is: their own name stays off the cards, their awaited reply is on them.
    pub me: Option<&'a Me>,
    /// Today in the user's time: how near a deadline is.
    pub today: Day,
    /// The interface language: dates.
    pub language: &'a str,
    /// The active task's key: its card is marked.
    pub active: Option<&'a str>,
    /// The sprint shown: "Sprint 8 · 7 Oct – 20 Oct".
    pub sprint: Option<&'a str>,
    /// Only the first so many tasks are shown, of so many: (shown, all).
    pub truncated: Option<(usize, usize)>,
    /// A refresh runs over the shown columns.
    pub refreshing: bool,
    /// A refresh failed; the columns shown are the previous ones.
    pub stale: Option<&'a Trouble>,
    /// The filters' strip is open.
    pub filters_open: bool,
    /// The board's filter.
    pub filter: &'a BoardFilter,
    /// The saved filter the board shows now, by its name.
    pub saved: Option<&'a str>,
    /// How many tasks the board has before the filters (and Only mine).
    pub all: usize,
    pub content: Content<'a>,
}

impl Screen<'_> {
    /// The filters (or Only mine) hide some tasks.
    fn filtered(&self) -> bool {
        self.only_mine || !self.filter.is_empty()
    }
}

/// The board's view.
pub fn render(screen: &Screen) -> Element {
    if let Content::SignedOut(state) = &screen.content {
        let purpose = tr("Sign in to Yandex to see your boards");
        return column("root", entry::view(state, Some(&purpose)));
    }
    let lanes = match &screen.content {
        Content::Lanes(lanes) => Some(*lanes),
        _ => None,
    };
    // Without a board there is nothing to choose from.
    let mut children: Vec<Element> = match screen.board {
        Some(name) => vec![strip(screen, name)],
        None => Vec::new(),
    };
    if let Some(lanes) = lanes {
        if screen.filters_open {
            children.push(filters_of(screen));
        }
        children.extend(notes_of(screen, lanes));
    }
    children.push(match &screen.content {
        Content::Lanes([]) => entry::state("board", &tr("The board has no columns"), "", None),
        Content::Lanes(lanes) => row("lanes", lanes.iter().map(|lane| lane_element(lane, screen))),
        Content::SignedOut(_) | Content::Loading => middle(
            "loading",
            200,
            [
                note("loading-text", &tr("Loading the board…")),
                progress("loading-bar", None),
            ],
        ),
        Content::Failed(trouble) => entry::state(
            "warning",
            &trouble.title,
            &trouble.hint,
            Some(button(RETRY, &tr("Try Loading the Board Again")).icon("refresh")),
        ),
        Content::NoBoards => entry::state(
            "board",
            &tr("You have no boards in Tracker yet"),
            "",
            Some(button(CREATE_BOARD, &tr("Create a Board in Tracker"))),
        ),
    });
    column("root", children)
}

/// The strip over the columns.
fn strip(screen: &Screen, name: &str) -> Element {
    let (star, hint) = match screen.favorite_board {
        true => ("star-filled", tr("Remove the Board from Favorites")),
        false => ("star", tr("Add the Board to Favorites: First in the Menu")),
    };
    let mut items = vec![
        button(BOARD_PICKER, name).look(Look::Menu).primary().into(),
        icon_button(STAR, star, &hint),
    ];
    items.extend(screen.sprint.map(|sprint| note("sprint", sprint)));
    items.push(spacer("strip-gap"));
    if matches!(screen.content, Content::Lanes(_)) {
        items.push(search_field(SEARCH, &screen.filter.text, &tr("Filter")).width(SEARCH_WIDTH));
        let mine = button(ONLY_MINE, &tr("Only mine")).look(Look::Chips);
        items.push(match screen.only_mine {
            true => mine.primary().into(),
            false => mine.into(),
        });
        items.push(filters_button(screen));
    }
    items.push(entry::refresh_button(
        REFRESH,
        &tr("Refresh the Board"),
        screen.refreshing,
    ));
    items.push(icon_button(
        BROWSER,
        "globe",
        &tr("Open the Board in Tracker"),
    ));
    bar("strip", items)
}

/// Opens the filters' strip; colored, with their number, while some filter.
fn filters_button(screen: &Screen) -> Element {
    let chosen = Facet::ALL
        .iter()
        .filter(|facet| !screen.filter.chosen(**facet).is_empty())
        .count();
    let kind = ElementKind::Button(ButtonSpec {
        label: None,
        icon: Some("filter".to_string()),
        tooltip: Some(tr("Filters")),
        primary: chosen > 0 || screen.filters_open,
        enabled: true,
        busy: false,
        badge: (chosen > 0).then(|| chosen.to_string()),
    });
    Element::raw(FILTERS, kind).look(Look::Chips)
}

/// The filters' strip: a menu per filter (colored while it filters), the saved filters.
fn filters_of(screen: &Screen) -> Element {
    let mut items: Vec<Element> = Facet::ALL
        .into_iter()
        .map(|facet| {
            let tone = match screen.filter.chosen(facet).is_empty() {
                true => Tone::Normal,
                false => Tone::Accent,
            };
            menu_badge(facet.id(), &screen.filter.chip(facet), tone)
        })
        .collect();
    items.push(spacer("filters-gap"));
    items.push(match screen.saved {
        Some(name) => menu_badge(SAVED, name, Tone::Accent),
        None => menu_badge(SAVED, &tr("Saved Filters"), Tone::Normal),
    });
    bar("filters-strip", items)
}

/// The quiet lines over the columns: the refresh that failed, a board read in part, the filters.
fn notes_of(screen: &Screen, lanes: &[Lane]) -> Vec<Element> {
    let mut notes = Vec::new();
    let link = |id: &str, label: &str| button(id, label).look(Look::Link).into();
    if let Some(trouble) = screen.stale {
        notes.push(row(
            "stale",
            [
                note(
                    "stale-text",
                    &trf("Couldn't refresh: {0}", &[&trouble.title]),
                ),
                link(RETRY, &tr("Try Again")),
            ],
        ));
    }
    if let Some((shown, all)) = screen.truncated {
        notes.push(note(
            "truncated",
            &trf("Showing the first {0} of {1} tasks", &[&shown, &all]),
        ));
    }
    if screen.filtered() {
        let left: usize = lanes.iter().map(|lane| lane.tasks.len()).sum();
        notes.push(row(
            "filtered",
            [
                note("filtered-text", &trf("{0} of {1}", &[&left, &screen.all])),
                link(CLEAR, &tr("Clear Filters")),
            ],
        ));
    }
    notes
}

/// A column: its heading and its cards.
fn lane_element(lane: &Lane, screen: &Screen) -> Element {
    // The first span is the mark's color alone.
    let heading = text(
        &format!("lane-title-{}", lane.key),
        [
            span("").tone(match lane.kind {
                StatusKind::New => Tone::Dim,
                kind => status_tone(kind),
            }),
            span(&lane.name).bold(),
            span(&format!("  {}", lane.tasks.len())).tone(Tone::Dim),
        ],
    )
    .look(Look::Status);
    // An empty column (the filters hide its tasks, or it has none) keeps its width and says so
    // right under its heading, where its cards would start.
    let mut cards = Tree::new().cards().empty_text(&tr("No tasks"));
    for task in &lane.tasks {
        cards.add(card(task, screen));
    }
    column(
        &format!("lane-{}", lane.key),
        [
            heading,
            cards
                .into_element(&format!("{CARDS}{}", lane.key))
                .look(Look::Wrapped),
        ],
    )
    .width(LANE_WIDTH)
}

/// A task's card.
fn card(task: &Issue, screen: &Screen) -> RowSpec {
    let is_active = screen.active == Some(task.key.as_str());
    let key = span(&task.key).code();
    let mut label = vec![match is_active {
        true => key.tone(Tone::Accent).bold(),
        false => key.tone(Tone::Muted),
    }];
    if let Some((arrow, tone)) = facts::priority_arrow(task) {
        label.push(span(&format!("  {arrow}")).tone(tone));
    }
    let is_me = |user: &crate::tracker::model::Named| screen.me.is_some_and(|me| me.is(user));
    let mut row = RowSpec::spans(&task.key, label).subtitle(vec![span(&task.summary)]);
    if is_active {
        row = row.icon("clock");
    }
    if let Some(assignee) = task.assignee.as_ref().filter(|who| !who.display.is_empty()) {
        row = row.avatar(picture(&assignee.display));
    }
    for (text_, tone) in facts::card_tags(task, is_me, screen.today, screen.language) {
        row = row.tag(&text_, tone);
    }
    if let Some(count) = task.comment_count.filter(|count| *count > 0) {
        row = row.label_icon("chat").detail(&count.to_string());
    }
    let favorite = match screen.favorite {
        "" => tr("Take to Work"),
        name => name.to_string(),
    };
    let icon = match screen.favorite_icon {
        "" => "agents",
        icon => icon,
    };
    row.action(TAKE, Some(&favorite), Some(icon), false)
}

/// The selection after the columns change: the selected task while it's on the board, else none.
pub fn keep_selection(selected: Option<&str>, lanes: &[Lane]) -> Option<String> {
    let selected = selected?;
    lanes
        .iter()
        .flat_map(|lane| &lane.tasks)
        .any(|task| task.key == selected)
        .then(|| selected.to_string())
}

#[cfg(test)]
mod tests {
    use flux_plugin_api::host::ui::{ElementKind, View};
    use serde_json::Value;

    use super::*;
    use crate::tracker::model::Named;

    fn named(key: &str, display: &str) -> Named {
        Named {
            id: Value::Null,
            key: Some(key.into()),
            display: display.into(),
        }
    }

    fn lanes() -> Vec<Lane> {
        let task = |key: &str, priority: &str| Issue {
            key: key.into(),
            summary: format!("Task {key}"),
            kind: Some(named("bug", "Bug")),
            priority: Some(named(priority, priority)),
            assignee: Some(named("egor", "Egor")),
            ..Issue::default()
        };
        vec![
            Lane {
                key: "1".into(),
                name: "Open".into(),
                kind: StatusKind::New,
                tasks: vec![task("TRACK-1", "critical"), task("TRACK-2", "normal")],
            },
            Lane {
                key: "2".into(),
                name: "In Progress".into(),
                kind: StatusKind::InProgress,
                tasks: vec![task("TRACK-3", "normal")],
            },
        ]
    }

    /// The user: Egor, by the key the fixtures give him.
    fn me() -> Me {
        Me::from_myself(&serde_json::json!({"login": "egor"}))
    }

    fn screen<'a>(lanes: &'a [Lane], me: &'a Me) -> Screen<'a> {
        Screen {
            board: Some("Backend"),
            favorite_board: false,
            only_mine: false,
            favorite: "Take to Work",
            favorite_icon: "gemini",
            me: Some(me),
            today: (2026, 10, 15),
            language: "en",
            active: Some("TRACK-3"),
            sprint: None,
            truncated: None,
            refreshing: false,
            stale: None,
            filters_open: false,
            filter: &NO_FILTER,
            saved: None,
            all: 3,
            content: Content::Lanes(lanes),
        }
    }

    static NO_FILTER: BoardFilter = BoardFilter {
        assignees: Vec::new(),
        types: Vec::new(),
        priorities: Vec::new(),
        tags: Vec::new(),
        components: Vec::new(),
        text: String::new(),
    };

    fn find<'a>(view: &'a View, id: &str) -> &'a ElementKind {
        &view
            .elements
            .iter()
            .find(|element| element.id == id)
            .unwrap_or_else(|| panic!("no element {id}"))
            .kind
    }

    #[test]
    fn columns_side_by_side_with_their_cards() {
        let lanes = lanes();
        let me = me();
        let view = render(&screen(&lanes, &me)).into_view();
        let lanes_row = view.elements.iter().find(|e| e.id == "lanes").unwrap();
        assert_eq!(lanes_row.kind, ElementKind::Row);
        assert_eq!(lanes_row.children.len(), 2);
        let ElementKind::Tree(open) = find(&view, "cards-1") else {
            panic!("a tree of cards");
        };
        assert_eq!(open.rows.len(), 2);
        assert_eq!(open.rows[0].key, "TRACK-1");
        // Who has it is a picture; the usual priority isn't shown, an unusual one is an arrow.
        assert_eq!(open.rows[0].avatar.as_ref().unwrap().initials, "E");
        assert_eq!(open.rows[0].label[1].text, "  ↑");
        assert_eq!(open.rows[0].label[1].tone, Tone::Error);
        assert_eq!(open.rows[1].label.len(), 1);
        assert!(open.rows[1].tags.is_empty());
        // The active task is marked.
        let ElementKind::Tree(in_progress) = find(&view, "cards-2") else {
            panic!("a tree of cards");
        };
        assert_eq!(in_progress.rows[0].icon.as_deref(), Some("clock"));
        let ElementKind::Text(heading) = find(&view, "lane-title-1") else {
            panic!("a heading");
        };
        assert_eq!(heading[2].text, "  2");
    }

    #[test]
    fn every_card_carries_the_favorite_action() {
        let lanes = lanes();
        let me = me();
        let view = render(&screen(&lanes, &me)).into_view();
        let ElementKind::Tree(open) = find(&view, "cards-1") else {
            panic!("a tree of cards");
        };
        for row in &open.rows {
            assert_eq!(row.actions.len(), 1);
            assert_eq!(row.actions[0].id, TAKE);
            assert_eq!(row.actions[0].label.as_deref(), Some("Take to Work"));
        }
    }

    #[test]
    fn the_filters_say_how_many_tasks_are_left() {
        let lanes = lanes();
        let me = me();
        let view = render(&screen(&lanes, &me)).into_view();
        assert!(!view.elements.iter().any(|element| element.id == CLEAR));
        assert!(
            !view
                .elements
                .iter()
                .any(|element| element.id == "filter-tags")
        );
        let mut tasks = lanes.clone();
        tasks[1].tasks.clear();
        let filtered = Screen {
            only_mine: true,
            filters_open: true,
            ..screen(&tasks, &me)
        };
        let view = render(&filtered).into_view();
        find(&view, CLEAR);
        find(&view, "filter-tags");
        let ElementKind::Text(left) = find(&view, "filtered-text") else {
            panic!("a text");
        };
        assert_eq!(left[0].text, "2 of 3");
    }

    #[test]
    fn keeps_the_selection_only_while_the_task_is_shown() {
        let lanes = lanes();
        assert_eq!(
            keep_selection(Some("TRACK-3"), &lanes),
            Some("TRACK-3".into())
        );
        assert_eq!(keep_selection(Some("TRACK-9"), &lanes), None);
        assert_eq!(keep_selection(None, &lanes), None);
        assert_eq!(keep_selection(Some("TRACK-1"), &[]), None);
    }

    #[test]
    fn messages_instead_of_columns() {
        let me = me();
        let signed_out = Screen {
            content: Content::SignedOut(&Entry::Out(None)),
            ..screen(&[], &me)
        };
        let view = render(&signed_out).into_view();
        assert!(view.elements.iter().any(|e| e.id == entry::SIGN_IN));
        assert!(!view.elements.iter().any(|e| e.id == "lanes"));
        let trouble = Trouble::new("Not found", "");
        let failed = Screen {
            content: Content::Failed(&trouble),
            ..screen(&[], &me)
        };
        let view = render(&failed).into_view();
        assert!(view.elements.iter().any(|e| e.id == RETRY));
    }
}
