//! Activity Log page of the Flux Remote large window (`remote-log`).

use flux_plugin_api::tr;
use flux_plugin_api::view::*;

use crate::model::{LogEntry, LogKind};
use crate::ui::PAGE_WIDTH;
use crate::window::{LogFilter, Window};

pub fn page(state: &Window) -> Element {
    let filters = [
        ("filter-all", LogFilter::All, "All"),
        ("filter-cmd", LogFilter::Commands, "Commands"),
        ("filter-ask", LogFilter::Decisions, "Decisions"),
        ("filter-err", LogFilter::Failures, "Failures"),
    ];
    let filter_buttons = filters.into_iter().map(|(id, kind, name)| {
        let btn = button(id, &tr(name));
        if state.log_filter == kind {
            btn.primary()
        } else {
            btn
        }
    });
    let mut bar_items = vec![segments("log-filters", filter_buttons), spacer("log-gap")];
    if !state.log.is_empty() {
        bar_items.push(button("clear-log", &tr("Clear")).look(Look::Quiet).into());
    }

    let visible: Vec<&LogEntry> = state
        .log
        .iter()
        .filter(|entry| matches_filter(entry.kind, state.log_filter))
        .collect();

    let body = if visible.is_empty() {
        middle(
            "log-empty",
            320,
            [
                title("log-empty-title", &tr("No entries")),
                note(
                    "log-empty-note",
                    &tr("Commands and answers from your phone will appear here."),
                ),
            ],
        )
        .icon("history")
    } else {
        group(
            "log-lines",
            visible
                .into_iter()
                .enumerate()
                .map(|(index, entry)| log_row(index, entry)),
        )
    };

    flux_plugin_api::view::page(
        "log-page",
        PAGE_WIDTH,
        [
            title("title", &tr("Log")),
            note("about", &tr("What came from your phone and how it ended.")),
            row("log-bar", bar_items),
            body,
        ],
    )
}

fn log_row(index: usize, entry: &LogEntry) -> Element {
    let id = |part: &str| format!("log-{index}-{part}");
    let icon_tone = if entry.warning {
        Tone::Warning
    } else {
        Tone::Muted
    };
    row(
        &id("row"),
        [
            note(&id("time"), &entry.time),
            text(&id("icon"), [span("").tone(icon_tone)]).icon(&entry.icon),
            column(
                &id("text"),
                [
                    label(&id("what"), &entry.title),
                    note(&id("outcome"), &entry.outcome),
                ],
            ),
        ],
    )
}

fn matches_filter(kind: LogKind, filter: LogFilter) -> bool {
    match filter {
        LogFilter::All => true,
        LogFilter::Commands => kind == LogKind::Command,
        LogFilter::Decisions => kind == LogKind::Decision,
        LogFilter::Failures => kind == LogKind::Failure,
    }
}
