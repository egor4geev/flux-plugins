//! The service's bot: the state for the whole app and the routing — Telegram's updates and
//! answers, Claude's events, the timers and the windows' messages go to the module that owns them.
//! Nothing here calls the SDK: everything goes through [`Host`], so the whole bot runs in native
//! tests ([`crate::testing`]).
//!
//! - [`crate::binding`] — the token, `getMe`, the one-time code, the owner; the connection's
//!   state in the settings;
//! - [`crate::general`] — «Общее»: the topic, the status message of every session;
//! - [`crate::handoff`] — «Продолжить в Telegram» (the Claude console's action) and «Продолжить
//!   здесь»: a topic for a session that has none;
//! - [`crate::awake`] — keeping the computer awake;
//! - [`crate::newchat`] — the user's message outside topics → the project → a new session in its
//!   topic;
//! - [`crate::conversation`] — a session's topic both ways: the user's messages, Claude's answer as
//!   a draft, the steps, the turn's end, «Stop»;
//! - [`crate::requests`] — permissions, Claude's questions and the plan as buttons; while the Mac
//!   is locked, every session's in «Общее»;
//! - [`crate::commands`] — the «/» menu: `/sessions`, `/stop`, `/mode`, `/usage`, and `/settings`
//!   ([`crate::menu`]: the plugin's settings as screens of one message);
//! - [`crate::late`] — the user's words that waited more than a minute (Flux was closed, the
//!   computer slept): asked about, run or noted, as the setting says;
//! - [`crate::turn`] — «Diff» and «Roll back» under a turn's «Done»;
//! - [`crate::inbox`] — photos and files from the phone, downloaded, then into the session;
//! - [`crate::task`] — «From a task» in a new chat: the tracker's tasks and its Claude actions.
//!
//! A message of the owner goes: the binding's `/start` → a command → a late one waits
//! ([`crate::late::hold`]) → [`Bot::route`]: «Общее», the words a card waits for, a session's
//! topic, a new chat.
//!
//! The bot answers its owner only: anything from anyone else is dropped unread.

use std::collections::BTreeMap;

use flux_plugin_api::agents::AgentInfo;
use flux_plugin_api::automation::{ApprovalItem, FlowNotice};
use flux_plugin_api::remote::{
    AgentImage, AgentRegion, Request, Session, Steps, SystemEvent, SystemState, TextUpdate,
    TurnSummary, UsageLimits,
};
use flux_plugin_api::settings::Tone;
use serde_json::Value;

use crate::host::Host;
use crate::keys::{self, Kind};
use crate::model::{Connection, SessionEntry, SessionStatus, ToService, ToWindow, WindowSnapshot};
use crate::store::Store;
use crate::telegram::{self, Call, CallbackQuery, Me, Message, TgError, Update};
use crate::transport::{Incoming, Lane, Module, Purpose, Transport};
use crate::{
    activity, awake, binding, commands, conversation, flows, general, handoff, inbox, late, menu,
    mirror, newchat, requests, task, turn,
};

/// Agent and system events, as the SDK brings them (`lib.rs` turns `Event`s into these).
#[derive(Clone, Debug)]
pub enum ClaudeEvent {
    Session(Session),
    Gone(String),
    Text(TextUpdate),
    /// Generated images from a completed step (API 0.11).
    Images(String, Vec<AgentImage>),
    Steps(String, Steps),
    Request(String, Request),
    Resolved(String, String),
    TurnEnded(String, TurnSummary),
    Failed(String, String),
    Limits(UsageLimits),
    Region(AgentRegion),
    System(SystemEvent),
    /// The plugin's action in the Agents console: (the action's id, the session).
    Action(String, String),
    /// Available agents or the default agent changed in Flux.
    AgentsChanged,
    /// Automations (API 0.8): approval card waiting in Flux Pulse.
    FlowApproval(ApprovalItem),
    /// Automations (API 0.8): approval resolved or expired elsewhere.
    FlowApprovalResolved(String),
    /// Automations (API 0.8): engine notification / digest ready.
    FlowNotice(FlowNotice),
    /// Automations (API 0.8): flow list, kill switch, or digest changed.
    FlowsChanged,
}

/// An agent's name from its id when Flux doesn't name it: «claude» → «Claude»; no id — Claude,
/// the agent of everything before 0.7.
pub fn display_name(id: &str) -> String {
    let id = id.trim();
    let id = if id.is_empty() {
        crate::store::LEGACY_AGENT
    } else {
        id
    };
    if id.eq_ignore_ascii_case("chatgpt") {
        return "ChatGPT".into();
    }
    let mut chars = id.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub struct Bot {
    pub tg: Transport,
    pub store: Store,
    /// The bot itself, once `getMe` answered.
    pub me: Option<Me>,
    pub connection: Connection,
    /// Registered coding agents in Flux.
    pub agents: Vec<AgentInfo>,
    /// Every session of Flux by id, the latest of each.
    pub sessions: BTreeMap<String, Session>,
    pub system: SystemState,
    /// Per-agent subscription usage as Flux told it last: agent id → (limits, unix seconds).
    pub limits: BTreeMap<String, (UsageLimits, i64)>,
    pub binding: binding::State,
    pub general: general::State,
    pub handoff: handoff::State,
    pub awake: awake::State,
    pub newchat: newchat::State,
    pub conversation: conversation::State,
    pub requests: requests::State,
    pub commands: commands::State,
    pub late: late::State,
    pub inbox: inbox::State,
    pub task: task::State,
    pub flows: flows::State,
    pub activity: activity::State,
    pub mirror: mirror::State,
}

impl Bot {
    pub fn new(host: &dyn Host) -> Self {
        Bot {
            tg: Transport::new(),
            store: Store::load(host),
            me: None,
            connection: Connection::NoToken,
            agents: Vec::new(),
            sessions: BTreeMap::new(),
            system: SystemState {
                screen_locked: false,
                on_power: true,
            },
            limits: BTreeMap::new(),
            binding: Default::default(),
            general: Default::default(),
            handoff: Default::default(),
            awake: Default::default(),
            newchat: Default::default(),
            conversation: Default::default(),
            requests: Default::default(),
            commands: Default::default(),
            late: Default::default(),
            inbox: Default::default(),
            task: Default::default(),
            flows: Default::default(),
            activity: Default::default(),
            mirror: Default::default(),
        }
    }

    /// The service started: watch agents, read sessions, agents and system state, connect the bot.
    pub fn start(&mut self, host: &mut dyn Host) {
        self.agents = host.agents();
        if let Err(err) = host.watch(true) {
            host.log(&format!("Can't watch agent sessions: {err}"));
        }
        if let Err(err) = host.watch_flows(true) {
            host.log(&format!("Can't watch automations: {err}"));
        }
        if let Ok(sessions) = host.sessions() {
            self.sessions = sessions
                .into_iter()
                .map(|session| (session.id.clone(), session))
                .collect();
        }
        if let Ok(system) = host.system_status() {
            self.system = system;
        }
        // What was sent while Flux was closed is late.
        late::awake(self, host);
        binding::start(self, host);
        awake::update(self, host);
        inbox::clean(host);
    }

    /// Display name of the agent owning `session`, if known (empty when unknown).
    pub fn session_agent(&self, session: &str) -> String {
        if let Some(found) = self.sessions.get(session)
            && !found.agent_name.trim().is_empty()
        {
            return found.agent_name.trim().to_string();
        }
        if let Some(topic) = self.store.topic_by_session(session) {
            if !topic.agent_name.trim().is_empty() {
                return topic.agent_name.trim().to_string();
            }
            if !topic.agent.trim().is_empty() {
                return self.known_name(&topic.agent);
            }
        }
        String::new()
    }

    /// Display name of the agent owning `session`, falling back to translated `"Agent"`.
    pub fn session_agent_or(&self, host: &dyn Host, session: &str) -> String {
        let name = self.session_agent(session);
        if name.is_empty() {
            host.tr("Agent")
        } else {
            name
        }
    }

    /// Display name of an agent id from the cached list, or made of the id ([`display_name`]):
    /// never the generic word, the templates it goes in decline their noun.
    pub fn agent_name(&self, id: &str) -> String {
        self.known_name(id)
    }

    fn known_name(&self, id: &str) -> String {
        self.agents
            .iter()
            .find(|agent| agent.id == id && !agent.name.trim().is_empty())
            .map_or_else(|| display_name(id), |agent| agent.name.trim().to_string())
    }

    /// The owner's private chat; none — not bound yet.
    pub fn chat(&self) -> Option<i64> {
        self.store.chat()
    }

    /// The bot's name for the settings: "@flux_bot".
    pub fn bot_name(&self) -> String {
        self.me
            .as_ref()
            .map(|me| format!("@{}", me.username))
            .unwrap_or_default()
    }

    /// Human-readable display title of the bot for the chat pane header.
    pub fn bot_title(&self) -> String {
        self.me
            .as_ref()
            .map(|me| {
                if !me.first_name.trim().is_empty() {
                    me.first_name.trim().to_string()
                } else if !me.username.trim().is_empty() {
                    format!("@{}", me.username.trim())
                } else {
                    "Flux Remote".into()
                }
            })
            .unwrap_or_else(|| "Flux Remote".into())
    }

    /// Open sessions snapshot for the Sessions page (newest first, never private/empty).
    pub fn sessions_snapshot(&self) -> Vec<SessionEntry> {
        let mut sessions: Vec<&Session> = self
            .sessions
            .values()
            .filter(|session| !session.id.trim().is_empty())
            .collect();
        sessions.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        sessions
            .into_iter()
            .map(|session| {
                let topic = self.store.topic_by_session(&session.id);
                let title = topic
                    .map(|t| t.title.clone())
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| general::title_of(session));
                let state = if session.state == flux_plugin_api::remote::SessionState::Waiting
                    || session.request.is_some()
                {
                    SessionStatus::Waiting
                } else {
                    match session.state {
                        flux_plugin_api::remote::SessionState::Starting
                        | flux_plugin_api::remote::SessionState::Working
                            if session.mode == flux_plugin_api::remote::Mode::Plan =>
                        {
                            SessionStatus::Planning
                        }
                        flux_plugin_api::remote::SessionState::Starting
                        | flux_plugin_api::remote::SessionState::Working
                        | flux_plugin_api::remote::SessionState::Waiting => SessionStatus::Working,
                        flux_plugin_api::remote::SessionState::Idle
                        | flux_plugin_api::remote::SessionState::Unloaded
                            if session.unseen =>
                        {
                            SessionStatus::Done
                        }
                        flux_plugin_api::remote::SessionState::Idle
                        | flux_plugin_api::remote::SessionState::Unloaded => SessionStatus::Done,
                    }
                };
                SessionEntry {
                    id: session.id.clone(),
                    title,
                    agent: session.agent.clone(),
                    agent_name: session.agent_name.clone(),
                    state,
                    topic_thread: topic.map(|t| t.thread),
                    updated: session.updated,
                }
            })
            .collect()
    }

    pub fn broadcast_sessions(&self, host: &mut dyn Host) {
        host.broadcast(&ToWindow::Sessions(self.sessions_snapshot()));
    }

    pub fn broadcast_settings(&self, host: &mut dyn Host) {
        host.broadcast(&ToWindow::Settings {
            late_mode: late::setting(host).to_string(),
            awake_on_power: host.setting(awake::ON_POWER) == Some(Value::Bool(true)),
        });
    }

    pub fn snapshot(&self, host: &dyn Host) -> WindowSnapshot {
        WindowSnapshot {
            connection: self.connection.clone(),
            bot_title: self.bot_title(),
            bot_username: self.bot_name(),
            bound_owner: self.store.owner.as_ref().map(|o| o.name.clone()),
            late_mode: late::setting(host).to_string(),
            awake_on_power: host.setting(awake::ON_POWER) == Some(Value::Bool(true)),
            sessions: self.sessions_snapshot(),
            log: self.activity.entries(),
            topics: mirror::topic_list(self, host),
            messages: self.mirror.messages_snapshot(),
        }
    }

    pub fn call(&mut self, host: &mut dyn Host, call: Call, lane: Lane, purpose: Purpose) {
        self.tg.send(host, call, lane, purpose);
    }

    /// Answers a button's press at once (a short note over the chat, or nothing): the module that
    /// handles the press calls it first. Local presses from Flux have an empty query id and show
    /// feedback directly in Flux without calling Telegram's `answerCallbackQuery`.
    pub fn answer_press(&mut self, host: &mut dyn Host, query: &CallbackQuery, text: Option<&str>) {
        if query.id.is_empty() {
            if let Some(toast) = text {
                host.broadcast(&ToWindow::Toast(toast.to_string()));
            }
            return;
        }
        self.call(
            host,
            telegram::answer_press(&query.id, text),
            Lane::Urgent,
            Purpose::none(),
        );
    }

    pub fn save(&mut self, host: &mut dyn Host) {
        self.store.offset = self.tg.offset().or(self.store.offset);
        self.store.save(host);
    }

    /// The connection changed: the windows and the settings' status line hear of it.
    pub fn set_connection(&mut self, host: &mut dyn Host, connection: Connection) {
        if self.connection == connection {
            return;
        }
        let prev = std::mem::replace(&mut self.connection, connection.clone());
        activity::on_connection_change(self, host, &prev, &connection);
        host.broadcast(&ToWindow::Connection(connection.clone()));
        let line = binding::status_line(host, &connection);
        match &line {
            Some((text, tone, busy)) => host.status(binding::STATUS, Some((text, *tone, *busy))),
            None => host.status(binding::STATUS, None),
        }
    }

    pub fn settings_changed(&mut self, host: &mut dyn Host) {
        binding::settings_changed(self, host);
        awake::update(self, host);
        self.broadcast_settings(host);
    }

    pub fn on_window(&mut self, host: &mut dyn Host, window: Option<u64>, message: ToService) {
        match message {
            ToService::Hello => {
                let snap = ToWindow::Snapshot(Box::new(self.snapshot(host)));
                match window {
                    Some(id) => host.send_to(id, &snap),
                    None => host.broadcast(&snap),
                }
            }
            ToService::SetToken(token) => {
                let trimmed = token.trim();
                if !trimmed.is_empty() && host.set_secret(binding::TOKEN, Some(trimmed)).is_ok() {
                    binding::start(self, host);
                }
            }
            ToService::ClearToken => {
                let _ = host.set_secret(binding::TOKEN, None);
                mirror::forget(self, host);
                binding::start(self, host);
            }
            ToService::NewCode | ToService::Unbind | ToService::CheckAgain => {
                binding::on_window(self, host, window, &message);
            }
            ToService::SetLate(mode) => {
                if matches!(mode.as_str(), late::ASK | late::ALWAYS | late::NEVER)
                    && host
                        .set_setting(late::SETTING, &serde_json::json!(mode))
                        .is_ok()
                {
                    self.broadcast_settings(host);
                }
            }
            ToService::SetAwake(on) => {
                if host
                    .set_setting(awake::ON_POWER, &serde_json::json!(on))
                    .is_ok()
                {
                    awake::update(self, host);
                    self.broadcast_settings(host);
                }
            }
            ToService::ContinueSession(session_id) => {
                if let Some(topic) = self.store.topic_by_session(&session_id) {
                    let select = ToWindow::SelectTopic(topic.thread);
                    match window {
                        Some(id) => host.send_to(id, &select),
                        None => host.broadcast(&select),
                    }
                } else {
                    handoff::continue_from_window(self, host, &session_id);
                }
            }
            ToService::ClearLog => activity::clear(self, host),
            ToService::MarkTopicRead(thread) => mirror::mark_read(self, host, thread),
            ToService::ChatSend { thread, text } => mirror::on_flux_send(self, host, thread, &text),
            ToService::ChatPress {
                thread,
                message_id,
                data,
            } => mirror::on_flux_press(self, host, thread, message_id, &data),
        }
    }

    // --- Telegram ---

    pub fn on_http_head(&mut self, request: u64, status: u16) {
        self.tg.on_head(request, status);
    }

    pub fn on_http_body(&mut self, request: u64, chunk: &[u8]) {
        self.tg.on_body(request, chunk);
    }

    pub fn on_http_done(&mut self, host: &mut dyn Host, request: u64, error: Option<String>) {
        let incoming = self.tg.on_done(host, request, error);
        self.incoming(host, incoming);
        for (call, result) in self.tg.take_mirror_events() {
            mirror::on_tg_call(self, host, call, result);
        }
    }

    /// Routes a synthetic user message sent from the Flux Remote window through the real pipeline.
    pub fn on_local_message(&mut self, host: &mut dyn Host, message: Message) {
        if commands::on_message(self, host, &message) || commands::take_title(self, host, &message)
        {
            return;
        }
        self.route(host, &message);
    }

    /// Routes a synthetic button press from the Flux Remote window through the real pipeline.
    pub fn on_local_press(&mut self, host: &mut dyn Host, query: CallbackQuery) {
        self.on_press(host, query);
    }

    fn incoming(&mut self, host: &mut dyn Host, incoming: Vec<Incoming>) {
        for item in incoming {
            match item {
                Incoming::Updates(updates) => {
                    binding::on_polled(self, host, None);
                    let had = !updates.is_empty();
                    for update in updates {
                        self.on_update(host, update);
                    }
                    if had {
                        // The late messages of the batch: a question per topic.
                        late::flush(self, host);
                        self.save(host);
                    }
                }
                Incoming::PollFailed(error) => binding::on_polled(self, host, Some(error)),
                Incoming::Answer(purpose, result) => self.on_answer(host, purpose, result),
                Incoming::File(purpose, result) => {
                    if purpose.module == Module::Inbox {
                        inbox::on_file(self, host, &purpose.tag, result);
                    }
                }
            }
        }
    }

    pub fn on_update(&mut self, host: &mut dyn Host, update: Update) {
        if let Some(stopped) = update.stopped_message_generation {
            if self.chat() == Some(stopped.chat.id) {
                conversation::on_stop(self, host, &stopped);
            }
        } else if let Some(query) = update.callback_query {
            self.on_press(host, query);
        } else if let Some(message) = update.message {
            self.on_message(host, message);
        }
    }

    fn on_press(&mut self, host: &mut dyn Host, query: CallbackQuery) {
        if self.chat().is_none() || self.chat() != Some(query.from.id) {
            self.answer_press(host, &query, None);
            return;
        }
        let Some((kind, key, choice)) = query.data.as_deref().and_then(keys::decode) else {
            self.answer_press(host, &query, None);
            return;
        };
        match kind {
            Kind::Request => requests::on_press(self, host, &query, key, &choice),
            Kind::NewChat => newchat::on_press(self, host, &query, key, &choice),
            Kind::General => general::on_press(self, host, &query, key, &choice),
            Kind::Handoff => handoff::on_press(self, host, &query, key, &choice),
            Kind::Command => commands::on_press(self, host, &query, key, &choice),
            Kind::Menu => menu::on_press(self, host, &query, key, &choice),
            Kind::Late => late::on_press(self, host, &query, key, &choice),
            Kind::Turn => turn::on_press(self, host, &query, key, &choice),
            Kind::Task => task::on_press(self, host, &query, key, &choice),
            Kind::Flow => flows::on_press(self, host, &query, key, &choice),
            Kind::Noop => self.answer_press(host, &query, None),
        }
    }

    fn on_message(&mut self, host: &mut dyn Host, message: Message) {
        // The bot's own service messages (its topics, its pins) come back too.
        if message.is_from_bot() {
            return;
        }
        if binding::on_message(self, host, &message) {
            return;
        }
        let Some(chat) = self.chat() else {
            return;
        };
        if message.chat.id != chat || message.sender() != Some(chat) {
            return;
        }
        if message.forum_topic_created.is_some() {
            if !commands::on_topic_created(self, host, &message) {
                newchat::on_topic_created(self, host, &message);
            }
            return;
        }
        if message.is_service() {
            return;
        }
        let effective_thread = if message.text.as_deref().and_then(commands::parse).is_some()
            && message
                .thread()
                .is_some_and(|t| self.commands.is_opened_topic(t))
        {
            self.store.general
        } else {
            message.thread().or(self.store.general)
        };
        if let Some(thread) = effective_thread {
            mirror::on_incoming_user_message(self, host, &message, thread);
        }
        if commands::on_message(self, host, &message)
            || commands::take_title(self, host, &message)
            || late::hold(self, host, &message)
        {
            return;
        }
        self.route(host, &message);
    }

    /// The owner's words, as they come now (or as «Выполнить» brings the late ones): «Общее»'s
    /// hint, the words a card waits for, the session of the topic, or a new chat.
    pub fn route(&mut self, host: &mut dyn Host, message: &Message) {
        let thread = message.thread();
        if thread.is_some() && thread == self.store.general {
            if !flows::on_general_message(self, host, message) {
                general::on_message(self, host, message);
            }
        } else if requests::on_user_message(self, host, message) {
            // The words of «Other…» or of the plan's «Keep planning».
        } else if let Some(topic) = thread.and_then(|thread| self.store.topic_by_thread(thread)) {
            let session = topic.session.clone();
            conversation::on_user_message(self, host, message, &session);
        } else {
            newchat::on_message(self, host, message);
        }
    }

    fn on_answer(&mut self, host: &mut dyn Host, purpose: Purpose, result: Result<Value, TgError>) {
        match purpose.module {
            Module::None => {
                if let Err(err) = &result
                    && !err.not_modified()
                    && !err.query_too_old()
                {
                    host.log(&format!("Telegram refused a call: {err:?}"));
                }
            }
            Module::Binding => binding::on_answer(self, host, &purpose.tag, result),
            Module::General => general::on_answer(self, host, &purpose.tag, result),
            Module::Handoff => handoff::on_answer(self, host, &purpose.tag, result),
            Module::NewChat => newchat::on_answer(self, host, &purpose.tag, result),
            Module::Conversation => conversation::on_answer(self, host, &purpose.tag, result),
            Module::Requests => requests::on_answer(self, host, &purpose.tag, result),
            Module::Commands => commands::on_answer(self, host, &purpose.tag, result),
            Module::Menu => menu::on_answer(self, host, &purpose.tag, result),
            Module::Late => late::on_answer(self, host, &purpose.tag, result),
            Module::Turn => turn::on_answer(self, host, &purpose.tag, result),
            Module::Inbox => inbox::on_answer(self, host, &purpose.tag, result),
            Module::Task => task::on_answer(self, host, &purpose.tag, result),
            Module::Flows => flows::on_answer(self, host, &purpose.tag, result),
            Module::Mirror => {
                if let Err(err) = result {
                    host.log(&format!("Mirror echo failed: {err:?}"));
                }
            }
        }
    }

    // --- Claude ---

    pub fn on_claude(&mut self, host: &mut dyn Host, event: ClaudeEvent) {
        match event {
            ClaudeEvent::Session(session) => {
                self.sessions.insert(session.id.clone(), session.clone());
                newchat::on_session(self, host, &session);
                conversation::on_session(self, host, &session);
                general::sessions_changed(self, host);
                awake::update(self, host);
                self.broadcast_sessions(host);
            }
            ClaudeEvent::Gone(session) => {
                self.sessions.remove(&session);
                conversation::on_gone(self, host, &session);
                general::sessions_changed(self, host);
                awake::update(self, host);
                self.broadcast_sessions(host);
            }
            ClaudeEvent::Text(update) => conversation::on_text(self, host, &update),
            ClaudeEvent::Images(session, images) => {
                conversation::on_images(self, host, &session, &images)
            }
            ClaudeEvent::Steps(session, steps) => {
                conversation::on_steps(self, host, &session, &steps)
            }
            ClaudeEvent::Request(session, request) => {
                requests::on_request(self, host, &session, &request)
            }
            ClaudeEvent::Resolved(session, request) => {
                requests::on_resolved(self, host, &session, &request)
            }
            ClaudeEvent::TurnEnded(session, summary) => {
                conversation::on_turn_end(self, host, &session, &summary);
                general::sessions_changed(self, host);
                self.broadcast_sessions(host);
            }
            ClaudeEvent::Failed(session, error) => {
                conversation::on_failed(self, host, &session, &error);
                let title = self
                    .store
                    .topic_by_session(&session)
                    .map(|t| t.title.clone())
                    .filter(|t| !t.is_empty())
                    .or_else(|| self.sessions.get(&session).map(general::title_of))
                    .unwrap_or_else(|| host.tr("Untitled session"));
                activity::record(
                    self,
                    host,
                    crate::model::LogKind::Failure,
                    "warning",
                    true,
                    title,
                    crate::render::cut(error.trim(), 80),
                );
            }
            ClaudeEvent::Limits(limits) => general::on_limits(self, host, limits),
            ClaudeEvent::Region(region) => general::on_region(self, host, &region),
            ClaudeEvent::AgentsChanged => {
                self.agents = host.agents();
            }
            ClaudeEvent::System(event) => {
                let locked = self.system.screen_locked;
                match event {
                    SystemEvent::ScreenLocked => self.system.screen_locked = true,
                    SystemEvent::ScreenUnlocked => self.system.screen_locked = false,
                    SystemEvent::OnPower => self.system.on_power = true,
                    SystemEvent::OnBattery => self.system.on_power = false,
                    SystemEvent::WillSleep => general::on_sleep(self, host, true),
                    SystemEvent::DidWake => {
                        // What was sent while it slept is late; the poll that slept is likely
                        // dead: the news (and those messages) come at once, not after its timeout.
                        late::awake(self, host);
                        self.tg.poll_again(host);
                        general::on_sleep(self, host, false);
                    }
                }
                if locked != self.system.screen_locked {
                    requests::on_lock_changed(self, host);
                    general::sessions_changed(self, host);
                }
                awake::update(self, host);
            }
            ClaudeEvent::Action(action, session) => {
                if action == handoff::ACTION {
                    handoff::continue_in_telegram(self, host, &session);
                }
            }
            ClaudeEvent::FlowApproval(item) => flows::on_approval(self, host, item),
            ClaudeEvent::FlowApprovalResolved(id) => flows::on_approval_resolved(self, host, &id),
            ClaudeEvent::FlowNotice(notice) => flows::on_notice(self, host, notice),
            ClaudeEvent::FlowsChanged => flows::on_flows_changed(self, host),
        }
    }

    pub fn on_timer(&mut self, host: &mut dyn Host, timer: u64) {
        if self.tg.on_timer(host, timer) {
            return;
        }
        let _ = binding::on_timer(self, host, timer)
            || general::on_timer(self, host, timer)
            || conversation::on_timer(self, host, timer)
            || inbox::on_timer(self, host, timer)
            || task::on_timer(self, host, timer);
    }
}

/// A status line of the settings page: (text, tone, busy).
pub type StatusLine = (String, Tone, bool);
