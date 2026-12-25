//! The Settings → Flux Remote «Binding» block (`location = "settings"`), preserved from 0.9.0.

use flux_plugin_api::tr;
use flux_plugin_api::view::*;

use crate::model::Connection;
use crate::window::Window;

/// Renders the Settings page binding block.
pub fn render(state: &Window) -> Element {
    let dim = |id: &str, words: &str| text(id, [span(words).tone(Tone::Dim)]);
    let line = |id: &str, words: &str, tone: Tone| text(id, [span(words).tone(tone)]);
    let check_again = || button("check-again", &tr("Check Again")).into();
    let children: Vec<Element> = match &state.connection {
        Connection::NoToken => Vec::new(),
        Connection::Checking => vec![dim("checking", &tr("Checking the bot…"))],
        Connection::Unbound { link, .. } if link.is_empty() => {
            vec![dim("checking", &tr("Checking the bot…"))]
        }
        Connection::Unbound { link, .. } => {
            let copied = state.copied.as_ref() == Some(link);
            vec![
                label(
                    "hint",
                    &tr("Open the link on your phone or point its camera at the code"),
                ),
                qr("qr", link),
                text("link", [span(link).code()]),
                row(
                    "link-buttons",
                    [
                        button("copy", &tr(if copied { "Copied" } else { "Copy" })).into(),
                        button("new-link", &tr("New Link")).into(),
                    ],
                ),
            ]
        }
        Connection::Ready { bot, owner } => vec![
            line(
                "owner",
                &tr("Bound to {0}").replace("{0}", owner),
                Tone::Success,
            ),
            dim(
                "about",
                &tr("{0} answers only you; the sessions are topics of its chat.")
                    .replace("{0}", bot),
            ),
            row("owner-buttons", [button("unbind", &tr("Unbind")).into()]),
        ],
        Connection::NoTopics { .. } => vec![
            line(
                "no-topics",
                &tr(
                    "The bot's topics are off. Turn them on in @BotFather: the bot's settings → topics.",
                ),
                Tone::Warning,
            ),
            row("topics-buttons", [check_again()]),
        ],
        Connection::BadToken => vec![line(
            "bad-token",
            &tr("The token doesn't fit — check it in @BotFather"),
            Tone::Error,
        )],
        Connection::Conflict { .. } => vec![
            line(
                "conflict",
                &tr("Another program or another Flux polls this bot"),
                Tone::Error,
            ),
            row("conflict-buttons", [check_again()]),
        ],
        Connection::Offline { error, .. } => vec![
            line(
                "offline",
                &tr("No connection to Telegram: {0}").replace("{0}", error),
                Tone::Warning,
            ),
            dim("retrying", &tr("Flux tries again by itself.")),
        ],
    };
    column("root", children)
}
