use super::*;
use crate::tracker::model::Named;

fn issue(key: &str, assignee: Option<&str>, sprint: Option<Value>) -> Issue {
    Issue {
        key: key.into(),
        assignee: assignee.map(|id| Named {
            id: Value::String(id.into()),
            key: None,
            display: id.into(),
        }),
        sprint,
        ..Issue::default()
    }
}

fn keys(tasks: &[Issue]) -> Vec<&str> {
    tasks.iter().map(|task| task.key.as_str()).collect()
}

#[test]
fn only_mine_and_the_sprint() {
    let me = Me::from_myself(&serde_json::json!({"uid": 7, "login": "egor"}));
    let sprint = Sprint {
        id: Value::from(8),
        ..Sprint::default()
    };
    let in_8 = Some(serde_json::json!([{"id": "8"}]));
    let in_7 = Some(serde_json::json!([{"id": "7"}]));
    let tasks = vec![
        issue("A-1", Some("7"), in_8.clone()),
        issue("A-2", Some("9"), in_8),
        issue("A-3", Some("7"), in_7),
        issue("A-4", None, None),
    ];
    assert_eq!(
        keys(&visible_tasks(
            &tasks,
            None,
            false,
            Some(&me),
            &BoardFilter::default()
        )),
        ["A-1", "A-2", "A-3", "A-4"]
    );
    assert_eq!(
        keys(&visible_tasks(
            &tasks,
            Some(&sprint),
            false,
            Some(&me),
            &BoardFilter::default()
        )),
        ["A-1", "A-2"]
    );
    assert_eq!(
        keys(&visible_tasks(
            &tasks,
            Some(&sprint),
            true,
            Some(&me),
            &BoardFilter::default()
        )),
        ["A-1"]
    );
    // The user unknown: Only Mine can't filter.
    assert_eq!(
        visible_tasks(&tasks, None, true, None, &BoardFilter::default()).len(),
        4
    );
}

#[test]
fn the_board_the_tab_opens() {
    let board = |id: i64, updated: Option<&str>| BoardInfo {
        id: Value::from(id),
        name: format!("Board {id}"),
        updated_at: updated.map(str::to_string),
        ..BoardInfo::default()
    };
    let boards = vec![
        board(1, Some("2022-04-06T10:24:26.329+0000")),
        board(85, Some("2026-10-06T08:00:00.000+0000")),
        board(65, Some("2026-08-13T08:00:00.000+0000")),
    ];
    let opened = |wanted: Option<&str>, favorites: &[&str]| {
        let favorites: Vec<String> = favorites.iter().map(|key| key.to_string()).collect();
        opening_board(&boards, wanted, &favorites).map(BoardInfo::key)
    };
    // Nothing chosen, no favorites: the most recently changed, not the first.
    assert_eq!(opened(None, &[]).as_deref(), Some("85"));
    assert_eq!(opened(None, &["65"]).as_deref(), Some("65"));
    assert_eq!(opened(Some("1"), &["65"]).as_deref(), Some("1"));
    // A board gone from the list: the favorites decide.
    assert_eq!(opened(Some("404"), &["404", "65"]).as_deref(), Some("65"));
}

#[test]
fn a_server_filtered_sprint_without_the_field_keeps_the_tasks() {
    let sprint = Sprint {
        id: Value::from(8),
        ..Sprint::default()
    };
    let tasks = vec![issue("A-1", None, None), issue("A-2", None, None)];
    assert_eq!(
        visible_tasks(&tasks, Some(&sprint), false, None, &BoardFilter::default()).len(),
        2
    );
}

#[test]
fn news_refreshes_the_polling_window_first_and_the_others_share_its_read() {
    let mut board = Board::new();
    board.shown = true;
    board.phase = Phase::Ready;
    board.saved_at = 1_000;
    // Fresh tasks, no news: nothing until REFRESH_EVERY.
    assert!(!board.dirty() && !board.refresh_due(1_030));
    assert!(board.refresh_due(1_000 + REFRESH_EVERY.as_secs() as i64));
    // The poller's news at 1 040: the polling window reads at once, another waits.
    board.stale_after(1_040);
    assert!(board.dirty());
    assert!(!board.refresh_due(1_045));
    assert!(board.refresh_due(1_040 + NEWS_GRACE));
    board.leading = true;
    assert!(board.refresh_due(1_041));
    // Another window's read after the news (picked up from the cache) is enough.
    board.saved_at = 1_042;
    assert!(!board.dirty() && !board.refresh_due(1_050));
    // An older news doesn't make it stale again; a failed refresh waits.
    board.stale_after(1_000);
    assert!(!board.dirty());
    board.stale_after(1_100);
    board.retry_at = 1_100 + RETRY;
    assert!(!board.refresh_due(1_120));
    assert!(board.refresh_due(1_100 + RETRY));
    // A hidden board waits to be shown.
    board.shown = false;
    assert!(!board.refresh_due(2_000));
}

#[test]
fn only_changes_that_may_show_on_the_board_refresh_it() {
    let tasks = vec![issue("WEB-1", None, None), issue("WEB-7", None, None)];
    let changed = |keys: &[&str]| keys.iter().map(|key| key.to_string()).collect::<Vec<_>>();
    assert!(touches(&tasks, 2, &changed(&["WEB-7"])));
    // A task of the board's queue not on it yet: planned into its sprint, say.
    assert!(touches(&tasks, 2, &changed(&["web-42"])));
    assert!(!touches(&tasks, 2, &changed(&["TRACK-142"])));
    assert!(touches(&tasks, 2, &changed(&["TRACK-142", "WEB-1"])));
    // A board read in part, an empty one: anything may be on it.
    assert!(touches(&tasks, 700, &changed(&["TRACK-142"])));
    assert!(touches(&[], 0, &changed(&["TRACK-142"])));
}

#[test]
fn a_failed_sprints_read_keeps_the_sprint_shown() {
    let sprint = |id: i64, status: &str| Sprint {
        id: Value::from(id),
        name: format!("Sprint {id}"),
        status: status.into(),
        start_date: Some("2026-11-25".into()),
        end_date: Some("2026-12-08".into()),
        ..Sprint::default()
    };
    let today = "2026-12-02";
    let shown = Some(sprint(8, "in_progress"));
    assert_eq!(
        sprint_after(shown.clone(), None, false, today),
        (shown.clone(), true)
    );
    // Another board's sprint doesn't filter this one.
    assert_eq!(sprint_after(shown.clone(), None, true, today), (None, true));
    let read = [sprint(9, "in_progress")];
    assert_eq!(
        sprint_after(shown.clone(), Some(&read), false, today),
        (Some(sprint(9, "in_progress")), false)
    );
    // A kanban board: no sprints, read well.
    assert_eq!(sprint_after(shown, Some(&[]), false, today), (None, false));
}
