//! Flux Remote: Flux's Claude sessions from the phone, through the user's own Telegram bot.
//!
//! The service (`service = true`, one instance for the whole app) is the bot ([`bot::Bot`]): it
//! polls Telegram (`getUpdates` — outgoing HTTPS only, no server, no ports), watches every Claude
//! session of Flux (`claude-remote`) and keeps a topic of the bot's private chat per session — the
//! user's messages go to the session, Claude's answer comes as it is written, the permissions,
//! questions and the plan come as buttons; «Общее» is the console. A window's instance draws the
//! «Binding» block of the settings page ([`window`]).
//!
//! - [`telegram`] — the Bot API's values and calls (no host: tested natively);
//! - [`transport`] — the calls' order and pace, the polling;
//! - [`host`] — what the bot needs from Flux, as a trait (the SDK's, or [`testing`]'s fake);
//! - [`store`] — what is kept between runs: the owner, «Общее», the sessions' topics;
//! - [`keys`] — the buttons' data;
//! - [`bot`] — the state and the routing; the modules: [`binding`], [`general`], [`handoff`],
//!   [`awake`], [`newchat`], [`conversation`], [`requests`], [`render`], and part 3's
//!   [`commands`] (the «/» menu), [`menu`] (`/settings`), [`late`] (messages that came while
//!   Flux was closed), [`turn`] (a turn's diff and its rollback), [`inbox`] (photos and files from
//!   the phone), [`task`] («From a task» in a new chat);
//! - [`model`] — the messages between the service and the windows.

mod activity;
mod awake;
mod binding;
mod bot;
mod commands;
mod conversation;
mod flows;
mod general;
mod handoff;
mod host;
mod inbox;
mod keys;
mod late;
mod menu;
mod mirror;
mod model;
mod newchat;
mod render;
mod requests;
mod store;
mod task;
mod telegram;
#[cfg(test)]
mod testing;
mod transport;
mod turn;
mod ui;
mod window;

use flux_plugin_api::{CommandContext, Event, Plugin, register_plugin, service};

use crate::bot::{Bot, ClaudeEvent};
use crate::host::SdkHost;
use crate::window::Window;

enum Instance {
    Service(Box<Bot>),
    Window(Box<Window>),
}

struct FluxRemote {
    instance: Instance,
}

impl Plugin for FluxRemote {
    fn new() -> Self {
        let instance = if service::is_service() {
            Instance::Service(Box::new(Bot::new(&SdkHost)))
        } else {
            Instance::Window(Box::default())
        };
        FluxRemote { instance }
    }

    fn activate(&mut self) {
        match &mut self.instance {
            Instance::Service(bot) => bot.start(&mut SdkHost),
            Instance::Window(window) => window.start(),
        }
    }

    fn run_command(&mut self, _command: &str, _context: &CommandContext) {}

    fn on_event(&mut self, event: Event) {
        match &mut self.instance {
            Instance::Service(bot) => service_event(bot, &mut SdkHost, event),
            Instance::Window(window) => window.on_event(event),
        }
    }
}

fn service_event(bot: &mut Bot, host: &mut SdkHost, event: Event) {
    let claude = match event {
        Event::HttpResponse(head) => return bot.on_http_head(head.request, head.status),
        Event::HttpBody((request, chunk)) => return bot.on_http_body(request, &chunk),
        Event::HttpDone((request, result)) => {
            return bot.on_http_done(host, request, result.err().map(|err| err.message()));
        }
        Event::Timer(timer) => return bot.on_timer(host, timer),
        Event::SettingsChanged => return bot.settings_changed(host),
        Event::ServiceMessage((window, text)) => {
            if let Some(message) = service::parse(&text) {
                bot.on_window(host, window, message);
            }
            return;
        }
        Event::AgentSession(session) => ClaudeEvent::Session(session),
        Event::AgentSessionGone(session) => ClaudeEvent::Gone(session),
        Event::AgentText(update) => ClaudeEvent::Text(update),
        Event::AgentImages((session, images)) => ClaudeEvent::Images(session, images),
        Event::AgentSteps((session, steps)) => ClaudeEvent::Steps(session, steps),
        Event::AgentRequest((session, request)) => ClaudeEvent::Request(session, request),
        Event::AgentResolved((session, request)) => ClaudeEvent::Resolved(session, request),
        Event::AgentTurnEnded((session, summary)) => ClaudeEvent::TurnEnded(session, summary),
        Event::AgentFailed((session, error)) => ClaudeEvent::Failed(session, error),
        Event::AgentLimits(limits) => ClaudeEvent::Limits(limits),
        Event::AgentRegion(region) => ClaudeEvent::Region(region),
        Event::SystemChanged(change) => ClaudeEvent::System(change),
        // (the session, the action's id), as the WIT has it.
        Event::AgentAction((session, action)) => ClaudeEvent::Action(action, session),
        Event::AgentsChanged => ClaudeEvent::AgentsChanged,
        Event::FlowApproval(item) => ClaudeEvent::FlowApproval(item),
        Event::FlowApprovalResolved(id) => ClaudeEvent::FlowApprovalResolved(id),
        Event::FlowNotice(notice) => ClaudeEvent::FlowNotice(notice),
        Event::FlowsChanged => ClaudeEvent::FlowsChanged,
        _ => return,
    };
    bot.on_claude(host, claude);
}

register_plugin!(FluxRemote);
