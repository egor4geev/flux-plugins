//! Messages between the service and the windows' instances (JSON over `service.send`):
//! windows ask for the full snapshot, forward connection/settings/session/chat actions;
//! the service broadcasts connection, settings, sessions, activity log, and mirror chat updates.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A window's instance to the service.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum ToService {
    /// Send me the full state snapshot.
    Hello,
    /// Save a new bot token in Flux's encrypted secrets and connect.
    SetToken(String),
    /// Remove the saved bot token and disconnect.
    ClearToken,
    /// A new binding link (the old code ends).
    NewCode,
    /// Forget the owner: the bot waits for a new binding.
    Unbind,
    /// Ask Telegram again: the topics turned on, the other program gone.
    CheckAgain,
    /// Update "messages that came while Flux was closed" (`ask` | `always` | `never`).
    SetLate(String),
    /// Update "don't sleep on the power adapter while the bot is on".
    SetAwake(bool),
    /// Open a Telegram topic for an existing agent session.
    ContinueSession(String),
    /// Clear the in-memory activity log.
    ClearLog,
    /// Mark a mirror chat topic as read (resets unread count).
    MarkTopicRead(i64),
    /// Send a user message from the Flux window into the real bot chat topic.
    ChatSend { thread: i64, text: String },
    /// Press an inline button from the Flux window in the real bot chat topic.
    ChatPress {
        thread: i64,
        message_id: i64,
        data: String,
    },
}

/// The service to the windows.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum ToWindow {
    /// Connection state (used by both the Settings block and the large window).
    Connection(Connection),
    /// Full state snapshot in reply to [`ToService::Hello`].
    Snapshot(Box<WindowSnapshot>),
    /// Bot display name, username, and bound owner name.
    BotInfo {
        title: String,
        username: String,
        owner: Option<String>,
    },
    /// Settings synced with Flux Settings and `/settings`.
    Settings {
        late_mode: String,
        awake_on_power: bool,
    },
    /// Open agent sessions list.
    Sessions(Vec<SessionEntry>),
    /// In-memory activity log (newest first, never containing message bodies or prompts).
    Log(Vec<LogEntry>),
    /// Mirror chat topics (General + session topics).
    Topics(Vec<MirrorTopic>),
    /// Incremental message changes for a single mirror chat topic.
    TopicMessages {
        thread: i64,
        upsert: Vec<MirrorMessage>,
        remove: Vec<String>,
        clear: bool,
    },
    /// Focus a topic in the right-hand chat pane (e.g. after "Continue in Telegram").
    SelectTopic(i64),
    /// Short feedback notice from a local button press.
    Toast(String),
}

/// Full state pushed to a window on `Hello`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct WindowSnapshot {
    pub connection: Connection,
    pub bot_title: String,
    pub bot_username: String,
    pub bound_owner: Option<String>,
    pub late_mode: String,
    pub awake_on_power: bool,
    pub sessions: Vec<SessionEntry>,
    pub log: Vec<LogEntry>,
    pub topics: Vec<MirrorTopic>,
    pub messages: BTreeMap<i64, Vec<MirrorMessage>>,
}

/// The bot's state, as the settings and large window show it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub enum Connection {
    /// No token in the settings.
    #[default]
    NoToken,
    /// `getMe` is on its way.
    Checking,
    /// The token doesn't work (401).
    BadToken,
    /// The token works, but the bot's topics are off in @BotFather.
    NoTopics { bot: String },
    /// Waiting for the owner: the link with the one-time code (`https://t.me/<bot>?start=<code>`).
    Unbound { bot: String, link: String },
    /// Bound and polling.
    Ready { bot: String, owner: String },
    /// Another program polls this bot (409).
    Conflict { bot: String },
    /// No connection to Telegram; it retries by itself.
    Offline { bot: String, error: String },
}

impl Connection {
    /// Whether a token is currently configured.
    pub fn has_token(&self) -> bool {
        !matches!(self, Connection::NoToken)
    }

    /// Whether the bot is linked and actively polling.
    pub fn is_ready(&self) -> bool {
        matches!(self, Connection::Ready { .. })
    }
}

/// Session state shown on the Sessions page.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionStatus {
    Waiting,
    Working,
    Planning,
    Done,
    Idle,
}

/// One open agent session on the Sessions page.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SessionEntry {
    pub id: String,
    pub title: String,
    pub agent: String,
    pub agent_name: String,
    pub state: SessionStatus,
    pub topic_thread: Option<i64>,
    pub updated: i64,
}

/// Category of an activity log entry (matches «Все | Команды | Решения | Сбои»).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LogKind {
    Command,
    Decision,
    Failure,
}

/// One in-memory activity log entry: kind, icon, title, outcome, local HH:MM time.
/// Never stores user message texts, prompts, or tokens.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LogEntry {
    pub id: u64,
    pub time: String,
    pub kind: LogKind,
    pub icon: String,
    pub warning: bool,
    pub title: String,
    pub outcome: String,
}

/// One topic tab in the right-hand mirror chat.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MirrorTopic {
    pub thread: i64,
    pub title: String,
    pub is_general: bool,
    pub session: Option<String>,
    pub unread: u32,
}

/// One inline button under a mirrored bot message.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MirrorButton {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Format of a mirrored message body.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MirrorFormat {
    Html,
    Markdown,
    Plain,
}

/// One mirrored message in a topic (in memory only, capped at 200 per topic).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MirrorMessage {
    pub id: String,
    pub tg_message_id: Option<i64>,
    pub order: u64,
    pub date: i64,
    pub outgoing: bool,
    pub text: String,
    pub format: MirrorFormat,
    pub keyboard: Vec<Vec<MirrorButton>>,
    pub is_draft: bool,
}
