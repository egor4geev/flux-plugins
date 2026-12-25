//! Window instance for Flux Remote: manages both the Settings → Flux Remote «Binding» block
//! (`location = "settings"`, id `"binding"`) and the large Flux Remote window
//! (`location = "window"`, id `"remote"`), keeping both in sync with the service over JSON IPC.

use std::collections::BTreeMap;

use flux_plugin_api::conversation as chat;
use flux_plugin_api::dialog::Ask;
use flux_plugin_api::view::set_view;
use flux_plugin_api::{Event, UiEvent, notify, service, system, tr};

use crate::late;
use crate::model::{
    Connection, LogEntry, MirrorMessage, MirrorTopic, SessionEntry, ToService, ToWindow,
};
use crate::ui;
use crate::ui::chat::{CHAT_ID, command_suggestions, decode_button_id, to_conversation_message};

/// The manifest's Settings block (`location = "settings"`).
pub const BLOCK: &str = "binding";

/// The manifest's large window (`location = "window"`).
pub const REMOTE: &str = "remote";

/// Left-rail navigation page in the large window.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    #[default]
    Connection,
    Sessions,
    Log,
}

/// Filter pill selected on the Activity Log page.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogFilter {
    #[default]
    All,
    Commands,
    Decisions,
    Failures,
}

pub struct Window {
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
    pub page: Page,
    pub log_filter: LogFilter,
    pub active_thread: Option<i64>,
    pub token_draft: String,
    pub token_error: Option<String>,
    pub token_field_gen: u64,
    /// The link copied last: «Copied» on the button while it is the one shown.
    pub copied: Option<String>,
    remote_open: bool,
    binding_open: bool,
    snapshot_loaded: bool,
    conversation_seeded: bool,
    seeded_thread: Option<i64>,
    asked_unbind: Option<u64>,
    asked_clear_token: Option<u64>,
    chat_draft: String,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            connection: Connection::default(),
            bot_title: String::new(),
            bot_username: String::new(),
            bound_owner: None,
            late_mode: late::ASK.to_string(),
            awake_on_power: false,
            sessions: Vec::new(),
            log: Vec::new(),
            topics: Vec::new(),
            messages: BTreeMap::new(),
            page: Page::Connection,
            log_filter: LogFilter::All,
            active_thread: None,
            token_draft: String::new(),
            token_error: None,
            token_field_gen: 0,
            copied: None,
            remote_open: false,
            binding_open: false,
            snapshot_loaded: false,
            conversation_seeded: false,
            seeded_thread: None,
            asked_unbind: None,
            asked_clear_token: None,
            chat_draft: String::new(),
        }
    }
}

impl Window {
    pub fn start(&mut self) {
        let _ = service::send_json(&ToService::Hello);
    }

    /// Whether the bot is linked to an owner (stays true during temporary `Conflict` / `Offline`
    /// outages so the Access card and live chat pane remain visible).
    pub fn is_bound(&self) -> bool {
        matches!(self.connection, Connection::Ready { .. })
            || (self.bound_owner.is_some()
                && matches!(
                    self.connection,
                    Connection::Conflict { .. } | Connection::Offline { .. }
                ))
    }

    /// Currently shown topic thread in the right-hand chat pane.
    pub fn effective_thread(&self) -> Option<i64> {
        self.active_thread
            .filter(|id| self.topics.iter().any(|topic| topic.thread == *id))
            .or_else(|| self.topics.first().map(|topic| topic.thread))
    }

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::ServiceStarted => self.start(),
            Event::ServiceMessage((None, text)) => {
                if let Some(message) = service::parse::<ToWindow>(&text) {
                    self.on_service_message(message);
                }
            }
            Event::ToolWindowShown(window) if window == REMOTE => {
                self.remote_open = true;
                self.conversation_seeded = false;
                self.seeded_thread = None;
                self.render_remote();
                if !self.snapshot_loaded {
                    let _ = service::send_json(&ToService::Hello);
                } else if let Some(thread) = self.effective_thread() {
                    self.mark_topic_read(thread);
                }
            }
            Event::ToolWindowHidden(window) if window == REMOTE => {
                self.remote_open = false;
                self.conversation_seeded = false;
                self.seeded_thread = None;
            }
            Event::ToolWindowShown(window) if window == BLOCK => {
                self.binding_open = true;
                self.render_binding();
                if !self.snapshot_loaded {
                    let _ = service::send_json(&ToService::Hello);
                }
            }
            Event::ToolWindowHidden(window) if window == BLOCK => {
                self.binding_open = false;
            }
            Event::Ui(input) if input.window == BLOCK => {
                if let UiEvent::Clicked = input.event {
                    self.on_binding_click(&input.element);
                }
            }
            Event::Ui(input) if input.window == REMOTE => {
                self.on_remote_ui(&input.element, input.event);
            }
            Event::DialogAnswered((id, answer)) if Some(id) == self.asked_unbind => {
                self.asked_unbind = None;
                if answer == Some(0) {
                    let _ = service::send_json(&ToService::Unbind);
                }
            }
            Event::DialogAnswered((id, answer)) if Some(id) == self.asked_clear_token => {
                self.asked_clear_token = None;
                if answer == Some(0) {
                    self.token_draft.clear();
                    self.token_error = None;
                    self.token_field_gen = self.token_field_gen.wrapping_add(1);
                    let _ = service::send_json(&ToService::ClearToken);
                }
            }
            _ => {}
        }
    }

    fn on_service_message(&mut self, message: ToWindow) {
        match message {
            ToWindow::Snapshot(snap) => {
                self.snapshot_loaded = true;
                self.connection = snap.connection;
                self.bot_title = snap.bot_title;
                self.bot_username = snap.bot_username;
                self.bound_owner = snap.bound_owner;
                self.late_mode = snap.late_mode;
                self.awake_on_power = snap.awake_on_power;
                self.sessions = snap.sessions;
                self.log = snap.log;
                self.topics = snap.topics;
                self.messages = snap.messages;
                self.conversation_seeded = false;
                self.seeded_thread = None;
                if self.remote_open
                    && let Some(thread) = self.effective_thread()
                {
                    self.mark_topic_read(thread);
                }
                self.render_all();
            }
            ToWindow::Connection(connection) => {
                match &connection {
                    Connection::Ready { owner, .. } => {
                        self.bound_owner = Some(owner.clone());
                    }
                    Connection::NoToken
                    | Connection::BadToken
                    | Connection::NoTopics { .. }
                    | Connection::Unbound { .. } => {
                        self.bound_owner = None;
                    }
                    Connection::Checking
                    | Connection::Conflict { .. }
                    | Connection::Offline { .. } => {}
                }
                self.connection = connection;
                if self.connection.has_token() {
                    self.token_error = None;
                }
                self.render_all();
            }
            ToWindow::BotInfo {
                title,
                username,
                owner,
            } => {
                self.bot_title = title;
                self.bot_username = username;
                self.bound_owner = owner;
                self.render_remote();
            }
            ToWindow::Settings {
                late_mode,
                awake_on_power,
            } => {
                self.late_mode = late_mode;
                self.awake_on_power = awake_on_power;
                self.render_remote();
            }
            ToWindow::Sessions(sessions) => {
                self.sessions = sessions;
                self.render_remote();
            }
            ToWindow::Log(log) => {
                self.log = log;
                self.render_remote();
            }
            ToWindow::Topics(topics) => {
                let prev_thread = self.effective_thread();
                self.topics = topics;
                if let Some(active) = self.active_thread
                    && !self.topics.iter().any(|topic| topic.thread == active)
                {
                    self.active_thread = None;
                }
                let next_thread = self.effective_thread();
                if next_thread != prev_thread {
                    self.conversation_seeded = false;
                    self.seeded_thread = None;
                }
                if self.remote_open
                    && let Some(thread) = next_thread
                    && self
                        .topics
                        .iter()
                        .any(|t| t.thread == thread && t.unread > 0)
                {
                    self.mark_topic_read(thread);
                }
                self.render_remote();
            }
            ToWindow::TopicMessages {
                thread,
                upsert,
                remove,
                clear,
            } => {
                let list = self.messages.entry(thread).or_default();
                if clear {
                    list.clear();
                }
                if !remove.is_empty() {
                    list.retain(|msg| !remove.iter().any(|id| id == &msg.id));
                }
                for incoming in &upsert {
                    if let Some(existing) = list.iter_mut().find(|m| m.id == incoming.id) {
                        *existing = incoming.clone();
                    } else {
                        list.push(incoming.clone());
                    }
                }
                list.sort_by_key(|m| m.order);

                if self.remote_open
                    && self.is_bound()
                    && self.conversation_seeded
                    && self.seeded_thread == Some(thread)
                {
                    let mut changes = Vec::new();
                    if clear {
                        changes.push(chat::clear());
                    }
                    if !remove.is_empty() {
                        changes.push(chat::remove(remove.iter().cloned()));
                    }
                    if !upsert.is_empty() {
                        let converted: Vec<_> =
                            upsert.iter().map(to_conversation_message).collect();
                        changes.push(chat::put(converted));
                    }
                    if !changes.is_empty() {
                        chat::update(REMOTE, CHAT_ID, changes);
                    }
                }
            }
            ToWindow::SelectTopic(thread) => {
                self.active_thread = Some(thread);
                self.conversation_seeded = false;
                self.seeded_thread = None;
                self.mark_topic_read(thread);
                self.render_remote();
            }
            ToWindow::Toast(text) => {
                if !text.trim().is_empty() {
                    notify::info(&text);
                }
            }
        }
    }

    fn on_binding_click(&mut self, element: &str) {
        match element {
            "copy" => self.copy_pair_link(),
            "unbind" => self.ask_unbind(),
            "new-link" => {
                let _ = service::send_json(&ToService::NewCode);
            }
            "check-again" => {
                let _ = service::send_json(&ToService::CheckAgain);
            }
            _ => {}
        }
    }

    fn on_remote_ui(&mut self, element: &str, event: UiEvent) {
        if element == CHAT_ID {
            self.on_chat_event(event);
            return;
        }
        if element.starts_with("token-field-") {
            match event {
                UiEvent::Changed(value) => {
                    self.token_draft = value;
                    if self.token_error.take().is_some() {
                        self.render_remote();
                    }
                }
                UiEvent::Submitted(value) => {
                    let candidate = if value.trim().is_empty() {
                        self.token_draft.clone()
                    } else {
                        value
                    };
                    self.submit_token(&candidate);
                }
                _ => {}
            }
            return;
        }
        match event {
            UiEvent::Toggled(on) if element == "awake-switch" => {
                self.awake_on_power = on;
                let _ = service::send_json(&ToService::SetAwake(on));
                self.render_remote();
            }
            UiEvent::Clicked => self.on_remote_click(element),
            _ => {}
        }
    }

    fn on_remote_click(&mut self, element: &str) {
        match element {
            "nav-connection" => self.switch_page(Page::Connection),
            "nav-sessions" => self.switch_page(Page::Sessions),
            "nav-log" => self.switch_page(Page::Log),
            "open-settings" => system::open_settings(),
            "save-token" => {
                let draft = self.token_draft.clone();
                self.submit_token(&draft);
            }
            "clear-token" => self.ask_clear_token(),
            "check-again" => {
                let _ = service::send_json(&ToService::CheckAgain);
            }
            "copy" => self.copy_pair_link(),
            "new-link" => {
                let _ = service::send_json(&ToService::NewCode);
            }
            "unbind" => self.ask_unbind(),
            "late-ask" => self.set_late(late::ASK),
            "late-always" => self.set_late(late::ALWAYS),
            "late-never" => self.set_late(late::NEVER),
            "filter-all" => self.set_log_filter(LogFilter::All),
            "filter-cmd" => self.set_log_filter(LogFilter::Commands),
            "filter-ask" => self.set_log_filter(LogFilter::Decisions),
            "filter-err" => self.set_log_filter(LogFilter::Failures),
            "clear-log" => {
                let _ = service::send_json(&ToService::ClearLog);
            }
            _ => {
                if let Some(rest) = element.strip_prefix("topic:") {
                    if let Ok(thread) = rest.parse::<i64>() {
                        self.select_topic(thread);
                    }
                } else if let Some(rest) = element.strip_prefix("sess-show:") {
                    if let Ok(idx) = rest.parse::<usize>()
                        && let Some(thread) = self
                            .sessions
                            .get(idx)
                            .and_then(|session| session.topic_thread)
                    {
                        self.select_topic(thread);
                    }
                } else if let Some(rest) = element.strip_prefix("sess-go:")
                    && let Ok(idx) = rest.parse::<usize>()
                    && let Some(session) = self.sessions.get(idx)
                {
                    let _ = service::send_json(&ToService::ContinueSession(session.id.clone()));
                }
            }
        }
    }

    fn on_chat_event(&mut self, event: UiEvent) {
        match event {
            UiEvent::Composed(composed) => {
                let text = composed.text.trim().to_string();
                self.chat_draft.clear();
                if !text.is_empty()
                    && let Some(thread) = self.effective_thread()
                {
                    let _ = service::send_json(&ToService::ChatSend { thread, text });
                }
            }
            UiEvent::DraftChanged(text) => {
                self.chat_draft = text;
            }
            UiEvent::ComposerAction((action, _)) if action == "slash" => {
                let next = if self.chat_draft.starts_with('/') {
                    ""
                } else {
                    "/"
                };
                self.chat_draft = next.to_string();
                chat::update(REMOTE, CHAT_ID, vec![chat::draft(next)]);
            }
            UiEvent::Suggest((trigger, query)) if trigger == "/" => {
                let items = command_suggestions(&query);
                chat::update(REMOTE, CHAT_ID, vec![chat::suggestions(&query, items)]);
            }
            UiEvent::KeyboardPressed((msg_id, btn_id)) => {
                let Some((kind, payload)) = decode_button_id(&btn_id) else {
                    return;
                };
                match kind {
                    "url" => {
                        let _ = system::open_url(payload);
                    }
                    "cb" => {
                        let Some(thread) = self.effective_thread() else {
                            return;
                        };
                        let tg_msg_id = self
                            .messages
                            .get(&thread)
                            .and_then(|list| list.iter().find(|m| m.id == msg_id))
                            .and_then(|m| m.tg_message_id)
                            .unwrap_or(0);
                        let _ = service::send_json(&ToService::ChatPress {
                            thread,
                            message_id: tg_msg_id,
                            data: payload.to_string(),
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn switch_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.render_remote();
        }
    }

    fn set_log_filter(&mut self, filter: LogFilter) {
        if self.log_filter != filter {
            self.log_filter = filter;
            self.render_remote();
        }
    }

    fn set_late(&mut self, mode: &str) {
        if self.late_mode != mode {
            self.late_mode = mode.to_string();
            let _ = service::send_json(&ToService::SetLate(self.late_mode.clone()));
            self.render_remote();
        }
    }

    fn select_topic(&mut self, thread: i64) {
        let changed = self.effective_thread() != Some(thread);
        self.active_thread = Some(thread);
        self.mark_topic_read(thread);
        if changed {
            self.conversation_seeded = false;
            self.seeded_thread = None;
        }
        self.render_remote();
    }

    fn mark_topic_read(&mut self, thread: i64) {
        if let Some(topic) = self.topics.iter_mut().find(|t| t.thread == thread) {
            topic.unread = 0;
        }
        let _ = service::send_json(&ToService::MarkTopicRead(thread));
    }

    fn submit_token(&mut self, raw: &str) {
        let token = raw.trim();
        if !looks_like_token(token) {
            self.token_error = Some(tr("The token doesn't fit: it looks like 123456:AA…"));
            self.render_remote();
            return;
        }
        self.token_draft.clear();
        self.token_error = None;
        self.token_field_gen = self.token_field_gen.wrapping_add(1);
        let _ = service::send_json(&ToService::SetToken(token.to_string()));
        self.render_remote();
    }

    fn copy_pair_link(&mut self) {
        if let Connection::Unbound { link, .. } = &self.connection {
            system::copy_text(link);
            self.copied = Some(link.clone());
            self.render_all();
        }
    }

    fn ask_unbind(&mut self) {
        self.asked_unbind = Some(
            Ask::warning(&tr("Unbind the bot?"))
                .message(&tr(
                    "The bot will stop answering in that chat; you can bind it again with a new link.",
                ))
                .danger(&tr("Unbind"))
                .cancel(&tr("Cancel"))
                .send(),
        );
    }

    fn ask_clear_token(&mut self) {
        self.asked_clear_token = Some(
            Ask::warning(&tr("Clear the token?"))
                .message(&tr(
                    "The bot will stop answering until you paste the token again.",
                ))
                .danger(&tr("Clear"))
                .cancel(&tr("Cancel"))
                .send(),
        );
    }

    fn render_all(&mut self) {
        if self.binding_open {
            self.render_binding();
        }
        if self.remote_open {
            self.render_remote();
        }
    }

    fn render_binding(&self) {
        set_view(BLOCK, ui::binding::render(self));
    }

    fn render_remote(&mut self) {
        if !self.remote_open {
            return;
        }
        set_view(REMOTE, ui::remote_view(self));
        if !self.is_bound() {
            self.conversation_seeded = false;
            self.seeded_thread = None;
            return;
        }
        let target = self.effective_thread();
        if !self.conversation_seeded || self.seeded_thread != target {
            self.seed_conversation(target);
        }
    }

    fn seed_conversation(&mut self, thread: Option<i64>) {
        let mut changes = vec![chat::clear(), chat::older(chat::History::Complete)];
        if let Some(thread) = thread
            && let Some(list) = self.messages.get(&thread)
            && !list.is_empty()
        {
            let converted: Vec<_> = list.iter().map(to_conversation_message).collect();
            changes.push(chat::put(converted));
        }
        chat::update(REMOTE, CHAT_ID, changes);
        self.conversation_seeded = true;
        self.seeded_thread = thread;
    }
}

/// Basic client-side sanity check for Telegram BotFather tokens (`<digits>:<secret>`).
pub fn looks_like_token(token: &str) -> bool {
    let trimmed = token.trim();
    let Some((id, secret)) = trimmed.split_once(':') else {
        return false;
    };
    !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
        && secret.len() >= 4
        && !secret.chars().any(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_validation_accepts_botfather_shape_and_rejects_junk() {
        assert!(looks_like_token("7000000001:FAKE-token"));
        assert!(looks_like_token(" 123456:AAH1234_xyz "));
        assert!(!looks_like_token(""));
        assert!(!looks_like_token("not-a-token"));
        assert!(!looks_like_token("abc:123456"));
        assert!(!looks_like_token("123456:ab"));
        assert!(!looks_like_token("123456:with space"));
    }

    #[test]
    fn bound_state_survives_temporary_conflict_and_offline() {
        let mut win = Window {
            bound_owner: Some("Egor".into()),
            connection: Connection::Conflict {
                bot: "@flux_bot".into(),
            },
            ..Default::default()
        };
        assert!(win.is_bound());
        win.connection = Connection::Offline {
            bot: "@flux_bot".into(),
            error: "timeout".into(),
        };
        assert!(win.is_bound());
        win.connection = Connection::Unbound {
            bot: "@flux_bot".into(),
            link: "https://t.me/flux_bot?start=abc".into(),
        };
        assert!(!win.is_bound());
    }
}
