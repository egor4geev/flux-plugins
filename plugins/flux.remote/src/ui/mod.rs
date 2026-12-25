//! UI views for Flux Remote: the large window (`location = "window"`) and the Settings page
//! «Binding» block (`location = "settings"`).

pub mod binding;
pub mod chat;
pub mod connection;
pub mod log;
pub mod sessions;

use flux_plugin_api::view::*;
use flux_plugin_api::{tr, trf};

use crate::model::Connection;
use crate::window::{Page, Window};

/// Left navigation pane width (matches the prototype's 158px rail).
const SECTIONS_WIDTH: u32 = 158;
/// Middle page max content width.
pub const PAGE_WIDTH: u32 = 640;
/// Right mirror chat pane width (matches the prototype's 338px pane).
pub const SIDE_WIDTH: u32 = 338;

/// Renders the entire large window view (`remote`).
pub fn remote_view(state: &Window) -> Element {
    let (status_text, status_tone) = connection_badge(&state.connection);
    let header = toolbar(
        "header",
        [
            status("header-state", &status_text, status_tone),
            icon_button("open-settings", "settings", &tr("Plugin Settings")),
        ],
    );
    let section = |id: &str, name: &str, icon: &str, target: Page| {
        let btn = button(id, &tr(name)).icon(icon);
        if state.page == target {
            btn.primary()
        } else {
            btn
        }
    };
    let sections = pane(
        "sections",
        SECTIONS_WIDTH,
        [navigation(
            "pages",
            [
                section("nav-connection", "Connection", "plug", Page::Connection),
                section("nav-sessions", "Sessions", "chat", Page::Sessions),
                section("nav-log", "Log", "history", Page::Log),
            ],
        )],
    );
    let center = match state.page {
        Page::Connection => connection::page(state),
        Page::Sessions => sessions::page(state),
        Page::Log => log::page(state),
    };
    let right = chat::side(state);
    column("root", [header, row("body", [sections, center, right])])
}

/// Short connection state label and tone shown in the header and in the Connection row.
pub fn connection_badge(connection: &Connection) -> (String, Tone) {
    match connection {
        Connection::NoToken => (tr("Not connected"), Tone::Muted),
        Connection::Checking => (tr("Checking the bot…"), Tone::Muted),
        Connection::BadToken => (tr("Token doesn't fit"), Tone::Error),
        Connection::NoTopics { .. } => (tr("Topics are off"), Tone::Warning),
        Connection::Unbound { .. } => (tr("Waiting for link"), Tone::Warning),
        Connection::Ready { .. } => (tr("Works"), Tone::Success),
        Connection::Conflict { .. } => (tr("Bot is busy"), Tone::Warning),
        Connection::Offline { .. } => (tr("No connection"), Tone::Warning),
    }
}

/// Subtitle text under «Connection» on the Connection page.
pub fn connection_note(connection: &Connection) -> String {
    match connection {
        Connection::NoToken => tr("Save the bot token first."),
        Connection::Checking => tr("Checking the bot…"),
        Connection::BadToken => tr("Check it in @BotFather and paste it again."),
        Connection::NoTopics { .. } => {
            tr("Turn them on in @BotFather: the bot's settings → topics.")
        }
        Connection::Unbound { .. } => {
            tr("Open the link on your phone or point its camera at the code.")
        }
        Connection::Ready { bot, .. } => {
            if bot.is_empty() {
                tr("The bot answers only you.")
            } else {
                trf("{0} answers only you.", &[bot])
            }
        }
        Connection::Conflict { .. } => tr("Another program or another Flux polls this bot."),
        Connection::Offline { .. } => tr("Flux tries again by itself."),
    }
}
