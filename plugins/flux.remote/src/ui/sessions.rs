//! Sessions page of the Flux Remote large window (`remote-sessions`).

use flux_plugin_api::tr;
use flux_plugin_api::view::*;

use crate::model::{SessionEntry, SessionStatus};
use crate::ui::PAGE_WIDTH;
use crate::window::Window;

pub fn page(state: &Window) -> Element {
    if state.sessions.is_empty() {
        return flux_plugin_api::view::page(
            "sessions-page",
            PAGE_WIDTH,
            [
                title("title", &tr("Sessions")),
                note(
                    "about",
                    &tr(
                        "A session can be continued from your phone: a topic opens for it in the bot's chat.",
                    ),
                ),
                middle(
                    "sessions-empty",
                    320,
                    [
                        title("sessions-empty-title", &tr("No sessions")),
                        note(
                            "sessions-empty-note",
                            &tr("Start a chat with an agent to continue it from your phone."),
                        ),
                    ],
                )
                .icon("chat"),
            ],
        );
    }
    let ready = state.connection.is_ready();
    let rows = state
        .sessions
        .iter()
        .enumerate()
        .map(|(index, session)| session_row(index, session, ready));
    flux_plugin_api::view::page(
        "sessions-page",
        PAGE_WIDTH,
        [
            title("title", &tr("Sessions")),
            note(
                "about",
                &tr(
                    "A session can be continued from your phone: a topic opens for it in the bot's chat.",
                ),
            ),
            group("sessions-list", rows),
        ],
    )
}

fn session_row(index: usize, session: &SessionEntry, ready: bool) -> Element {
    let id = |part: &str| format!("sess-{index}-{part}");
    let text = column(
        &id("text"),
        [
            label(&id("name"), &session.title).icon(agent_icon(&session.agent)),
            note(&id("state"), &state_label(session.state)),
        ],
    );
    let mut parts = vec![text];
    if session.topic_thread.is_some() {
        parts.push(status(&id("open"), &tr("Topic open"), Tone::Success));
        parts.push(button(&format!("sess-show:{index}"), &tr("Show")).into());
    } else {
        parts.push(
            button(&format!("sess-go:{index}"), &tr("Continue in Telegram"))
                .enabled(ready)
                .into(),
        );
    }
    setting(&id("row"), parts)
}

fn state_label(state: SessionStatus) -> String {
    match state {
        SessionStatus::Waiting => tr("Waiting for an answer"),
        SessionStatus::Planning => tr("Planning"),
        SessionStatus::Working => tr("Working"),
        SessionStatus::Done => tr("Done"),
        SessionStatus::Idle => tr("Idle"),
    }
}

fn agent_icon(agent: &str) -> &'static str {
    match agent.trim().to_ascii_lowercase().as_str() {
        "claude" => "claude",
        "gemini" => "gemini",
        "chatgpt" | "codex" | "openai" => "chatgpt",
        _ => "agent",
    }
}
