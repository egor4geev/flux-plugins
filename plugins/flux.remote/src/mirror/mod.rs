//! Real-time in-memory mirror of the Telegram bot chat for the Flux Remote large window.
//!
//! Captures topics, bot messages, user messages, live drafts, edits, deletions, and inline
//! keyboards (capped at [`MAX_TOPIC_MESSAGES`] per topic, in memory only — never written to disk).
//! Messages typed and inline buttons pressed inside Flux route through the exact same bot handlers
//! as Telegram updates, including all confirmations; typed text is also echoed to Telegram as
//! `"From Flux: …"` (`"Из Flux: …"`) so the phone stays in sync.

use std::collections::{BTreeMap, BTreeSet};

mod capture;

pub use capture::on_tg_call;

use crate::bot::Bot;
use crate::general::folder_name;
use crate::host::{Host, trf};
use crate::model::{Connection, MirrorFormat, MirrorMessage, MirrorTopic, ToWindow};
use crate::render::{cut, escape};
use crate::telegram::{self, CallbackQuery, Chat, Message, StoppedGeneration, User};
use crate::transport::{Lane, Module, Purpose};

/// Maximum mirrored messages kept in memory per topic.
pub const MAX_TOPIC_MESSAGES: usize = 200;

/// The echo of a long text is cut: Telegram takes 4096 characters, and escaping adds to them.
const ECHO_MOST: usize = 3000;

/// Synthetic button callback payload for stopping a live streaming draft from the Flux chat pane.
pub const STOP_DATA: &str = "__stop__";

#[derive(Default)]
pub struct State {
    pub(super) topics: BTreeMap<i64, TopicBuffer>,
    /// Temporary topics (e.g. `/new` before binding to a session): thread -> title.
    pub(super) extra_topics: BTreeMap<i64, String>,
    pub(super) unread: BTreeMap<i64, u32>,
    next_order: u64,
    next_local_id: i64,
    /// Active streaming draft per thread: thread -> draft_id.
    pub(super) active_drafts: BTreeMap<i64, i64>,
    /// Drafts already finished or stopped; late `sendMessageDraft` completions are ignored.
    pub(super) ended_drafts: BTreeSet<i64>,
    /// Currently selected topic in the open Flux Remote window (doesn't accrue unread badges).
    active_thread: Option<i64>,
    /// True while dispatching an action originating from the Flux window (not Telegram).
    pub local_origin: bool,
}

#[derive(Default)]
pub(super) struct TopicBuffer {
    pub(super) messages: Vec<MirrorMessage>,
}

impl TopicBuffer {
    pub(super) fn upsert(&mut self, mut incoming: MirrorMessage) -> (MirrorMessage, Vec<String>) {
        if let Some(existing) = self.messages.iter_mut().find(|m| m.id == incoming.id) {
            incoming.order = existing.order;
            *existing = incoming.clone();
            return (incoming, Vec::new());
        }
        self.messages.push(incoming.clone());
        let mut removed = Vec::new();
        if self.messages.len() > MAX_TOPIC_MESSAGES {
            let overflow = self.messages.len() - MAX_TOPIC_MESSAGES;
            removed = self.messages.drain(..overflow).map(|old| old.id).collect();
        }
        (incoming, removed)
    }

    pub(super) fn remove_by_id(&mut self, id: &str) -> bool {
        let before = self.messages.len();
        self.messages.retain(|m| m.id != id);
        self.messages.len() != before
    }
}

impl State {
    pub(super) fn next_order(&mut self) -> u64 {
        self.next_order += 1;
        self.next_order
    }

    fn next_local_id(&mut self) -> i64 {
        self.next_local_id -= 1;
        self.next_local_id
    }

    pub fn clear(&mut self) {
        self.topics.clear();
        self.extra_topics.clear();
        self.unread.clear();
        self.active_drafts.clear();
        self.ended_drafts.clear();
        self.active_thread = None;
    }

    pub fn messages_snapshot(&self) -> BTreeMap<i64, Vec<MirrorMessage>> {
        self.topics
            .iter()
            .map(|(thread, buf)| (*thread, buf.messages.clone()))
            .collect()
    }

    pub fn mark_read(&mut self, thread: i64) -> bool {
        self.active_thread = Some(thread);
        self.unread.remove(&thread).is_some()
    }

    pub(super) fn is_active_topic(&self, thread: i64, general: Option<i64>) -> bool {
        self.active_thread == Some(thread)
            || (self.active_thread.is_none() && Some(thread) == general)
    }
}

/// Builds the ordered list of topics shown as tabs in the mirror chat.
pub fn topic_list(bot: &Bot, host: &dyn Host) -> Vec<MirrorTopic> {
    let mut list = Vec::new();
    if let Some(general) = bot.store.general {
        list.push(MirrorTopic {
            thread: general,
            title: host.tr("General"),
            is_general: true,
            session: None,
            unread: bot.mirror.unread.get(&general).copied().unwrap_or(0),
        });
    }
    for topic in &bot.store.topics {
        let title = if !topic.title.trim().is_empty() {
            topic.title.clone()
        } else if !topic.project.is_empty() {
            folder_name(&topic.project)
        } else {
            host.tr("Untitled session")
        };
        list.push(MirrorTopic {
            thread: topic.thread,
            title,
            is_general: false,
            session: Some(topic.session.clone()),
            unread: bot.mirror.unread.get(&topic.thread).copied().unwrap_or(0),
        });
    }
    for (&thread, title) in &bot.mirror.extra_topics {
        if Some(thread) == bot.store.general
            || bot.store.topics.iter().any(|topic| topic.thread == thread)
        {
            continue;
        }
        list.push(MirrorTopic {
            thread,
            title: title.clone(),
            is_general: false,
            session: None,
            unread: bot.mirror.unread.get(&thread).copied().unwrap_or(0),
        });
    }
    list
}

/// Broadcasts the current topic tabs to all windows.
pub fn broadcast_topics(bot: &Bot, host: &mut dyn Host) {
    host.broadcast(&ToWindow::Topics(topic_list(bot, host)));
}

/// Marks a topic read (clears its unread badge) and broadcasts updated topics if changed.
pub fn mark_read(bot: &mut Bot, host: &mut dyn Host, thread: i64) {
    if bot.mirror.mark_read(thread) {
        broadcast_topics(bot, host);
    }
}

/// Clears all mirrored state (on unbind or token clear).
pub fn forget(bot: &mut Bot, host: &mut dyn Host) {
    bot.mirror.clear();
    host.broadcast(&ToWindow::Topics(Vec::new()));
}

/// Records an incoming user message from Telegram into the mirror. It adds no unread badge: these are
/// the owner's own words.
pub fn on_incoming_user_message(
    bot: &mut Bot,
    host: &mut dyn Host,
    message: &Message,
    effective_thread: i64,
) {
    let text = incoming_display_text(host, message);
    if text.is_empty() {
        return;
    }
    let order = bot.mirror.next_order();
    let date = if message.date > 0 {
        message.date
    } else {
        (host.now_ms() / 1000) as i64
    };
    let mirrored = MirrorMessage {
        id: format!("tg:{}", message.message_id),
        tg_message_id: Some(message.message_id),
        order,
        date,
        outgoing: true,
        text,
        format: MirrorFormat::Plain,
        keyboard: Vec::new(),
        is_draft: false,
    };
    let (upserted, removed) = bot
        .mirror
        .topics
        .entry(effective_thread)
        .or_default()
        .upsert(mirrored);
    host.broadcast(&ToWindow::TopicMessages {
        thread: effective_thread,
        upsert: vec![upserted],
        remove: removed,
        clear: false,
    });
}

fn incoming_display_text(host: &dyn Host, message: &Message) -> String {
    let words = message.words().trim();
    if message.photo.is_some() {
        if words.is_empty() {
            format!("[{}]", host.tr("Photo"))
        } else {
            format!("[{}] {words}", host.tr("Photo"))
        }
    } else if let Some(doc) = &message.document {
        let name = doc.file_name.as_deref().unwrap_or("file");
        let label = trf(host, "File: {0}", &[&name]);
        if words.is_empty() {
            format!("[{label}]")
        } else {
            format!("[{label}] {words}")
        }
    } else {
        words.to_string()
    }
}

/// Removes a live draft from the mirror (e.g. when stopped or turn ends).
pub fn clear_draft(bot: &mut Bot, host: &mut dyn Host, thread: i64) {
    let Some(draft_id) = bot.mirror.active_drafts.remove(&thread) else {
        return;
    };
    bot.mirror.ended_drafts.insert(draft_id);
    let key = format!("draft:{draft_id}");
    if bot
        .mirror
        .topics
        .get_mut(&thread)
        .is_some_and(|buf| buf.remove_by_id(&key))
    {
        host.broadcast(&ToWindow::TopicMessages {
            thread,
            upsert: Vec::new(),
            remove: vec![key],
            clear: false,
        });
    }
}

/// Routes a text message typed in the Flux Remote large window through the real bot pipeline,
/// and echoes `"From Flux: …"` to Telegram so the phone sees it too.
pub fn on_flux_send(bot: &mut Bot, host: &mut dyn Host, thread: i64, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let Some(chat) = bot.chat() else { return };
    if !matches!(bot.connection, Connection::Ready { .. }) {
        host.broadcast(&ToWindow::Toast(host.tr("No connection to Telegram")));
        return;
    }
    let now_s = (host.now_ms() / 1000) as i64;
    let local_id = bot.mirror.next_local_id();
    let order = bot.mirror.next_order();
    let mirrored = MirrorMessage {
        id: format!("local:{local_id}"),
        tg_message_id: None,
        order,
        date: now_s,
        outgoing: true,
        text: text.to_string(),
        format: MirrorFormat::Plain,
        keyboard: Vec::new(),
        is_draft: false,
    };
    let (upserted, removed) = bot
        .mirror
        .topics
        .entry(thread)
        .or_default()
        .upsert(mirrored);
    host.broadcast(&ToWindow::TopicMessages {
        thread,
        upsert: vec![upserted],
        remove: removed,
        clear: false,
    });

    // Show on the phone what was typed from Flux (tagged Module::Mirror so Mirror doesn't re-add it).
    let echo = cut(&trf(host, "From Flux: {0}", &[&text]), ECHO_MOST);
    bot.call(
        host,
        telegram::send_message(chat, Some(thread), &escape(&echo), None).silent(),
        Lane::Topic(thread),
        Purpose::new(Module::Mirror, "echo"),
    );

    let owner_name = bot
        .store
        .owner
        .as_ref()
        .map(|owner| owner.name.clone())
        .unwrap_or_default();
    let synthetic = Message {
        message_id: local_id,
        message_thread_id: Some(thread),
        is_topic_message: Some(true),
        from: Some(User {
            id: chat,
            is_bot: false,
            first_name: owner_name,
            ..Default::default()
        }),
        chat: Chat {
            id: chat,
            kind: "private".into(),
        },
        date: now_s,
        text: Some(text.to_string()),
        ..Default::default()
    };
    bot.mirror.local_origin = true;
    bot.on_local_message(host, synthetic);
    bot.mirror.local_origin = false;
}

/// Routes an inline button press from the Flux Remote large window through the real bot pipeline.
pub fn on_flux_press(bot: &mut Bot, host: &mut dyn Host, thread: i64, message_id: i64, data: &str) {
    let Some(chat) = bot.chat() else { return };
    if !matches!(bot.connection, Connection::Ready { .. }) {
        host.broadcast(&ToWindow::Toast(host.tr("No connection to Telegram")));
        return;
    }
    if data == STOP_DATA {
        if let Some(&draft_id) = bot.mirror.active_drafts.get(&thread) {
            clear_draft(bot, host, thread);
            let stopped = StoppedGeneration {
                chat: Chat {
                    id: chat,
                    kind: "private".into(),
                },
                message_thread_id: Some(thread),
                draft_id,
            };
            bot.mirror.local_origin = true;
            crate::conversation::on_stop(bot, host, &stopped);
            bot.mirror.local_origin = false;
        }
        return;
    }
    let owner_name = bot
        .store
        .owner
        .as_ref()
        .map(|owner| owner.name.clone())
        .unwrap_or_default();
    let query = CallbackQuery {
        // Empty id marks a local press: answer_press won't send answerCallbackQuery to Telegram.
        id: String::new(),
        from: User {
            id: chat,
            is_bot: false,
            first_name: owner_name,
            ..Default::default()
        },
        message: Some(Message {
            message_id,
            message_thread_id: Some(thread),
            is_topic_message: Some(true),
            chat: Chat {
                id: chat,
                kind: "private".into(),
            },
            ..Default::default()
        }),
        data: Some(data.to_string()),
    };
    bot.mirror.local_origin = true;
    bot.on_local_press(host, query);
    bot.mirror.local_origin = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeHost, GENERAL, Telegram, bound_bot};
    use serde_json::json;

    #[test]
    fn mirror_caps_at_200_messages_per_topic() {
        let mut buf = TopicBuffer::default();
        for i in 1..=(MAX_TOPIC_MESSAGES + 10) {
            let msg = MirrorMessage {
                id: format!("tg:{i}"),
                tg_message_id: Some(i as i64),
                order: i as u64,
                date: 1000 + i as i64,
                outgoing: false,
                text: format!("msg {i}"),
                format: MirrorFormat::Plain,
                keyboard: Vec::new(),
                is_draft: false,
            };
            buf.upsert(msg);
        }
        assert_eq!(buf.messages.len(), MAX_TOPIC_MESSAGES);
        assert_eq!(buf.messages[0].id, "tg:11");
        assert_eq!(buf.messages.last().unwrap().id, "tg:210");
    }

    #[test]
    fn flux_send_echoes_to_telegram_and_routes_through_real_commands() {
        let mut host = FakeHost::default();
        let mut bot = bound_bot(&mut host);
        bot.connection = Connection::Ready {
            bot: "@flux_bot".into(),
            owner: "Egor".into(),
        };
        let mut tg = Telegram::default();
        on_flux_send(&mut bot, &mut host, GENERAL, "/settings");
        let calls = tg.flush(&mut bot, &mut host);
        // First call: silent "From Flux: /settings" echo on Telegram.
        assert!(calls.iter().any(|(method, params)| {
            method == "sendMessage"
                && params["text"] == "From Flux: /settings"
                && params["disable_notification"] == json!(true)
        }));
        // Second call: real /settings menu message from the bot.
        let settings_msg = calls
            .iter()
            .find(|(method, params)| {
                method == "sendMessage"
                    && params["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("<b>Settings</b>"))
            })
            .expect("bot sent /settings menu");
        // Mirror has BOTH the outgoing user message and the bot's settings message (NOT the echo!).
        let general_msgs = &bot.mirror.topics[&GENERAL].messages;
        assert!(
            general_msgs
                .iter()
                .any(|m| m.outgoing && m.text == "/settings")
        );
        assert!(!general_msgs.iter().any(|m| m.text.contains("From Flux:")));
        assert!(
            general_msgs
                .iter()
                .any(|m| !m.outgoing && m.text.contains("Settings"))
        );
        // Pressing a button in the mirrored settings message edits it on Telegram AND in the mirror!
        let msg_id = general_msgs
            .iter()
            .find(|m| !m.outgoing && m.text.contains("Settings"))
            .unwrap()
            .tg_message_id
            .unwrap();
        let awake_data = settings_msg.1["reply_markup"]["inline_keyboard"][1][0]["callback_data"]
            .as_str()
            .unwrap()
            .to_string();
        on_flux_press(&mut bot, &mut host, GENERAL, msg_id, &awake_data);
        let edit_calls = tg.flush(&mut bot, &mut host);
        // No answerCallbackQuery sent for local press!
        assert!(
            edit_calls
                .iter()
                .all(|(method, _)| method != "answerCallbackQuery")
        );
        assert!(
            edit_calls
                .iter()
                .any(|(method, _)| method == "editMessageText")
        );
        let edited = bot.mirror.topics[&GENERAL]
            .messages
            .iter()
            .find(|m| m.tg_message_id == Some(msg_id))
            .unwrap();
        assert!(edited.text.contains("Don't sleep on the adapter"));
    }

    #[test]
    fn the_owners_words_from_the_phone_are_not_unread() {
        use crate::testing::{bot_with_topic, user_message};

        let mut host = FakeHost::default();
        let mut bot = bot_with_topic(&mut host, 42, "s1");
        let words = user_message(1, Some(42), "hello").message.unwrap();
        on_incoming_user_message(&mut bot, &mut host, &words, 42);
        assert_eq!(bot.mirror.topics[&42].messages.len(), 1);
        assert!(bot.mirror.unread.is_empty());
    }

    #[test]
    fn the_echo_of_a_long_text_fits_a_telegram_message() {
        let mut host = FakeHost::default();
        let mut bot = bound_bot(&mut host);
        bot.connection = Connection::Ready {
            bot: "@flux_bot".into(),
            owner: "Egor".into(),
        };
        let mut tg = Telegram::default();
        on_flux_send(&mut bot, &mut host, GENERAL, &"ж".repeat(9000));
        let calls = tg.flush(&mut bot, &mut host);
        let echo = calls
            .iter()
            .filter(|(method, _)| method == "sendMessage")
            .find_map(|(_, params)| {
                params["text"]
                    .as_str()
                    .filter(|t| t.starts_with("From Flux"))
            })
            .expect("the echo is sent");
        assert!(echo.encode_utf16().count() <= 4096);
        assert!(echo.ends_with('…'));
    }

    #[test]
    fn activity_log_never_records_prompts_or_tokens() {
        use crate::model::ToService;
        use crate::testing::{bot_with_topic, session, user_message};
        use flux_plugin_api::remote::SessionState;

        let mut host = FakeHost::default();
        let mut bot = bot_with_topic(&mut host, 42, "s1");
        bot.sessions.insert(
            "s1".into(),
            session("s1", "/work/prism", SessionState::Idle),
        );
        let secret_prompt = "TOP_SECRET_PROMPT_DO_NOT_LOG_999";
        let secret_token = "7000000001:TOP_SECRET_TOKEN_888";

        bot.on_window(&mut host, Some(1), ToService::SetToken(secret_token.into()));
        // Simulate sending a prompt into the session topic.
        let update = user_message(1, Some(42), secret_prompt);
        bot.on_local_message(&mut host, update.message.unwrap());

        let entries = bot.activity.entries();
        assert!(!entries.is_empty());
        for entry in &entries {
            assert!(!entry.title.contains(secret_prompt));
            assert!(!entry.outcome.contains(secret_prompt));
            assert!(!entry.title.contains(secret_token));
            assert!(!entry.outcome.contains(secret_token));
        }
    }

    #[test]
    fn service_ipc_updates_settings_and_returns_snapshot() {
        use crate::model::ToService;

        let mut host = FakeHost::default();
        let mut bot = bound_bot(&mut host);
        bot.connection = Connection::Ready {
            bot: "@flux_bot".into(),
            owner: "Egor".into(),
        };
        bot.on_window(&mut host, Some(7), ToService::SetLate("always".into()));
        bot.on_window(&mut host, Some(7), ToService::SetAwake(true));
        assert_eq!(host.settings.get("late-messages"), Some(&json!("always")));
        assert_eq!(host.settings.get("awake-on-power"), Some(&json!(true)));

        host.windows.clear();
        bot.on_window(&mut host, Some(7), ToService::Hello);
        let Some(ToWindow::Snapshot(snap)) = host.windows.last() else {
            panic!("expected Snapshot in reply to Hello");
        };
        assert_eq!(snap.late_mode, "always");
        assert!(snap.awake_on_power);
        assert_eq!(snap.bound_owner.as_deref(), Some("Egor"));
    }
}
