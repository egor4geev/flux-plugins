//! Connection page of the Flux Remote large window (`remote`, `remote-setup`, `st-pl-bot-*`).

use flux_plugin_api::view::*;
use flux_plugin_api::{tr, trf};

use crate::late;
use crate::model::Connection;
use crate::ui::{PAGE_WIDTH, connection_badge, connection_note};
use crate::window::Window;

/// QR code side in the Access card (matches prototype 136px).
const PAIR_QR_SIZE: u32 = 136;

pub fn page(state: &Window) -> Element {
    let mut blocks = vec![
        title("title", &tr("Connection")),
        note(
            "about",
            &tr("Agents from your phone through your Telegram bot."),
        ),
    ];

    if let Some(banner) = alert_banner(&state.connection) {
        blocks.push(banner);
    }

    blocks.push(heading("bot-heading", &tr("Bot")));
    blocks.push(bot_group(state));

    if let Some(access) = access_section(state) {
        blocks.push(heading("access-heading", &tr("Access")));
        blocks.push(access);
    }

    blocks.push(heading(
        "late-heading",
        &tr("Messages that came while Flux was closed"),
    ));
    blocks.push(late_segments(&state.late_mode));

    blocks.push(heading("computer-heading", &tr("Computer")));
    blocks.push(computer_group(state.awake_on_power));

    flux_plugin_api::view::page("connection-page", PAGE_WIDTH, blocks)
}

fn alert_banner(connection: &Connection) -> Option<Element> {
    let (icon, title_text, body_text) = match connection {
        Connection::BadToken => (
            "error",
            tr("Token doesn't fit"),
            tr("Check it in @BotFather and paste it again."),
        ),
        Connection::Conflict { .. } => (
            "warning",
            tr("Bot is busy"),
            tr("Another program or another Flux polls this bot."),
        ),
        Connection::NoTopics { .. } => (
            "warning",
            tr("Topics are off"),
            tr("Turn them on in @BotFather: the bot's settings → topics."),
        ),
        Connection::Offline { .. } => (
            "warning",
            tr("No connection to Telegram"),
            tr("Flux tries again by itself."),
        ),
        _ => return None,
    };
    Some(
        group(
            "conn-notice",
            [setting(
                "conn-notice-row",
                [
                    column(
                        "conn-notice-text",
                        [
                            text("conn-notice-title", [span(&title_text).bold()]),
                            note("conn-notice-body", &body_text),
                        ],
                    ),
                    button("check-again", &tr("Check Again")).into(),
                ],
            )],
        )
        .icon(icon),
    )
}

fn bot_group(state: &Window) -> Element {
    let token_row = if state.connection.has_token() {
        setting(
            "token-row",
            [
                column(
                    "token-text",
                    [
                        label("token-name", &tr("Bot token")),
                        note("token-note", &tr("Kept encrypted on this computer.")),
                    ],
                ),
                text("token-mask", [span("••••••••").code().tone(Tone::Muted)]),
                button("clear-token", &tr("Clear")).into(),
            ],
        )
    } else {
        let mut entry = vec![
            label("token-name", &tr("Bot token")),
            note(
                "token-note",
                &tr(
                    "Make a bot with @BotFather in Telegram, turn on its topics there and paste its token here.",
                ),
            ),
            row(
                "token-input-row",
                [
                    password_field(
                        &format!("token-field-{}", state.token_field_gen),
                        &state.token_draft,
                        Some("123456:AA…"),
                    ),
                    button("save-token", &tr("Save")).primary().into(),
                ],
            ),
        ];
        if let Some(err) = &state.token_error {
            entry.push(text("token-error", [span(err).tone(Tone::Error)]));
        }
        column("token-entry", entry)
    };

    let (state_label, state_tone) = connection_badge(&state.connection);
    let conn_row = setting(
        "conn-row",
        [
            column(
                "conn-text",
                [
                    label("conn-name", &tr("Connection")),
                    note("conn-note", &connection_note(&state.connection)),
                ],
            ),
            status("conn-state", &state_label, state_tone),
        ],
    );

    group("bot-group", [token_row, conn_row])
}

fn access_section(state: &Window) -> Option<Element> {
    if state.is_bound() {
        let subtitle = match &state.bound_owner {
            Some(owner) if !owner.trim().is_empty() => {
                trf("{0} · the bot doesn't answer anyone else.", &[owner])
            }
            _ => tr("The bot doesn't answer anyone else."),
        };
        return Some(group(
            "access-group",
            [setting(
                "access-row",
                [
                    column(
                        "access-text",
                        [
                            label("access-name", &tr("Linked to your Telegram")),
                            note("access-note", &subtitle),
                        ],
                    ),
                    button("unbind", &tr("Unlink…")).into(),
                ],
            )],
        ));
    }
    if let Connection::Unbound { link, .. } = &state.connection {
        if link.is_empty() {
            return Some(group(
                "access-group",
                [note("access-checking", &tr("Checking the bot…"))],
            ));
        }
        let copied = state.copied.as_ref() == Some(link);
        let short_link = link.strip_prefix("https://").unwrap_or(link.as_str());
        return Some(group(
            "access-group",
            [row(
                "pair-row",
                [
                    qr("pair-qr", link).width(PAIR_QR_SIZE),
                    column(
                        "pair-info",
                        [
                            label("pair-head", &tr("Point your phone's camera at the code")),
                            text(
                                "pair-link",
                                [
                                    span(&tr("Or open the link: ")).tone(Tone::Muted),
                                    span(short_link).code().tone(Tone::Muted),
                                ],
                            ),
                            row(
                                "pair-buttons",
                                [
                                    button("copy", &tr(if copied { "Copied" } else { "Copy" }))
                                        .into(),
                                    button("new-link", &tr("New Link")).look(Look::Quiet).into(),
                                ],
                            ),
                        ],
                    ),
                ],
            )],
        ));
    }
    None
}

fn late_segments(current: &str) -> Element {
    let options = [
        ("late-ask", late::ASK, "Ask"),
        ("late-always", late::ALWAYS, "Run always"),
        ("late-never", late::NEVER, "Don't run"),
    ];
    let buttons = options.into_iter().map(|(id, value, title)| {
        let btn = button(id, &tr(title));
        if current == value { btn.primary() } else { btn }
    });
    segments("late-choice", buttons)
}

fn computer_group(awake: bool) -> Element {
    group(
        "computer-group",
        [setting(
            "awake-row",
            [
                column(
                    "awake-text",
                    [
                        label(
                            "awake-name",
                            &tr("Don't sleep on the power adapter while the bot is on"),
                        ),
                        note(
                            "awake-note",
                            &tr("A closed lid still puts a laptop to sleep."),
                        ),
                    ],
                ),
                switch("awake-switch", "", awake),
            ],
        )],
    )
}
