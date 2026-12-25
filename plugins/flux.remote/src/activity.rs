//! In-memory activity log for the Flux Remote large window.
//!
//! Records what arrived from the phone (or from the Flux Remote mirror chat) and how it ended.
//! Privacy rule: never persists to disk and never stores user message texts, prompts, agent
//! answers, or bot tokens — only the entry kind, local HH:MM timestamp, icon, short title (action
//! or session name), and outcome.

use flux_plugin_api::system::LocalTime;

use crate::bot::Bot;
use crate::host::{Host, trf};
use crate::model::{Connection, LogEntry, LogKind, ToWindow};

/// Maximum entries retained in memory.
pub const MAX_ENTRIES: usize = 200;

#[derive(Default)]
pub struct State {
    entries: Vec<LogEntry>,
    next_id: u64,
    offline_since_ms: Option<u64>,
    offline_entry_id: Option<u64>,
}

impl State {
    pub fn entries(&self) -> Vec<LogEntry> {
        self.entries.clone()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.offline_entry_id = None;
    }

    fn push(
        &mut self,
        host: &dyn Host,
        kind: LogKind,
        icon: &str,
        warning: bool,
        title: String,
        outcome: String,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let secs = (host.now_ms() / 1000) as i64;
        let time = LocalTime::at(secs, host.utc_offset(secs)).hm();
        self.entries.insert(
            0,
            LogEntry {
                id,
                time,
                kind,
                icon: icon.to_string(),
                warning,
                title,
                outcome,
            },
        );
        if self.entries.len() > MAX_ENTRIES {
            self.entries.truncate(MAX_ENTRIES);
        }
        id
    }
}

/// Appends one entry and broadcasts the updated log to all windows.
pub fn record(
    bot: &mut Bot,
    host: &mut dyn Host,
    kind: LogKind,
    icon: &str,
    warning: bool,
    title: impl Into<String>,
    outcome: impl Into<String>,
) {
    bot.activity
        .push(host, kind, icon, warning, title.into(), outcome.into());
    host.broadcast(&ToWindow::Log(bot.activity.entries()));
}

/// Clears all entries and broadcasts the empty log.
pub fn clear(bot: &mut Bot, host: &mut dyn Host) {
    bot.activity.clear();
    host.broadcast(&ToWindow::Log(Vec::new()));
}

/// Records connection failures and recovery durations without leaking the token.
pub fn on_connection_change(
    bot: &mut Bot,
    host: &mut dyn Host,
    prev: &Connection,
    next: &Connection,
) {
    let mut changed = false;
    match next {
        Connection::Offline { .. } => {
            if !matches!(prev, Connection::Offline { .. }) {
                bot.activity.offline_since_ms = Some(host.now_ms());
                let id = bot.activity.push(
                    host,
                    LogKind::Failure,
                    "warning",
                    true,
                    host.tr("No connection to Telegram"),
                    host.tr("Trying again"),
                );
                bot.activity.offline_entry_id = Some(id);
                changed = true;
            }
        }
        Connection::Ready { .. } | Connection::Unbound { .. } => {
            if let Some(since) = bot.activity.offline_since_ms.take() {
                let secs = host.now_ms().saturating_sub(since) / 1000;
                let outcome = if secs >= 1 {
                    trf(host, "Recovered in {0} s", &[&secs])
                } else {
                    host.tr("Recovered")
                };
                if let Some(id) = bot.activity.offline_entry_id.take()
                    && let Some(entry) = bot.activity.entries.iter_mut().find(|e| e.id == id)
                {
                    entry.outcome = outcome;
                } else {
                    bot.activity.push(
                        host,
                        LogKind::Failure,
                        "warning",
                        true,
                        host.tr("No connection to Telegram"),
                        outcome,
                    );
                }
                changed = true;
            }
        }
        Connection::BadToken => {
            bot.activity.offline_since_ms = None;
            bot.activity.offline_entry_id = None;
            bot.activity.push(
                host,
                LogKind::Failure,
                "warning",
                true,
                host.tr("Token doesn't fit"),
                host.tr("Check it in @BotFather"),
            );
            changed = true;
        }
        Connection::Conflict { .. } => {
            bot.activity.offline_since_ms = None;
            bot.activity.offline_entry_id = None;
            bot.activity.push(
                host,
                LogKind::Failure,
                "warning",
                true,
                host.tr("Bot is busy"),
                host.tr("Another program polls this bot"),
            );
            changed = true;
        }
        Connection::NoTopics { .. } => {
            bot.activity.offline_since_ms = None;
            bot.activity.offline_entry_id = None;
            bot.activity.push(
                host,
                LogKind::Failure,
                "warning",
                true,
                host.tr("Topics are off"),
                host.tr("Turn them on in @BotFather"),
            );
            changed = true;
        }
        Connection::NoToken | Connection::Checking => {
            if matches!(next, Connection::NoToken) {
                bot.activity.offline_since_ms = None;
                bot.activity.offline_entry_id = None;
            }
        }
    }
    if changed {
        host.broadcast(&ToWindow::Log(bot.activity.entries()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    #[test]
    fn entries_are_newest_first_capped_and_clearable() {
        let mut host = FakeHost::default();
        let mut bot = Bot::new(&host);
        for i in 0..(MAX_ENTRIES + 15) {
            record(
                &mut bot,
                &mut host,
                LogKind::Command,
                "slash",
                false,
                format!("/cmd-{i}"),
                "Done",
            );
        }
        let entries = bot.activity.entries();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries[0].title, format!("/cmd-{}", MAX_ENTRIES + 14));
        clear(&mut bot, &mut host);
        assert!(bot.activity.entries().is_empty());
    }

    #[test]
    fn offline_recovery_updates_existing_entry_with_elapsed_seconds() {
        let mut host = FakeHost::default();
        let mut bot = Bot::new(&host);
        let ready = Connection::Ready {
            bot: "@b".into(),
            owner: "Egor".into(),
        };
        let offline = Connection::Offline {
            bot: "@b".into(),
            error: "timeout".into(),
        };
        on_connection_change(&mut bot, &mut host, &ready, &offline);
        assert_eq!(bot.activity.entries().len(), 1);
        assert_eq!(bot.activity.entries()[0].outcome, "Trying again");
        host.now += 40_000;
        on_connection_change(&mut bot, &mut host, &offline, &ready);
        let entries = bot.activity.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].outcome, "Recovered in 40 s");
        assert!(entries[0].warning);
    }
}
