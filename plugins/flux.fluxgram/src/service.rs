//! The service: one instance for the whole app (`service = true`). It runs the helper (TDLib behind
//! JSON lines, `helpers/fluxgram-helper/README.md`), keeps a TDLib client per account and the
//! sign-in in progress, and tells the windows' instances what changed ([`Note`]s: the accounts'
//! [`Snapshot`] only when it differs). It has no window: the windows draw, ask the user and pass
//! on what the user does ([`Request`]).
//!
//! Accounts: the list in the plugin's storage (`accounts`), each database's encryption key in
//! Flux's secrets (`database/<key>`), the files in `<data>/accounts/<key>/{db,files}`.
//!
//! The chats (part 3): every line of an account's client goes to its [`Store`] first, then to the
//! list ([`chats`]: the chats the user added, the Add Chat popup, the notifications) and to the
//! feed ([`feed`]: the open chats' messages, sending); answers go to whoever asked. At the end of
//! a batch both send what changed, and the helper's filter (`fluxgram.chats`) follows the chats in
//! a list or open, so the rest of Telegram never wakes the plugin.
//!
//! Automations (0.4.0, Flux API 0.9, [`crate::automations`]): a new message's events go with the
//! scope its chat allows — open, bound, private for a hidden chat kept since the phrase's entry;
//! the helper's filter follows the chats flows bind too; the pickers get the chats
//! (`automation::set_targets`) when they change; a private run's approvals come here and show as
//! cards in their hidden chat's feed while a window shows it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use base64::Engine;
use flux_plugin_api::automation::{self, ApprovalAction, AutomationTarget};
use flux_plugin_api::process::{self, OutputChannel, ProcessOutput};
use flux_plugin_api::tools::ConfirmChoice;
use flux_plugin_api::{Event, host, log, notify, secrets, service, storage, timers, tr, trf};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::asr::{
    self, AsrAsk, AsrHelper, AsrNote, MediaKind, PreparedVisual, TranscribeResult,
    TranscriptOverlay, TranscriptScope,
};
use crate::automations::{Approvals, Bindings, Reach};
use crate::convert::MediaOptions;
use crate::model::ChatKey;
use crate::model::{
    AccountView, Auth, Connection, KEPT, Lines, Me, Next, Note, Parameters, Problem, Request,
    Screen, SignIn, Snapshot, Words, code_log, full_name, looks_like_phone, mask_phone, next_step,
    parse_auth, parse_user, problem, restart_delay, russian_form, screen, unix_now,
};
use crate::store::Store;
use crate::{chats, config, feed, panel, profile};

/// The helper's name in the manifest's `[[helpers]]`.
const HELPER: &str = "fluxgram-helper";
/// The storage's key of the accounts' list.
const ACCOUNTS: &str = "accounts";
/// The helper ran this long: its next exit isn't one of a series.
const HEALTHY: Duration = Duration::from_secs(60);
/// After this many exits in a row the user is told (once).
const WARN_AFTER: u32 = 3;
/// The cache's size is looked at when a download ends, at most this often.
const CACHE_CHECK_EVERY: Duration = Duration::from_secs(600);
/// A pending async media job: downloading a file (if needed), extracting visual frames in RAM,
/// and/or running local speech recognition in `fluxgram-asr`.
struct MediaJob {
    chat: ChatKey,
    message_id: i64,
    waiting_file: Option<(String, i64)>,
    timer: u64,
    kind: MediaJobKind,
}

enum MediaJobKind {
    UiTranscribe {
        waiting_message: bool,
        waiting_asr: bool,
        should_open: bool,
    },
    Trigger {
        media_kind: MediaKind,
        duration: u32,
        events: Vec<(
            flux_plugin_api::automation::TriggerEvent,
            flux_plugin_api::automation::EventScope,
        )>,
        want_asr: bool,
        want_vision: bool,
        attachment: Option<flux_plugin_api::automation::MediaAttachment>,
        transcript: Option<String>,
        waiting_asr: bool,
    },
    ToolTranscribe {
        call: u64,
        window: Option<u64>,
        target: crate::claude::Target,
        duration: u32,
        waiting_message: bool,
        waiting_asr: bool,
    },
    ToolViewMedia {
        call: u64,
        window: Option<u64>,
        target: crate::claude::Target,
        media_kind: Option<MediaKind>,
        duration: u32,
        caption: String,
        waiting_message: bool,
    },
}

const MEDIA_JOB_TIMEOUT_SECS: u64 = 45;
const UI_ASR_TIMEOUT_SECS: u64 = 90;
const UI_ASR_DOWNLOAD_TIMEOUT_SECS: u64 = 360;

/// The cache's limit when the setting has none, in GB.
const CACHE_LIMIT_GB: u64 = 2;

/// An account signed in, as kept in the plugin's storage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Account {
    key: String,
    user_id: i64,
    first_name: String,
    last_name: String,
    phone: String,
    #[serde(default)]
    username: Option<String>,
    color: u8,
    /// The small profile photo, absolute.
    #[serde(default)]
    photo: Option<String>,
}

impl Account {
    fn name(&self) -> String {
        full_name(&self.first_name, &self.last_name, &self.phone)
    }
}

/// What the service knows of an account's client while the helper runs.
#[derive(Default)]
struct Live {
    /// The profile photo being downloaded: TDLib's file id.
    photo_file: Option<i64>,
    /// Sign Out was confirmed: `logOut` is on its way.
    signing_out: bool,
    /// TDLib waits for the network.
    offline: bool,
}

/// The sign-in in progress: a client of its own until it is an account.
struct Pending {
    key: String,
    /// The database's encryption key, base64: into the secrets once signed in.
    database_key: String,
    auth: Auth,
    /// The user chose the number over the QR code.
    phone_mode: bool,
    /// The phone screen is shown (chosen, gone back to, or its number on its way to TDLib).
    phone_screen: bool,
    /// A number typed while the client was starting: sent once it can take one.
    queued_phone: Option<String>,
    /// The number is on its way: the phone screen stays until TDLib takes it.
    phone_sent: bool,
    /// A QR code is asked for and hasn't come: its placeholder on the QR screen; a number typed
    /// meanwhile waits for the fresh client the code's arrival brings (`Next::Renew`).
    qr_asked: bool,
    /// TDLib works on what the user asked: Next is busy.
    busy: bool,
    /// The code is being sent again.
    resending: bool,
    problem: Option<Problem>,
    /// The screen on show: it stays while TDLib works between two screens.
    shown: Screen,
}

impl Pending {
    fn new(key: String) -> Self {
        Pending {
            key,
            database_key: database_key(),
            auth: Auth::WaitParameters,
            phone_mode: false,
            phone_screen: false,
            queued_phone: None,
            phone_sent: false,
            qr_asked: false,
            busy: false,
            resending: false,
            problem: None,
            shown: Screen::Qr {
                link: String::new(),
            },
        }
    }

    /// The dialog's screen: the phone screen when it is on show, the QR code's placeholder when
    /// one is asked for, else TDLib's state's — or the one on show while TDLib works.
    fn screen(&self) -> Screen {
        if self.phone_screen {
            Screen::Phone
        } else if self.qr_asked {
            Screen::Qr {
                link: String::new(),
            }
        } else {
            screen(&self.auth, self.phone_mode).unwrap_or_else(|| self.shown.clone())
        }
    }

    /// The requests on their way are gone (a new client, a new helper): only a number typed
    /// before keeps Next busy.
    fn forget_requests(&mut self) {
        self.phone_sent = false;
        self.qr_asked = false;
        self.resending = false;
        self.busy = self.queued_phone.is_some();
    }
}

/// What an `@extra` asked.
pub enum Asked {
    /// `getMe` of a client.
    Me(String),
    /// A sign-in request of the pending client: its error goes under the dialog's field.
    SignIn(String),
    /// The pending client's phone number: its error goes back to the phone screen.
    Phone(String),
    /// A request of the list: its answer goes there.
    Chats(chats::Ask),
    /// A request of the feed: its answer goes there.
    Feed(feed::Ask),
    /// A request of the profiles: its answer goes there.
    Profile(profile::Ask),
    /// A request of the field's panel: its answer goes there.
    Panel(panel::Ask),
    /// A request of a link's (part 5): its answer goes there.
    Link(crate::links::Ask),
    /// A request of a call of Claude's tools (part 6): its answer goes there.
    Claude(crate::claude::Ask),
    /// `getMessage` for `transcribe` / `view_media` tool calls (0.6.0).
    MediaTool(u64),
    /// The helper's render of an animation (`fluxgram.render`): its output.
    Render(String),
    /// The size of an account's cache (`getStorageStatisticsFast`): measured with the
    /// animations' folder, over the limit — both trimmed.
    Cache(String),
    /// The size of the animations' folder (`fluxgram.cache`, part 5), asked with an account's
    /// files' size (`files`): the two together against the limit.
    Frames { key: String, files: u64 },
    /// The animations' folder trimmed (the open chats look for their animations again) or
    /// cleared (the accounts' caches are measured again).
    FramesTrimmed { cleared: bool },
    /// Anything else: an error goes to the log.
    Other(&'static str),
}

/// The helper as the service and its parts talk to it: the process, and what each `@extra` asked.
#[derive(Default)]
pub struct Td {
    /// The helper's process.
    helper: Option<u64>,
    asked: HashMap<u64, Asked>,
    next_extra: u64,
}

impl Td {
    /// The helper runs: requests go somewhere.
    pub fn running(&self) -> bool {
        self.helper.is_some()
    }

    /// A line to the helper as it is (`fluxgram.*`).
    pub fn write(&mut self, value: &Value) {
        let Some(helper) = self.helper else {
            return;
        };
        let mut line = value.to_string();
        line.push('\n');
        if let Err(err) = process::write(helper, line.as_bytes()) {
            log::warn(&format!("Couldn't write to the helper: {err}"));
        }
    }

    /// A request of the helper itself (`fluxgram.render`): its answer comes with the `@extra`,
    /// without a client.
    pub fn ask(&mut self, mut request: Value, asked: Asked) {
        if self.helper.is_none() {
            return;
        }
        self.next_extra += 1;
        request["@extra"] = json!(self.next_extra);
        self.asked.insert(self.next_extra, asked);
        self.write(&request);
    }

    /// A TDLib request of the client `key`; `asked` — what its answer is for.
    pub fn send(&mut self, key: &str, mut request: Value, asked: Asked) {
        if self.helper.is_none() {
            return;
        }
        self.next_extra += 1;
        request["@client"] = json!(key);
        request["@extra"] = json!(self.next_extra);
        self.asked.insert(self.next_extra, asked);
        self.write(&request);
    }
}

/// What the list and the feed work with: the helper and the accounts' stores.
pub struct Cx<'a> {
    pub td: &'a mut Td,
    pub stores: &'a mut HashMap<String, Store>,
}

/// The words of the chats through the host's translations ([`Words`]).
pub struct HostWords;

impl Words for HostWords {
    fn tr(&self, text: &str) -> String {
        tr(text)
    }

    fn trf(&self, template: &str, values: &[&str]) -> String {
        let values: Vec<&dyn std::fmt::Display> = values
            .iter()
            .map(|value| value as &dyn std::fmt::Display)
            .collect();
        trf(template, &values)
    }

    fn count(&self, n: u64, one: &str, other: &str) -> String {
        let template = if host::i18n::language() == "ru" {
            let key = format!("{other}|{}", russian_form(n));
            let form = tr(&key);
            if form == key { tr(other) } else { form }
        } else if n == 1 {
            tr(one)
        } else {
            tr(other)
        };
        template.replace("{0}", &n.to_string())
    }
}

pub struct Service {
    td: Td,
    lines: Lines,
    started: Option<Instant>,
    /// Exits of the helper in a row.
    failures: u32,
    /// The helper ended [`WARN_AFTER`] times in a row and no connection has come since.
    losing: bool,
    restart: Option<u64>,
    warned: bool,
    /// The plugin is stopping: the helper's exit is expected.
    stopping: bool,
    accounts: Vec<Account>,
    live: HashMap<String, Live>,
    pending: Option<Pending>,
    /// The agents' messages waiting for the user's word, as the windows have them.
    cards_told: Vec<(u64, crate::claude::Card)>,
    /// Add Account without an app key: the dialog says so.
    not_set_up: bool,
    /// Clients being closed whose folders go once they are (cancelled sign-ins, duplicates,
    /// signed out elsewhere).
    discarded: HashSet<String>,
    /// The last snapshot sent, as JSON.
    sent: Option<String>,
    /// What the service knows of each signed-in account's Telegram, while the helper runs.
    stores: HashMap<String, Store>,
    /// The list: the chats the user added, the Add Chat popup, the notifications.
    chats: chats::Chats,
    /// The open chats' feeds and what the user sends.
    feed: feed::Feed,
    /// The profile dialog's people, groups, members and media.
    profiles: profile::Profiles,
    /// The field's panel: stickers and GIFs (part 4).
    panels: panel::Panels,
    /// When each account's cache was last looked at.
    cache_checked: HashMap<String, Instant>,
    /// The helper's chat filter of each account, as last sent (`fluxgram.chats`).
    filters: HashMap<String, Vec<i64>>,
    /// Claude's tools' calls in progress (part 6).
    tools: crate::claude::Tools,
    /// Open windows in activation order (most recent last) for draft handoff on service-routed Edit.
    windows: Vec<u64>,
    /// What the enabled flows listen to (API 0.8; 0.9 — the chats they bind): empty means emit
    /// nothing.
    bindings: Bindings,
    /// The pickers' chats as last given to Flux (0.4.0).
    targets_sent: Option<Vec<AutomationTarget>>,
    /// The approvals of private runs for hidden chats (0.4.0): memory only.
    approvals: Approvals,
    /// Optional local Russian speech-to-text helper (`fluxgram-asr`, 0.6.0).
    asr: AsrHelper,
    /// Pending async media jobs (UI transcription, automation enrichment, `transcribe`/`view_media`).
    media_jobs: HashMap<u64, MediaJob>,
    next_media_job: u64,
}

impl Service {
    pub fn new() -> Self {
        Service {
            td: Td::default(),
            lines: Lines::default(),
            started: None,
            failures: 0,
            losing: false,
            restart: None,
            warned: false,
            stopping: false,
            accounts: Vec::new(),
            live: HashMap::new(),
            pending: None,
            cards_told: Vec::new(),
            not_set_up: false,
            discarded: HashSet::new(),
            sent: None,
            stores: HashMap::new(),
            chats: chats::Chats::new(),
            feed: feed::Feed::new(),
            profiles: profile::Profiles::new(),
            panels: panel::Panels::new(),
            cache_checked: HashMap::new(),
            filters: HashMap::new(),
            tools: crate::claude::Tools::default(),
            windows: Vec::new(),
            bindings: Bindings::default(),
            targets_sent: None,
            approvals: Approvals::default(),
            asr: AsrHelper::default(),
            media_jobs: HashMap::new(),
            next_media_job: 0,
        }
    }

    pub fn activate(&mut self) {
        self.feed.set_media(media_options());
        asr::refresh_settings_status(None, None);
        self.accounts = storage::get(ACCOUNTS).unwrap_or_default();
        let keys: Vec<String> = self.accounts.iter().map(|a| a.key.clone()).collect();
        self.chats.activate(&keys);
        self.bindings = Bindings::parse(&automation::subscriptions());
        self.start_helper();
        // Windows that started before the service learn the state now.
        self.publish();
    }

    /// The plugin stops (Flux quits, the plugin is turned off): the end of the helper's input
    /// closes every client, so the databases are left whole.
    pub fn deactivate(&mut self) {
        self.stopping = true;
        self.asr.stop();
        if let Some(helper) = self.td.helper.take() {
            process::close_stdin(helper);
        }
    }

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::ProcessOutput(output) if self.asr.owns_process(output.process) => {
                self.asr_output(output);
            }
            Event::ProcessOutput(output) => self.output(output),
            Event::ProcessExited((id, code)) if self.asr.owns_process(id) => {
                self.asr_exited(id, code);
            }
            Event::ProcessExited((id, code)) if Some(id) == self.td.helper => self.exited(code),
            Event::Timer(id) if Some(id) == self.restart => {
                self.restart = None;
                self.start_helper();
                self.publish();
            }
            Event::Timer(id) if self.asr.owns_timer(id) => {
                self.asr.timer(id);
            }
            Event::Timer(id) => {
                if self.media_job_timer(id) {
                    return;
                }
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                if !self.chats.timer(&mut cx, id) {
                    self.feed.timer(&mut cx, id);
                }
                self.flush();
            }
            Event::WindowOpened(window) => self.hello(window),
            Event::TriggersChanged(subs) => {
                self.bindings = Bindings::parse(&subs);
                self.sync_filters();
            }
            Event::ToolCalled(call) => {
                // The chats the call's automation was bound to (0.4.0); none for a person's.
                let grants = flux_plugin_api::tools::call_grants(call.id);
                self.call_tool(None, call.id, &call.tool, &call.arguments, grants);
                self.flush();
            }
            // A private run's approval (0.4.0): a card in its hidden chat; another one waits for
            // Flux to expire it.
            Event::FlowApproval(item) => {
                if self.approvals.add(item) {
                    self.flush();
                }
            }
            Event::FlowApprovalResolved(id) => {
                if self.approvals.remove(&id).is_some() {
                    self.flush();
                }
            }
            Event::ToolCancelled(call) => {
                self.tools.cancel(call);
                self.cancel_media_tool(call);
                self.tell_cards();
            }
            Event::ToolConfirmed((call, choice)) => {
                self.tool_confirmed(call, choice);
                self.flush();
            }
            Event::SettingsChanged => {
                self.feed.set_media(media_options());
                self.panels.set_media(&self.feed.media);
                self.asr.refresh_status();
                // A lower limit applies at once.
                self.cache_checked.clear();
                let keys: Vec<String> = self.stores.keys().cloned().collect();
                for key in keys {
                    self.check_cache(&key);
                }
                self.flush();
            }
            Event::WindowClosed(window) => {
                self.windows.retain(|&w| w != window);
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.chats.window_closed(&mut cx, window);
                self.feed.window_closed(&mut cx, window);
                self.profiles.window_closed(window);
                self.panels.window_closed(window);
                self.flush();
            }
            Event::ServiceMessage((Some(window), text)) => {
                self.touch_window(window);
                match service::parse(&text) {
                    Some(Request::Hello) => self.hello(window),
                    Some(request) => {
                        self.request(window, request);
                        self.publish();
                        self.flush();
                    }
                    None => log::warn(&format!("An unknown message from a window: {text}")),
                }
            }
            _ => {}
        }
    }

    /// Records `window` as the most recently active window for draft routing.
    fn touch_window(&mut self, window: u64) {
        self.windows.retain(|&w| w != window);
        self.windows.push(window);
    }

    /// A window that has just started (or whose service has): the state, then the lists.
    fn hello(&mut self, window: u64) {
        self.touch_window(window);
        self.asr.refresh_status();
        let _ = service::send_json_to(window, &Note::State(self.snapshot()));
        if !self.cards_told.is_empty() {
            let cards = self.cards_told.clone();
            let _ = service::send_json_to(window, &Note::Cards { cards });
        }
        let mut cx = Cx {
            td: &mut self.td,
            stores: &mut self.stores,
        };
        self.chats.window_opened(&mut cx, window);
    }

    /// The end of a batch (of the helper's output, a window's request, a timer): the list and the
    /// feed send what changed, and the helper's filter follows the chats in a list or open.
    fn flush(&mut self) {
        let mut cx = Cx {
            td: &mut self.td,
            stores: &mut self.stores,
        };
        self.chats.flush(&mut cx);
        // The hidden chats kept for automations changed (0.4.0): TDLib's copies of those the
        // store lacks.
        if self.chats.take_retained_changed() {
            self.chats.fetch_retained(&mut cx);
        }
        self.push_targets();
        self.feed.set_approvals(self.approval_cards());
        let mut cx = Cx {
            td: &mut self.td,
            stores: &mut self.stores,
        };
        self.feed.flush(&mut cx);
        self.profiles.flush(&mut cx);
        self.panels.flush(&mut cx, &mut self.feed);
        self.sync_filters();
        self.tell_cards();
    }

    /// The agents' messages waiting for the user's word: to the windows, when they changed.
    fn tell_cards(&mut self) {
        let cards = self.tools.waiting_cards();
        if self.cards_told != cards {
            self.cards_told = cards;
            let cards = self.cards_told.clone();
            let _ = service::broadcast_json(&Note::Cards { cards });
        }
    }

    /// `fluxgram.chats` of each account whose chats in a list or open changed: the helper passes
    /// only their updates (and those of no chat).
    fn sync_filters(&mut self) {
        if !self.td.running() {
            return;
        }
        for account in &self.accounts {
            let mut wanted = self.chats.listed(&account.key);
            wanted.extend(self.feed.open(&account.key));
            // A profile on show: its person's status, its muting.
            wanted.extend(self.profiles.chats(&account.key));
            // Active automation triggers: keep agent-available chats subscribed even with no
            // window open, and the chats flows bind (0.4.0) — a hidden one by its handle, while
            // the service keeps the hidden chats.
            if !self.bindings.is_empty() {
                wanted.extend(self.chats.claude_chats(&account.key));
                for target in self.bindings.targets() {
                    let key = match crate::hidden::is_handle(target) {
                        true => self.chats.resolve(target),
                        false => ChatKey::parse(target).filter(|key| self.chats.is_listed(key)),
                    };
                    if let Some(key) = key.filter(|key| key.account == account.key) {
                        wanted.push(key.chat);
                    }
                }
            }
            wanted.sort_unstable();
            wanted.dedup();
            if self.filters.get(&account.key) == Some(&wanted) {
                continue;
            }
            self.td
                .write(&json!({"@type": "fluxgram.chats", "@client": account.key,
                "chats": wanted}));
            self.filters.insert(account.key.clone(), wanted);
        }
    }

    /// The account's client is ready (signed in now, or again after the helper's start): the
    /// list and the feed load what they show.
    fn account_ready(&mut self, key: &str, me: i64) {
        self.stores.entry(key.to_string()).or_default().me = Some(me);
        self.sync_filters();
        let mut cx = Cx {
            td: &mut self.td,
            stores: &mut self.stores,
        };
        self.chats.account_ready(&mut cx, key);
        self.feed.account_ready(&mut cx, key);
        self.panels.account_ready(key);
        self.check_cache(key);
    }

    /// The account is gone (signed out): its store, list and feeds go.
    fn account_gone(&mut self, key: &str) {
        self.tools.fail(Some(key));
        self.fail_media_jobs(Some(key));
        self.stores.remove(key);
        self.filters.remove(key);
        self.chats.account_gone(key);
        self.feed.account_gone(key);
        self.profiles.account_gone(key);
        self.panels.account_gone(key);
        self.cache_checked.remove(key);
    }

    // --- The helper ---

    fn start_helper(&mut self) {
        if self.td.helper.is_some() || self.stopping {
            return;
        }
        let dir = storage::dir();
        let started = process::helper(HELPER).and_then(|path| {
            process::command(&path)
                .args(["--log", &format!("{dir}/tdlib.log"), "--verbosity", "1"])
                .cwd(&dir)
                .spawn()
        });
        let id = match started {
            Ok(id) => id,
            Err(err) => {
                log::error(&format!("The helper didn't start: {err}"));
                self.failed();
                return;
            }
        };
        self.td.helper = Some(id);
        self.started = Some(Instant::now());
        self.lines.clear();
        self.live.clear();
        self.td.asked.clear();
        // A new TDLib: what it told the stores is told again as the clients start (before their
        // `getMe` is answered: the stores take the start's burst).
        self.stores = self
            .accounts
            .iter()
            .map(|account| (account.key.clone(), Store::default()))
            .collect();
        self.filters.clear();
        let kept: Vec<&str> = KEPT
            .iter()
            .chain(chats::KEPT)
            .chain(feed::KEPT)
            .chain(profile::KEPT)
            .copied()
            .collect();
        self.td
            .write(&json!({"@type": "fluxgram.keep", "types": kept}));
        // The filters before the clients: their start's burst is filtered already.
        self.sync_filters();
        let keys: Vec<String> = self.accounts.iter().map(|a| a.key.clone()).collect();
        for key in keys {
            self.live.insert(key.clone(), Live::default());
            self.open_client(&key);
        }
        if let Some(pending) = &mut self.pending {
            pending.auth = Auth::WaitParameters;
            pending.forget_requests();
            let key = pending.key.clone();
            self.open_client(&key);
        }
    }

    /// The helper ended: everything it held is gone; it starts again after a pause that grows
    /// with exits in a row.
    fn exited(&mut self, code: Option<i32>) {
        self.td.helper = None;
        self.live.clear();
        self.td.asked.clear();
        // Claude's calls in progress won't get TDLib's answers: they end now.
        self.tools.fail(None);
        self.fail_media_jobs(None);
        // The closing clients' folders are left: no TDLib holds them now.
        for key in std::mem::take(&mut self.discarded) {
            remove_folder(&key);
        }
        if self.stopping {
            return;
        }
        log::warn(&format!("The helper ended: {code:?}"));
        if let Some(pending) = &mut self.pending {
            pending.auth = Auth::WaitParameters;
            pending.forget_requests();
            pending.problem = Some(Problem::ConnectionLost);
        }
        self.failed();
        self.publish();
    }

    fn failed(&mut self) {
        if self
            .started
            .is_some_and(|started| started.elapsed() > HEALTHY)
        {
            self.failures = 0;
        }
        self.started = None;
        self.failures += 1;
        self.losing = self.failures >= WARN_AFTER;
        if self.losing && !self.warned {
            self.warned = true;
            notify::warning(
                &tr("FluxGram keeps losing its connection"),
                Some(&tr(
                    "It reconnects by itself; the plugin's log has the details.",
                )),
            );
        }
        let delay = restart_delay(self.failures);
        self.restart = Some(timers::after(Duration::from_secs(delay)));
    }

    /// The first request of a key makes its client; TDLib then asks for the parameters.
    fn open_client(&mut self, key: &str) {
        self.td.send(
            key,
            json!({"@type": "getOption", "name": "version"}),
            Asked::Other("getOption"),
        );
    }

    fn output(&mut self, output: ProcessOutput) {
        if Some(output.process) != self.td.helper {
            return;
        }
        if output.channel == OutputChannel::Stderr {
            let text = String::from_utf8_lossy(&output.bytes);
            for line in text.lines().filter(|line| !line.trim().is_empty()) {
                log::info(line);
            }
            return;
        }
        for line in self.lines.push(&output.bytes) {
            match serde_json::from_str::<Value>(&line) {
                Ok(value) => self.line(value),
                Err(err) => log::warn(&format!("Not JSON from the helper ({err}): {line}")),
            }
        }
        // One snapshot for the whole batch, if it changed; the list's and the feed's changes too.
        self.publish();
        self.flush();
    }

    fn line(&mut self, value: Value) {
        let client = value["@client"].as_str().unwrap_or_default().to_string();
        // A signed-in account's line: its store takes it, then the list and the feed (answers go
        // to whoever asked).
        if self.stores.contains_key(&client) {
            self.account_line(&client, &value);
        }
        match value["@type"].as_str().unwrap_or_default() {
            "fluxgram.ready" => log::info(&format!(
                "The helper {} is ready: TDLib {}",
                value["version"].as_str().unwrap_or("?"),
                value["tdlib"].as_str().unwrap_or("?")
            )),
            "fluxgram.closed" => self.closed(&client),
            "fluxgram.error" if value["@extra"].is_null() => {
                log::warn(&format!("The helper: {}", value["message"]))
            }
            "updateAuthorizationState" => {
                let state = &value["authorization_state"];
                if self.pending.as_ref().is_some_and(|p| p.key == client)
                    && let Some(line) = code_log(state)
                {
                    log::info(&line);
                }
                self.auth(&client, parse_auth(state, unix_now()));
            }
            "updateConnectionState" => {
                let state = value["state"]["@type"].as_str().unwrap_or("?");
                log::info(&format!("{client}: {state}"));
                if let Some(live) = self.live.get_mut(&client) {
                    live.offline = state == "connectionStateWaitingForNetwork";
                }
                if state == "connectionStateReady" {
                    self.losing = false;
                }
            }
            "updateUser" => {
                if let Some(me) = parse_user(&value["user"]) {
                    self.user(&client, me, false);
                }
            }
            "updateFile" => {
                self.file(&client, &value["file"]);
                if let Some(path) = crate::model::downloaded(&value["file"])
                    && let Some(file_id) = value["file"]["id"].as_i64()
                {
                    self.on_file_downloaded(&client, file_id, &path);
                }
                if value["file"]["local"]["is_downloading_completed"] == true {
                    self.check_cache(&client);
                }
            }
            _ => {
                if let Some(extra) = value["@extra"].as_u64() {
                    self.answer(&client, extra, &value);
                }
            }
        }
    }

    /// A line of a signed-in account's client, for the chats.
    fn account_line(&mut self, key: &str, value: &Value) {
        let Some(store) = self.stores.get_mut(key) else {
            return;
        };
        let touched = store.apply(value);
        let mut cx = Cx {
            td: &mut self.td,
            stores: &mut self.stores,
        };
        if let Some(extra) = value["@extra"].as_u64() {
            match cx.td.asked.remove(&extra) {
                Some(Asked::Chats(ask)) => self.chats.answer(&mut cx, key, ask, value),
                Some(Asked::Feed(ask)) => {
                    // Claude's message (part 6): its call hears how the send went.
                    if let crate::feed::Ask::Sent {
                        call: Some(call), ..
                    } = &ask
                    {
                        self.tools.sent(*call, value);
                    }
                    self.feed.answer(&mut cx, key, ask, value)
                }
                Some(Asked::Profile(ask)) => self.profiles.answer(&mut cx, key, ask, value),
                Some(Asked::Panel(ask)) => {
                    self.panels.answer(&mut cx, &mut self.feed, key, ask, value)
                }
                Some(Asked::Link(ask)) => {
                    crate::links::answer(&mut cx, &mut self.feed, key, ask, value)
                }
                Some(Asked::Claude(ask)) => {
                    let names = account_names(&self.accounts);
                    self.tools.answer(&mut cx, &self.chats, &names, ask, value)
                }
                // The sign-in's and the account's own: `answer` takes them.
                Some(asked) => {
                    cx.td.asked.insert(extra, asked);
                }
                None => {}
            }
            return;
        }
        self.chats.update(&mut cx, key, value, touched);
        self.feed.update(&mut cx, key, value, touched);
        // Claude's message sent (part 6): Telegram's id for its call.
        self.tools.send_update(key, value);
        self.profiles.update(&mut cx, key, value, touched);
        self.panels.update(key, touched);
        if value["@type"] == "updateNewMessage" && !self.bindings.is_empty() {
            self.emit_message_triggers(key, &value["message"]);
        }
    }

    /// Emits the automation events of a new message with the scope its chat allows (0.4.0): a
    /// hidden chat kept since the phrase's entry — private, to flows bound to its handle; a chat
    /// available to agents — open; another chat of the list — to flows bound to it.
    /// When local transcription or visual media inspection is enabled (0.6.0), enriches voice,
    /// round video, and photo triggers asynchronously with a safety timeout so events never drop.
    fn emit_message_triggers(&mut self, account: &str, message: &Value) {
        let Some(chat_id) = message["chat_id"].as_i64() else {
            return;
        };
        let Some(msg_id) = message["id"].as_i64().filter(|&id| id != 0) else {
            return;
        };
        let chat_key = ChatKey::new(account, chat_id);
        let reach = match self.chats.handle(&chat_key) {
            Some(handle) => Reach::Hidden(handle),
            None if self.chats.claude_available(&chat_key) => Reach::Open(chat_key.tab()),
            None if self.chats.is_listed(&chat_key) => Reach::Listed(chat_key.tab()),
            None => return,
        };
        let Some(store) = self.stores.get(account) else {
            return;
        };
        let username = self
            .accounts
            .iter()
            .find(|a| a.key == account)
            .and_then(|a| a.username.as_deref());
        let mut events = crate::claude::message_triggers(
            store,
            &chat_key,
            username,
            message,
            &self.bindings,
            &reach,
            &HostWords,
        );
        if events.is_empty() {
            return;
        }
        let media = asr::extract_media(store, message);
        let Some(source) = media.filter(|m| m.kind.trigger_kind().is_some()) else {
            emit_trigger_batch(&events, None);
            return;
        };
        let trigger_kind = source.kind.trigger_kind();
        let all_self = events.iter().all(|(e, _)| e.self_echo);
        let cached = source
            .kind
            .is_audio()
            .then(|| self.cached_transcript(&chat_key, msg_id))
            .flatten();
        let want_asr = !all_self
            && source.kind.is_audio()
            && cached.is_none()
            && asr::auto_asr_enabled()
            && asr::models_ready_on_disk();
        let want_vision = !all_self
            && matches!(source.kind, MediaKind::VideoNote | MediaKind::Photo)
            && asr::vision_enabled();

        if !want_asr && !want_vision {
            asr::enrich_trigger_events(&mut events, trigger_kind, cached.as_deref());
            emit_trigger_batch(&events, None);
            return;
        }

        // Fast path: file already downloaded and only vision needed (no async ASR wait).
        if let Some(path) = &source.path
            && !want_asr
        {
            let attachment = match asr::prepare_visual(source.kind, path, source.duration) {
                Ok(v) => Some(v.into_trigger_attachment()),
                Err(err) => {
                    log::warn(&format!("Couldn't prepare visual attachment: {err}"));
                    None
                }
            };
            asr::enrich_trigger_events(&mut events, trigger_kind, cached.as_deref());
            emit_trigger_batch(&events, attachment.as_ref());
            return;
        }

        let job_id = self.next_job_id();
        let timer = timers::after(Duration::from_secs(MEDIA_JOB_TIMEOUT_SECS));
        let waiting_file = source
            .path
            .is_none()
            .then(|| (account.to_string(), source.file_id));
        if waiting_file.is_some() {
            self.download_media_file(account, source.file_id, 20);
        }
        self.media_jobs.insert(
            job_id,
            MediaJob {
                chat: chat_key,
                message_id: msg_id,
                waiting_file,
                timer,
                kind: MediaJobKind::Trigger {
                    media_kind: source.kind,
                    duration: source.duration,
                    events,
                    want_asr,
                    want_vision,
                    attachment: None,
                    transcript: cached,
                    waiting_asr: false,
                },
            },
        );
        if let Some(path) = source.path {
            self.on_media_file_ready(job_id, &path);
        }
    }

    /// The pickers' chats (0.4.0), given to Flux when they changed.
    fn push_targets(&mut self) {
        // The detail names the account even when it's the only one: never its storage key.
        let names: HashMap<String, String> = self
            .accounts
            .iter()
            .map(|account| (account.key.clone(), account.name()))
            .collect();
        let targets: Vec<AutomationTarget> = self
            .chats
            .targets(&self.stores, &names, &HostWords)
            .into_iter()
            .map(crate::automations::Target::into_flux)
            .collect();
        if self.targets_sent.as_ref() == Some(&targets) {
            return;
        }
        automation::set_targets(&targets);
        self.targets_sent = Some(targets);
    }

    /// The approvals' cards of the hidden chats some window shows (0.4.0): by chat.
    fn approval_cards(&self) -> HashMap<ChatKey, Vec<flux_plugin_api::conversation::Message>> {
        let mut cards = HashMap::new();
        for key in self.chats.shown_hidden() {
            let Some(handle) = self.chats.handle(&key) else {
                continue;
            };
            let items = self.approvals.of(&handle);
            if items.is_empty() {
                continue;
            }
            let messages = items
                .iter()
                .enumerate()
                .map(|(index, item)| crate::automations::card(item, index, &HostWords))
                .collect();
            cards.insert(key, messages);
        }
        cards
    }

    /// A button of an approval's card (0.4.0): Send approves the draft, Edit puts it into the
    /// chat's field and declines it, Decline declines. The card goes at once.
    fn approval_pressed(&mut self, window: u64, key: ChatKey, message: &str, button: &str) {
        let Some(id) = crate::automations::approval_of(message) else {
            return;
        };
        // Only the card of this chat, shown here: its target is this hidden chat's handle.
        let shown = self.chats.shown_hidden().contains(&key);
        let item = self
            .approvals
            .get(id)
            .filter(|item| shown && item.target.is_some() && item.target == self.chats.handle(&key))
            .cloned();
        let Some(item) = item else {
            return;
        };
        let action = match button {
            crate::automations::SEND => ApprovalAction::Approve,
            crate::automations::EDIT if item.allow_edit => {
                let card = crate::claude::Card {
                    chat: key.clone(),
                    handle: None,
                    title: HostWords.tr(crate::claude::HIDDEN_CHAT),
                    account: None,
                    text: item.draft_text.clone(),
                    reply: None,
                };
                let _ = service::send_json_to(window, &Note::ClaudeDraft(card));
                ApprovalAction::Reject
            }
            crate::automations::DECLINE => ApprovalAction::Reject,
            _ => return,
        };
        if let Err(err) = automation::resolve_approval(&item.id, &action) {
            log::warn(&format!("An approval wasn't resolved: {err}"));
            return;
        }
        self.approvals.remove(&item.id);
    }

    /// Executes a confirmed write tool (`send_message`, `add_reaction` / `remove_reaction`,
    /// `forward_messages`) or handles Edit/Reject
    /// for service-routed tool calls (API 0.8).
    fn tool_confirmed(&mut self, call: u64, choice: ConfirmChoice) {
        match choice {
            ConfirmChoice::Confirmed => self.execute_confirmed_tool(call),
            ConfirmChoice::Edit | ConfirmChoice::Rejected => {
                let edit = choice == ConfirmChoice::Edit;
                if let Some((answer, draft)) = self.tools.declined_service(call, edit, &HostWords) {
                    // A hidden chat's draft (0.4.0) goes to no window: it would show the chat.
                    if let Some(card) = draft.filter(|card| card.handle.is_none()) {
                        let open_windows = self.feed.windows_for(&card.chat);
                        let target_window = self
                            .windows
                            .iter()
                            .rev()
                            .copied()
                            .find(|w| open_windows.contains(w))
                            .or_else(|| self.windows.last().copied());
                        let note = Note::ClaudeDraft(card);
                        if let Some(window) = target_window {
                            let _ = service::send_json_to(window, &note);
                        } else {
                            let _ = service::broadcast_json(&note);
                        }
                    }
                    crate::claude::respond(None, call, answer);
                }
            }
        }
    }

    /// Runs the TDLib action behind a confirmed write tool call (both service-routed and window-routed).
    fn execute_confirmed_tool(&mut self, call: u64) {
        let item = HostWords.tr(crate::claude::ITEM);
        match self.tools.confirmed(&self.chats, call, &item) {
            Some(Ok(crate::claude::ConfirmedAction::Send {
                chat,
                text,
                reply_to,
            })) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.feed.send_claude(&mut cx, &chat, text, reply_to, call);
            }
            Some(Ok(crate::claude::ConfirmedAction::React {
                chat,
                message_id,
                emoji,
                remove,
            })) => {
                let account = chat.account.clone();
                let chat_id = chat.chat;
                let reaction = json!({"@type": "reactionTypeEmoji", "emoji": emoji});
                let request = if remove {
                    json!({
                        "@type": "removeMessageReaction",
                        "chat_id": chat_id,
                        "message_id": message_id,
                        "reaction_type": reaction
                    })
                } else {
                    json!({
                        "@type": "addMessageReaction",
                        "chat_id": chat_id,
                        "message_id": message_id,
                        "reaction_type": reaction,
                        "is_big": false,
                        "update_recent_reactions": true
                    })
                };
                self.td.send(
                    &account,
                    request,
                    Asked::Claude(crate::claude::Ask { call, chat }),
                );
            }
            Some(Ok(crate::claude::ConfirmedAction::Forward {
                from,
                chat,
                message_ids,
                send_copy,
            })) => {
                let account = chat.account.clone();
                self.td.send(
                    &account,
                    json!({"@type": "forwardMessages", "chat_id": chat.chat,
                        "from_chat_id": from.chat, "message_ids": message_ids,
                        "options": {"@type": "messageSendOptions", "disable_notification": false},
                        "send_copy": send_copy, "remove_caption": false}),
                    Asked::Claude(crate::claude::Ask { call, chat }),
                );
            }
            Some(Err((window, answer))) => crate::claude::respond(window, call, answer),
            None => {}
        }
    }

    fn answer(&mut self, client: &str, extra: u64, value: &Value) {
        let Some(asked) = self.td.asked.remove(&extra) else {
            return;
        };
        let error = (value["@type"] == "error").then(|| {
            (
                value["code"].as_i64().unwrap_or_default(),
                value["message"].as_str().unwrap_or_default().to_string(),
            )
        });
        let asked_phone = matches!(asked, Asked::Phone(_));
        match (asked, error) {
            (Asked::Me(key), None) => {
                if let Some(me) = parse_user(value) {
                    let id = me.id;
                    self.user(&key, me, true);
                    // Signed in now, or a stored account's client started: the chats load.
                    if self
                        .accounts
                        .iter()
                        .any(|a| a.key == key && a.user_id == id)
                    {
                        self.account_ready(&key, id);
                    }
                }
            }
            (Asked::SignIn(key) | Asked::Phone(key), Some((code, message))) => {
                if let Some(pending) = self.pending.as_mut().filter(|p| p.key == key) {
                    log::info(&format!("Sign-in: {code} {message}"));
                    pending.busy = false;
                    pending.resending = false;
                    pending.qr_asked = false;
                    pending.phone_sent = false;
                    pending.problem = Some(problem(code, &message));
                    if asked_phone {
                        pending.phone_screen = true;
                    }
                }
            }
            (Asked::Me(_), Some((code, message))) => {
                log::warn(&format!("getMe of {client}: {code} {message}"));
            }
            (Asked::Other(what), Some((code, message))) => {
                log::warn(&format!("{what} of {client}: {code} {message}"));
            }
            (Asked::MediaTool(job_id), err) => {
                self.on_media_tool_message(job_id, value, err);
            }
            (Asked::Render(output), _) => {
                let ok = value["@type"] == "fluxgram.rendered";
                if !ok {
                    log::warn(&format!("A sticker didn't render: {}", value["message"]));
                }
                self.feed.rendered(&output, ok);
                self.panels.rendered(&output, ok);
            }
            (Asked::Cache(key), None) => self.cache_size(&key, value),
            (Asked::Frames { key, files }, _) => {
                // A helper that can't (an older one, a failure): only TDLib's part counts.
                let frames = match value["@type"] == "fluxgram.cacheSize" {
                    true => value["size"].as_u64().unwrap_or_default(),
                    false => {
                        log::warn(&format!("The animations' cache: {}", value["message"]));
                        0
                    }
                };
                self.cache_total(&key, files, frames);
            }
            (Asked::FramesTrimmed { cleared }, _) => {
                if value["@type"] != "fluxgram.cacheSize" {
                    log::warn(&format!("The animations' cache: {}", value["message"]));
                    // A helper without `fluxgram.cache` (before 0.2.0): the folder goes as part 4
                    // removed it.
                    if cleared {
                        remove_frames();
                    }
                }
                // What the open chats found on disk before the helper got to it is gone now:
                // they look again (and render it again).
                self.feed.animations_trimmed();
                self.panels.animations_trimmed();
                if cleared {
                    self.cache_checked.clear();
                    let keys: Vec<String> = self.stores.keys().cloned().collect();
                    for key in keys {
                        self.check_cache(&key);
                    }
                }
            }
            _ => {}
        }
    }

    // --- The cache (parts 4–5) ---

    /// Looks at the account's cache when a download ends (at most every `CACHE_CHECK_EVERY`):
    /// TDLib's files and the animations' folder together — over the limit, the files and the
    /// animations used longest ago go.
    fn check_cache(&mut self, key: &str) {
        if !self.stores.contains_key(key)
            || self
                .cache_checked
                .get(key)
                .is_some_and(|at| at.elapsed() < CACHE_CHECK_EVERY)
        {
            return;
        }
        self.cache_checked.insert(key.to_string(), Instant::now());
        self.td.send(
            key,
            json!({"@type": "getStorageStatisticsFast"}),
            Asked::Cache(key.to_string()),
        );
    }

    /// TDLib's part of the cache: the animations' folder is measured next (the animations used
    /// again since the last time touched first, so they go last).
    fn cache_size(&mut self, key: &str, statistics: &Value) {
        let files = statistics["files_size"].as_u64().unwrap_or_default();
        let touch = self.feed.frames.take_touched();
        self.td.ask(
            json!({"@type": "fluxgram.cache", "dir": frames_dir(), "touch": touch}),
            Asked::Frames {
                key: key.to_string(),
                files,
            },
        );
    }

    /// The cache's size — TDLib's `files` and the animations' `frames` — shown in Settings; over
    /// the limit, each part is trimmed to its share of it: TDLib's by `optimizeStorage` (files
    /// of the last hour stay: they are on screen), the folder by the helper, the least recently
    /// used first. Each account's files count with the whole folder (it is shared).
    fn cache_total(&mut self, key: &str, files: u64, frames: u64) {
        let total = files + frames;
        flux_plugin_api::settings::status(
            "cache-size",
            &trf(
                "In use: {0}",
                &[&match total {
                    0 => trf("{0} MB", &[&0]),
                    _ => profile::size_text(total, &HostWords),
                }],
            ),
            flux_plugin_api::settings::Tone::Muted,
        );
        let limit = cache_limit();
        let Some((files_to, frames_to)) = cache_shares(files, frames, limit) else {
            return;
        };
        log::info(&format!(
            "{key}: the cache is {} MB, over its {} MB: trimming",
            total >> 20,
            limit >> 20
        ));
        if files > files_to {
            self.td.send(
                key,
                json!({"@type": "optimizeStorage", "size": files_to, "ttl": 10 * 365 * 86_400,
                    "count": 1_000_000, "immunity_delay": -1, "file_types": [], "chat_ids": [],
                    "exclude_chat_ids": [], "return_deleted_file_statistics": false,
                    "chat_limit": 0}),
                Asked::Other("optimizeStorage"),
            );
        }
        if frames > frames_to {
            self.td.ask(
                json!({"@type": "fluxgram.cache", "dir": frames_dir(), "limit": frames_to}),
                Asked::FramesTrimmed { cleared: false },
            );
        }
    }

    /// Clear Cache (Settings, confirmed): every account's media files and the rendered
    /// animations go (the helper empties their folder); the open chats download what they show
    /// again, and the cache is measured again for Settings.
    fn clear_cache(&mut self) {
        let keys: Vec<String> = self.stores.keys().cloned().collect();
        for key in keys {
            self.td.send(
                &key,
                json!({"@type": "optimizeStorage", "size": 0, "ttl": 0, "count": 0,
                    "immunity_delay": 0, "file_types": CLEARED.iter()
                        .map(|kind| json!({"@type": kind})).collect::<Vec<Value>>(),
                    "chat_ids": [], "exclude_chat_ids": [],
                    "return_deleted_file_statistics": false, "chat_limit": 0}),
                Asked::Other("optimizeStorage"),
            );
        }
        if self.td.running() {
            self.td.ask(
                json!({"@type": "fluxgram.cache", "dir": frames_dir(), "limit": 0, "clear": true}),
                Asked::FramesTrimmed { cleared: true },
            );
        } else {
            remove_frames();
        }
        self.feed.cache_cleared();
        self.panels.cache_cleared();
        notify::success(&tr("The cache is cleared"));
    }

    // --- Authorization ---

    fn auth(&mut self, key: &str, auth: Auth) {
        if self.pending.as_ref().is_some_and(|p| p.key == key) {
            self.pending_auth(auth);
        } else if self.accounts.iter().any(|a| a.key == key) {
            self.account_auth(key, auth);
        }
    }

    /// A stored account's client: opened with its key, or signed out elsewhere.
    fn account_auth(&mut self, key: &str, auth: Auth) {
        match auth {
            Auth::WaitParameters => match secrets::get(&secret_key(key)) {
                Some(database_key) => {
                    let request = parameters(key, &database_key);
                    self.td
                        .send(key, request, Asked::Other("setTdlibParameters"));
                }
                None => {
                    log::warn(&format!("No database key of {key}"));
                    self.forget(key, true);
                }
            },
            Auth::Ready => self
                .td
                .send(key, json!({"@type": "getMe"}), Asked::Me(key.into())),
            Auth::LoggingOut | Auth::Closing | Auth::Closed | Auth::Other => {}
            // No session any more: ended on another device, or by Telegram.
            signed_out if signed_out.is_signed_out() => self.forget(key, true),
            _ => {}
        }
    }

    fn pending_auth(&mut self, auth: Auth) {
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        if pending.auth != auth {
            pending.problem = None;
        }
        // TDLib took the number: the phone screen is done.
        if pending.phone_sent && auth.after_phone() {
            pending.phone_sent = false;
            pending.phone_screen = false;
        }
        if !matches!(auth, Auth::WaitParameters | Auth::WaitPhone) {
            pending.qr_asked = false;
        }
        pending.auth = auth.clone();
        // A new state answers the request on its way; a number typed before still waits.
        pending.busy = pending.queued_phone.is_some();
        pending.resending = false;
        let key = pending.key.clone();
        let (request, asked) =
            match next_step(&auth, pending.phone_mode, pending.queued_phone.as_deref()) {
                Next::Parameters => (
                    parameters(&key, &pending.database_key),
                    Asked::SignIn(key.clone()),
                ),
                // The QR code's placeholder shows that it's on its way: nothing is busy.
                Next::RequestQr => {
                    pending.qr_asked = true;
                    (qr_request(), Asked::SignIn(key.clone()))
                }
                Next::SendPhone(phone) => {
                    pending.queued_phone = None;
                    pending.busy = true;
                    pending.phone_sent = true;
                    (phone_request(&phone), Asked::Phone(key.clone()))
                }
                Next::GetMe => {
                    pending.busy = true;
                    (json!({"@type": "getMe"}), Asked::Me(key.clone()))
                }
                Next::Renew => {
                    self.renew_pending();
                    return;
                }
                Next::Nothing => {
                    if matches!(auth, Auth::Closed | Auth::LoggingOut) {
                        // The sign-in's client went away by itself: a fresh one.
                        pending.problem = Some(Problem::ConnectionLost);
                        self.renew_pending();
                    }
                    return;
                }
            };
        self.td.send(&key, request, asked);
    }

    /// The user's own account came: a sign-in ends, or a stored account's name and photo change.
    fn user(&mut self, key: &str, me: Me, answer: bool) {
        if answer && self.pending.as_ref().is_some_and(|p| p.key == key) {
            self.signed_in(key, me);
            return;
        }
        let Some(account) = self.accounts.iter_mut().find(|a| a.key == key) else {
            return;
        };
        // `updateUser` comes for every user the account sees: only its own counts.
        if account.user_id != me.id {
            return;
        }
        let before = account.clone();
        account.first_name = me.first_name;
        account.last_name = me.last_name;
        account.username = me.username;
        account.phone = me.phone;
        account.color = me.color;
        let download = match me.photo {
            Some((_, Some(path))) => {
                account.photo = Some(path);
                None
            }
            Some((file, None)) => Some(file),
            None => {
                account.photo = None;
                None
            }
        };
        let changed = *account != before;
        if changed {
            self.save();
        }
        if let Some(file) = download {
            self.download_photo(key, file);
        }
    }

    fn signed_in(&mut self, key: &str, me: Me) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if self.accounts.iter().any(|a| a.user_id == me.id) {
            // The same account twice: this new session goes.
            notify::info(&tr("This account is already in FluxGram."));
            self.discarded.insert(key.to_string());
            self.td
                .send(key, json!({"@type": "logOut"}), Asked::Other("logOut"));
            return;
        }
        if let Err(err) = secrets::set(&secret_key(key), &pending.database_key) {
            log::error(&format!("Couldn't keep the database key: {err}"));
        }
        let account = Account {
            key: key.to_string(),
            user_id: me.id,
            first_name: me.first_name.clone(),
            last_name: me.last_name.clone(),
            phone: me.phone.clone(),
            username: me.username.clone(),
            color: me.color,
            photo: me.photo.as_ref().and_then(|(_, path)| path.clone()),
        };
        let name = account.name();
        self.accounts.push(account);
        self.live.insert(key.to_string(), Live::default());
        self.stores.insert(key.to_string(), Store::default());
        self.save();
        notify::success(&trf("Signed in as {0}", &[&name]));
        if let Some((file, None)) = me.photo {
            self.download_photo(key, file);
        }
    }

    fn download_photo(&mut self, key: &str, file: i64) {
        let Some(live) = self.live.get_mut(key) else {
            return;
        };
        if live.photo_file == Some(file) {
            return;
        }
        live.photo_file = Some(file);
        self.td.send(
            key,
            json!({"@type": "downloadFile", "file_id": file, "priority": 1, "offset": 0,
                "limit": 0, "synchronous": false}),
            Asked::Other("downloadFile"),
        );
    }

    fn file(&mut self, key: &str, file: &Value) {
        let Some(path) = crate::model::downloaded(file) else {
            return;
        };
        let id = file["id"].as_i64();
        let Some(live) = self.live.get_mut(key) else {
            return;
        };
        if id.is_none() || live.photo_file != id {
            return;
        }
        live.photo_file = None;
        if let Some(account) = self.accounts.iter_mut().find(|a| a.key == key) {
            account.photo = Some(path);
            self.save();
        }
    }

    /// The helper's `fluxgram.closed`: the client is gone.
    fn closed(&mut self, key: &str) {
        if self.discarded.remove(key) {
            remove_folder(key);
            return;
        }
        if self.pending.as_ref().is_some_and(|p| p.key == key) {
            self.renew_pending();
            return;
        }
        let Some(account) = self.accounts.iter().find(|a| a.key == key) else {
            return;
        };
        let asked = self.live.get(key).is_some_and(|live| live.signing_out);
        let name = account.name();
        self.remove_account(key);
        if !asked {
            notify::Notice::warning(&trf("{0} was signed out", &[&name]))
                .body(&tr("The session was ended in Telegram."))
                .send();
        }
    }

    /// An account without its session: it goes, its client closes and its folder with it.
    fn forget(&mut self, key: &str, tell: bool) {
        let Some(account) = self.accounts.iter().find(|a| a.key == key) else {
            return;
        };
        let name = account.name();
        self.account_gone(key);
        self.accounts.retain(|a| a.key != key);
        self.live.remove(key);
        let _ = secrets::remove(&secret_key(key));
        self.save();
        if self.td.helper.is_some() {
            self.discarded.insert(key.to_string());
            self.td
                .send(key, json!({"@type": "close"}), Asked::Other("close"));
        } else {
            remove_folder(key);
        }
        if tell {
            notify::Notice::warning(&trf("{0} was signed out", &[&name]))
                .body(&tr("The session was ended in Telegram."))
                .send();
        }
    }

    /// After `logOut`'s `fluxgram.closed`: the account, its folder and its key go.
    fn remove_account(&mut self, key: &str) {
        self.account_gone(key);
        self.accounts.retain(|a| a.key != key);
        self.live.remove(key);
        let _ = secrets::remove(&secret_key(key));
        remove_folder(key);
        self.save();
    }

    fn save(&self) {
        storage::set(ACCOUNTS, &self.accounts);
    }

    // --- The windows' requests ---

    fn request(&mut self, window: u64, request: Request) {
        match request {
            Request::Hello => {}
            Request::Profile(ask) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.profiles.request(&mut cx, window, ask);
            }
            Request::Search(ask) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.feed.search(&mut cx, window, ask);
            }
            Request::Hidden(ask) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.chats.hidden(&mut cx, window, ask);
            }
            Request::Folders(ask) => self.chats.folders(ask),
            Request::Approval {
                key,
                message,
                button,
            } => self.approval_pressed(window, key, &message, &button),
            // Claude (part 6): the access, the tools' calls.
            Request::Claude(ask) => match ask {
                crate::claude::ClaudeAsk::Set { key, on } => self.chats.set_claude(&key, on),
                crate::claude::ClaudeAsk::Call {
                    call,
                    tool,
                    arguments,
                    grants,
                } => {
                    self.call_tool(Some(window), call, &tool, &arguments, grants);
                }
                crate::claude::ClaudeAsk::Cancel { call } => {
                    self.tools.cancel(call);
                    self.cancel_media_tool(call);
                }
                // Send on a card: the feed sends it as the field does, if Claude may still write.
                crate::claude::ClaudeAsk::Confirm { call } => self.execute_confirmed_tool(call),
                crate::claude::ClaudeAsk::Decline { call, edit } => {
                    let choice = match edit {
                        true => ConfirmChoice::Edit,
                        false => ConfirmChoice::Rejected,
                    };
                    self.tool_confirmed(call, choice);
                }
                // Reply with Claude: the chat on (its mark shows it), the session's attachment
                // back to the window.
                crate::claude::ClaudeAsk::Reply {
                    key,
                    message,
                    draft,
                } => {
                    self.chats.set_claude(&key, true);
                    let names = account_names(&self.accounts);
                    let empty = Store::default();
                    let store = self.stores.get(&key.account).unwrap_or(&empty);
                    let message = message
                        .and_then(|id| id.parse::<i64>().ok())
                        .and_then(|id| self.feed.message(&key, id));
                    let replied = message
                        .and_then(crate::claude::reply_to)
                        .and_then(|id| self.feed.message(&key, id));
                    let reply = crate::claude::reply_session(
                        store,
                        &key,
                        names.get(&key.account).map(String::as_str),
                        message,
                        replied,
                        draft.as_deref(),
                        crate::claude::now(),
                        &HostWords,
                    );
                    if let Err(err) = service::send_json_to(window, &Note::Session(reply)) {
                        log::warn(&format!("Reply with Claude didn't reach its window: {err}"));
                    }
                }
            },
            Request::Panel(ask) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.panels.request(&mut cx, &mut self.feed, window, ask);
            }
            Request::ClearCache => self.clear_cache(),
            Request::Link(ask) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                crate::links::request(&mut cx, window, ask);
            }
            // The list's.
            Request::AddChat { .. }
            | Request::RemoveChat { .. }
            | Request::SearchChats { .. }
            | Request::InSight { .. } => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.chats.request(&mut cx, window, request);
            }
            // The feed's.
            Request::OpenChat { key } => {
                let sync_key = key.clone();
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.feed
                    .request(&mut cx, window, Request::OpenChat { key });
                if asr::asr_enabled() {
                    self.sync_chat_overlays(Some(window), &sync_key);
                }
            }
            Request::CloseChat { .. }
            | Request::LoadOlder { .. }
            | Request::LoadNewer { .. }
            | Request::Visible { .. }
            | Request::Send { .. }
            | Request::Suggest { .. }
            | Request::Edit { .. }
            | Request::Delete { .. }
            | Request::ResendMessage { .. }
            | Request::DeleteMany { .. }
            | Request::Forward { .. }
            | Request::Download { .. }
            | Request::JumpTo { .. }
            | Request::Draft { .. }
            | Request::MediaPlayed { .. }
            | Request::Quote { .. }
            | Request::PinnedClicked { .. }
            | Request::Pin { .. }
            | Request::Unpin { .. }
            | Request::HidePinned { .. }
            | Request::MarkRead { .. }
            | Request::CopyLink { .. }
            | Request::KeepMedia { .. }
            | Request::Join { .. }
            | Request::BotCallback { .. }
            | Request::BotText { .. }
            | Request::BotStart { .. }
            | Request::Block { .. }
            | Request::Vote { .. }
            | Request::StopPoll { .. }
            | Request::React { .. }
            | Request::Ad(_) => {
                let mut cx = Cx {
                    td: &mut self.td,
                    stores: &mut self.stores,
                };
                self.feed.request(&mut cx, window, request);
            }
            Request::AddAccount => self.add_account(),
            Request::UsePhone => {
                if let Some(pending) = &mut self.pending {
                    pending.phone_mode = true;
                    pending.phone_screen = true;
                    pending.problem = None;
                    // TDLib doesn't take a number while its QR code waits: a fresh client. A QR
                    // code still on its way gets one when it comes (`Next::Renew`).
                    if matches!(pending.auth, Auth::WaitQr { .. }) {
                        self.renew_pending();
                    }
                }
            }
            Request::UseQr => self.use_qr(),
            Request::Back => self.back(),
            Request::Submit { text } => self.submit(text.trim()),
            Request::Resend => {
                if let Some(pending) = self.pending.as_mut().filter(|p| !p.busy) {
                    pending.busy = true;
                    pending.resending = true;
                    pending.problem = None;
                    let key = pending.key.clone();
                    self.td.send(
                        &key,
                        json!({"@type": "resendAuthenticationCode", "reason": null}),
                        Asked::SignIn(key.clone()),
                    );
                }
            }
            Request::Cancel => self.cancel(),
            Request::SignOut { key } => self.sign_out(&key),
            Request::Memory(ask) => self.memory_request(window, ask),
            Request::Asr(ask) => self.asr_request(window, ask),
        }
    }

    fn memory_request(&mut self, window: u64, ask: crate::memory::MemoryAsk) {
        use crate::memory::{self, MemoryAsk, MemoryPatch, UpsertItem};
        match ask {
            MemoryAsk::ClearAll => {
                memory::clear_all();
            }
            MemoryAsk::Open { key } => self.send_memory_view(window, &key),
            MemoryAsk::Add { key, text } => {
                if let Some(scope) = self.memory_scope_for(&key, true) {
                    let mut mem = memory::load(&scope);
                    let now = crate::model::unix_now();
                    let item_key = memory::next_manual_key(&mem, now);
                    let patch = MemoryPatch {
                        clear: false,
                        remove: Vec::new(),
                        upsert: vec![UpsertItem {
                            key: item_key,
                            text,
                            date: None,
                        }],
                    };
                    if memory::apply_patch(&mut mem, patch, now).is_ok() {
                        let _ = memory::save(&scope, &mem);
                    }
                }
                self.send_memory_view(window, &key);
            }
            MemoryAsk::Remove { key, item_key } => {
                if let Some(scope) = self.memory_scope_for(&key, false) {
                    let mut mem = memory::load(&scope);
                    let patch = MemoryPatch {
                        clear: false,
                        remove: vec![item_key],
                        upsert: Vec::new(),
                    };
                    if memory::apply_patch(&mut mem, patch, crate::model::unix_now()).is_ok() {
                        let _ = memory::save(&scope, &mem);
                    }
                }
                self.send_memory_view(window, &key);
            }
            MemoryAsk::Clear { key } => {
                if let Some(scope) = self.memory_scope_for(&key, false) {
                    let _ = memory::save(&scope, &memory::ChatMemory::default());
                }
                self.send_memory_view(window, &key);
            }
        }
    }

    fn memory_scope_for(
        &self,
        key: &ChatKey,
        create_local: bool,
    ) -> Option<crate::memory::MemoryScope> {
        use crate::memory::{self, MemoryScope};
        if let Some(handle) = self.chats.handle(key) {
            let secret = self.chats.hidden_secret()?;
            return MemoryScope::hidden(&handle, secret);
        }
        let local = if create_local {
            memory::local_key_get_or_create()?
        } else {
            memory::local_key_existing()?
        };
        Some(MemoryScope::regular(key.clone(), local))
    }

    fn send_memory_view(&self, window: u64, key: &ChatKey) {
        use crate::memory::{self, MemoryView};
        let hidden = self.chats.handle(key).is_some();
        let title = self
            .stores
            .get(&key.account)
            .and_then(|s| s.chats.get(&key.chat))
            .map(|c| c.title.clone())
            .unwrap_or_default();
        let (locked, items) = if hidden {
            match self.memory_scope_for(key, false) {
                Some(scope) => (false, memory::load(&scope).items),
                None => (true, Vec::new()),
            }
        } else {
            let items = self
                .memory_scope_for(key, false)
                .map(|scope| memory::load(&scope).items)
                .unwrap_or_default();
            (false, items)
        };
        let _ = service::send_json_to(
            window,
            &Note::Memory(MemoryView {
                key: key.clone(),
                title,
                hidden,
                enabled: memory::enabled(),
                locked,
                items,
            }),
        );
    }

    // --- Local speech-to-text (GigaAM v3) & visual media (0.6.0) ---

    fn next_job_id(&mut self) -> u64 {
        self.next_media_job += 1;
        self.next_media_job
    }

    fn download_media_file(&mut self, account: &str, file_id: i64, priority: i32) {
        self.td.send(
            account,
            json!({"@type": "downloadFile", "file_id": file_id, "priority": priority,
                "offset": 0, "limit": 0, "synchronous": false}),
            Asked::Other("downloadFile"),
        );
    }

    fn transcript_scope_for(&self, key: &ChatKey, create_local: bool) -> Option<TranscriptScope> {
        if let Some(handle) = self.chats.handle(key) {
            let secret = self.chats.hidden_secret()?;
            return TranscriptScope::hidden(&handle, secret);
        }
        let local = if create_local {
            asr::local_key_get_or_create()?
        } else {
            asr::local_key_existing()?
        };
        Some(TranscriptScope::regular(key.clone(), local))
    }

    fn cached_transcript(&self, key: &ChatKey, message_id: i64) -> Option<String> {
        let scope = self.transcript_scope_for(key, false)?;
        let store = asr::load_transcripts(&scope);
        store.get(message_id).map(str::to_string)
    }

    fn save_transcript(&self, key: &ChatKey, message_id: i64, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let Some(scope) = self.transcript_scope_for(key, true) else {
            return;
        };
        let mut store = asr::load_transcripts(&scope);
        store.insert(message_id, text.to_string());
        asr::save_transcripts(&scope, &store);
    }

    fn push_overlays(
        &self,
        target_window: Option<u64>,
        key: &ChatKey,
        items: Vec<TranscriptOverlay>,
    ) {
        if items.is_empty() {
            return;
        }
        let note = Note::Asr(AsrNote::Overlays {
            key: key.clone(),
            items,
        });
        match target_window {
            Some(window) => {
                let _ = service::send_json_to(window, &note);
            }
            None => {
                for window in self.feed.windows_for(key) {
                    let _ = service::send_json_to(window, &note);
                }
            }
        }
    }

    fn sync_chat_overlays(&self, window: Option<u64>, key: &ChatKey) {
        let mut overlays: HashMap<String, TranscriptOverlay> = HashMap::new();
        if let Some(scope) = self.transcript_scope_for(key, false) {
            let store = asr::load_transcripts(&scope);
            for (msg_id, text) in store.entries {
                let id = msg_id.to_string();
                overlays.insert(id.clone(), TranscriptOverlay::ready(id, text));
            }
        }
        for job in self.media_jobs.values() {
            if &job.chat == key && matches!(job.kind, MediaJobKind::UiTranscribe { .. }) {
                let id = job.message_id.to_string();
                overlays.insert(id.clone(), TranscriptOverlay::pending(id));
            }
        }
        self.push_overlays(window, key, overlays.into_values().collect());
    }

    fn asr_request(&mut self, window: u64, ask: AsrAsk) {
        match ask {
            AsrAsk::DownloadModel => {
                if let Err(err) = self.asr.start_download(true) {
                    asr::refresh_settings_status(None, Some(&err));
                    notify::error(&tr("Couldn't download speech model"), Some(&err));
                }
            }
            AsrAsk::DeleteModel => {
                if let Err(err) = self.asr.delete_model() {
                    notify::error(&tr("Couldn't delete speech model"), Some(&err));
                }
            }
            AsrAsk::SyncChat { key } => {
                if asr::asr_enabled() {
                    self.sync_chat_overlays(Some(window), &key);
                }
            }
            AsrAsk::Transcribe { key, message } => self.start_ui_transcribe(key, &message),
        }
    }

    fn start_ui_transcribe(&mut self, key: ChatKey, message: &str) {
        if !asr::asr_enabled() {
            return;
        }
        let Ok(msg_id) = message.parse::<i64>() else {
            return;
        };
        if let Some(cached) = self.cached_transcript(&key, msg_id) {
            self.push_overlays(None, &key, vec![TranscriptOverlay::ready(message, cached)]);
            self.mark_media_opened(&key, msg_id);
            return;
        }
        let already_running = self.media_jobs.values().any(|job| {
            job.chat == key
                && job.message_id == msg_id
                && matches!(job.kind, MediaJobKind::UiTranscribe { .. })
        });
        if already_running {
            self.push_overlays(None, &key, vec![TranscriptOverlay::pending(message)]);
            return;
        }
        if !self.td.running() {
            self.push_overlays(
                None,
                &key,
                vec![TranscriptOverlay::failed(
                    message,
                    tr("FluxGram isn't connected to Telegram."),
                )],
            );
            return;
        }
        self.push_overlays(None, &key, vec![TranscriptOverlay::pending(message)]);

        let timeout_secs = if asr::models_ready_on_disk() {
            UI_ASR_TIMEOUT_SECS
        } else {
            UI_ASR_DOWNLOAD_TIMEOUT_SECS
        };
        let job_id = self.next_job_id();
        let timer = timers::after(Duration::from_secs(timeout_secs));
        let loaded = self.feed.message(&key, msg_id).cloned();
        self.media_jobs.insert(
            job_id,
            MediaJob {
                chat: key.clone(),
                message_id: msg_id,
                waiting_file: None,
                timer,
                kind: MediaJobKind::UiTranscribe {
                    waiting_message: loaded.is_none(),
                    waiting_asr: false,
                    should_open: false,
                },
            },
        );
        match loaded {
            Some(msg) => self.on_media_tool_message(job_id, &msg, None),
            None => self.td.send(
                &key.account,
                json!({"@type": "getMessage", "chat_id": key.chat, "message_id": msg_id}),
                Asked::MediaTool(job_id),
            ),
        }
    }

    fn call_tool(
        &mut self,
        window: Option<u64>,
        call: u64,
        tool: &str,
        arguments: &str,
        grants: Vec<String>,
    ) {
        if matches!(tool, "transcribe" | "view_media") {
            self.call_media_tool(window, call, tool, arguments, grants);
            return;
        }
        let names = account_names(&self.accounts);
        let mut cx = Cx {
            td: &mut self.td,
            stores: &mut self.stores,
        };
        self.tools.call(
            &mut cx,
            &self.chats,
            &names,
            window,
            (call, tool, arguments, grants),
        );
    }

    fn call_media_tool(
        &mut self,
        window: Option<u64>,
        call: u64,
        tool: &str,
        arguments: &str,
        grants: Vec<String>,
    ) {
        use crate::claude::{Access, Answer, ITEM, OFFLINE, not_available, respond};

        let words = HostWords;
        let is_transcribe = tool == "transcribe";
        if is_transcribe && !asr::asr_enabled() {
            return respond(window, call, Answer::error(asr::ASR_DISABLED_ERROR));
        }
        if !is_transcribe && !asr::vision_enabled() {
            return respond(window, call, Answer::error(asr::VISION_DISABLED_ERROR));
        }
        let args = match asr::parse_media_tool_args(arguments) {
            Ok(args) => args,
            Err(err) => return respond(window, call, Answer::error(&err)),
        };
        let access = Access {
            chats: &self.chats,
            grants: &grants,
        };
        let Some(target) = access
            .target(&args.chat)
            .filter(|t| self.stores.contains_key(&t.key.account))
        else {
            return respond(window, call, Answer::error(&not_available(&words.tr(ITEM))));
        };
        if is_transcribe && let Some(cached) = self.cached_transcript(&target.key, args.message_id)
        {
            let empty = Store::default();
            let store = self.stores.get(&target.key.account).unwrap_or(&empty);
            let title = target.title(store, &words);
            return respond(
                window,
                call,
                Answer {
                    text: format!(
                        "Transcript of message [{}] in «{title}»:\n{cached}",
                        args.message_id
                    ),
                    error: false,
                    summary: Some(words.trf("Transcript «{0}»", &[&title])),
                    detail: Some(words.tr("cached")),
                    excerpt: Some(cached),
                },
            );
        }
        if is_transcribe && !asr::models_ready_on_disk() {
            return respond(window, call, Answer::error(asr::MODEL_NOT_DOWNLOADED_ERROR));
        }
        if !self.td.running() {
            return respond(window, call, Answer::error(OFFLINE));
        }

        let job_id = self.next_job_id();
        let timer = timers::after(Duration::from_secs(MEDIA_JOB_TIMEOUT_SECS));
        let loaded = self.feed.message(&target.key, args.message_id).cloned();
        let kind = if is_transcribe {
            MediaJobKind::ToolTranscribe {
                call,
                window,
                target: target.clone(),
                duration: 0,
                waiting_message: loaded.is_none(),
                waiting_asr: false,
            }
        } else {
            MediaJobKind::ToolViewMedia {
                call,
                window,
                target: target.clone(),
                media_kind: None,
                duration: 0,
                caption: String::new(),
                waiting_message: loaded.is_none(),
            }
        };
        self.media_jobs.insert(
            job_id,
            MediaJob {
                chat: target.key.clone(),
                message_id: args.message_id,
                waiting_file: None,
                timer,
                kind,
            },
        );
        match loaded {
            Some(msg) => self.on_media_tool_message(job_id, &msg, None),
            None => self.td.send(
                &target.key.account,
                json!({"@type": "getMessage", "chat_id": target.key.chat,
                    "message_id": args.message_id}),
                Asked::MediaTool(job_id),
            ),
        }
    }

    fn on_media_tool_message(&mut self, job_id: u64, value: &Value, error: Option<(i64, String)>) {
        let Some(job) = self.media_jobs.get_mut(&job_id) else {
            return;
        };
        match &mut job.kind {
            MediaJobKind::UiTranscribe {
                waiting_message, ..
            }
            | MediaJobKind::ToolTranscribe {
                waiting_message, ..
            }
            | MediaJobKind::ToolViewMedia {
                waiting_message, ..
            } => *waiting_message = false,
            MediaJobKind::Trigger { .. } => return,
        }
        if let Some((_, msg)) = error {
            let reason = format!(
                "There's no message [{}] in this chat ({msg}).",
                job.message_id
            );
            self.fail_media_job(job_id, &reason);
            return;
        }
        let account = job.chat.account.clone();
        let empty = Store::default();
        let store = self.stores.get(&account).unwrap_or(&empty);
        let source = asr::extract_media(store, value);

        let want_audio = matches!(
            job.kind,
            MediaJobKind::UiTranscribe { .. } | MediaJobKind::ToolTranscribe { .. }
        );
        let Some(source) = source else {
            let reason = if want_audio {
                format!(
                    "Message [{}] is not a voice or round video message.",
                    job.message_id
                )
            } else {
                format!(
                    "Message [{}] does not contain a photo, round video message, video, or GIF.",
                    job.message_id
                )
            };
            self.fail_media_job(job_id, &reason);
            return;
        };
        if want_audio && !source.kind.is_audio() {
            let reason = format!(
                "Message [{}] is not a voice or round video message.",
                job.message_id
            );
            self.fail_media_job(job_id, &reason);
            return;
        }
        if !want_audio && !source.kind.is_visual() {
            let reason = format!(
                "Message [{}] does not contain a photo, round video message, video, or GIF.",
                job.message_id
            );
            self.fail_media_job(job_id, &reason);
            return;
        }
        if !want_audio && source.size_bytes > asr::MAX_VISION_FILE_BYTES {
            let reason = format!(
                "This media file is larger than {} MB and cannot be inspected automatically.",
                asr::MAX_VISION_FILE_BYTES >> 20
            );
            self.fail_media_job(job_id, &reason);
            return;
        }

        match &mut job.kind {
            MediaJobKind::UiTranscribe { should_open, .. } => {
                *should_open = message_needs_open(value);
            }
            MediaJobKind::ToolTranscribe { duration, .. } => *duration = source.duration,
            MediaJobKind::ToolViewMedia {
                media_kind,
                duration,
                caption,
                ..
            } => {
                *media_kind = Some(source.kind);
                *duration = source.duration;
                *caption = source.caption.clone();
            }
            _ => {}
        }

        match source.path {
            Some(path) => self.on_media_file_ready(job_id, &path),
            None => {
                job.waiting_file = Some((account.clone(), source.file_id));
                self.download_media_file(&account, source.file_id, 24);
            }
        }
    }

    fn on_file_downloaded(&mut self, account: &str, file_id: i64, path: &str) {
        let ready_ids: Vec<u64> = self
            .media_jobs
            .iter()
            .filter_map(|(&id, job)| match &job.waiting_file {
                Some((acc, fid)) if acc == account && *fid == file_id => Some(id),
                _ => None,
            })
            .collect();
        for job_id in ready_ids {
            if let Some(job) = self.media_jobs.get_mut(&job_id) {
                job.waiting_file = None;
            }
            self.on_media_file_ready(job_id, path);
        }
    }

    fn on_media_file_ready(&mut self, job_id: u64, path: &str) {
        let Some(job) = self.media_jobs.get_mut(&job_id) else {
            return;
        };
        match &mut job.kind {
            MediaJobKind::UiTranscribe { waiting_asr, .. } => {
                match flux_plugin_api::media::decode_audio_16k(path) {
                    Ok(audio) => {
                        *waiting_asr = true;
                        if let Err(err) = self.asr.transcribe(job_id, audio.pcm_le, true) {
                            self.fail_media_job(job_id, &err);
                        }
                    }
                    Err(err) => {
                        let msg = format!("Couldn't decode audio: {err}");
                        self.fail_media_job(job_id, &msg);
                    }
                }
            }
            MediaJobKind::ToolTranscribe { waiting_asr, .. } => {
                match flux_plugin_api::media::decode_audio_16k(path) {
                    Ok(audio) => {
                        *waiting_asr = true;
                        if let Err(err) = self.asr.transcribe(job_id, audio.pcm_le, false) {
                            self.fail_media_job(job_id, &err);
                        }
                    }
                    Err(err) => {
                        let msg = format!("Couldn't decode audio: {err}");
                        self.fail_media_job(job_id, &msg);
                    }
                }
            }
            MediaJobKind::ToolViewMedia { .. } => {
                let Some(job) = self.media_jobs.remove(&job_id) else {
                    return;
                };
                timers::cancel(job.timer);
                let MediaJobKind::ToolViewMedia {
                    call,
                    window,
                    target,
                    media_kind,
                    duration,
                    caption,
                    ..
                } = job.kind
                else {
                    return;
                };
                let Some(kind) = media_kind else {
                    crate::claude::respond(
                        window,
                        call,
                        crate::claude::Answer::error("Unsupported media message."),
                    );
                    return;
                };
                match asr::prepare_visual(kind, path, duration) {
                    Ok(visual) => {
                        let empty = Store::default();
                        let store = self.stores.get(&target.key.account).unwrap_or(&empty);
                        let title = target.title(store, &HostWords);
                        let PreparedVisual {
                            media_type,
                            data,
                            caption: desc,
                            detail,
                        } = visual;
                        let mut text = format!(
                            "Visual media from message [{}] in «{title}»: {desc}.",
                            job.message_id
                        );
                        if !caption.is_empty() {
                            text.push_str(&format!("\nCaption: {caption}"));
                        }
                        let answer = crate::claude::Answer {
                            text,
                            error: false,
                            summary: Some(HostWords.trf("Media «{0}»", &[&title])),
                            detail: Some(detail),
                            excerpt: (!caption.is_empty()).then_some(caption),
                        };
                        crate::claude::respond_with_images(
                            window,
                            call,
                            answer,
                            vec![flux_plugin_api::tools::ToolImage { media_type, data }],
                        );
                    }
                    Err(err) => {
                        crate::claude::respond(
                            window,
                            call,
                            crate::claude::Answer::error(&format!(
                                "Couldn't extract visual media: {err}"
                            )),
                        );
                    }
                }
            }
            MediaJobKind::Trigger {
                media_kind,
                duration,
                want_asr,
                want_vision,
                attachment,
                waiting_asr,
                ..
            } => {
                if *want_vision && attachment.is_none() {
                    match asr::prepare_visual(*media_kind, path, *duration) {
                        Ok(v) => *attachment = Some(v.into_trigger_attachment()),
                        Err(err) => {
                            log::warn(&format!("Couldn't prepare visual attachment: {err}"));
                        }
                    }
                }
                if *want_asr {
                    match flux_plugin_api::media::decode_audio_16k(path) {
                        Ok(audio) => {
                            *waiting_asr = true;
                            if let Err(err) = self.asr.transcribe(job_id, audio.pcm_le, false) {
                                log::warn(&format!("Auto-transcribe skipped: {err}"));
                                self.finish_trigger_job(job_id, None);
                            }
                            return;
                        }
                        Err(err) => {
                            log::warn(&format!("Couldn't decode audio for automation: {err}"));
                        }
                    }
                }
                self.finish_trigger_job(job_id, None);
            }
        }
    }

    fn asr_output(&mut self, output: ProcessOutput) {
        let results = self.asr.output(output);
        self.handle_asr_results(results);
    }

    fn asr_exited(&mut self, process_id: u64, code: Option<i32>) {
        let results = self.asr.exited(process_id, code);
        self.handle_asr_results(results);
    }

    fn handle_asr_results(&mut self, results: Vec<TranscribeResult>) {
        for item in results {
            self.on_transcribe_done(item.job_id, item.result);
        }
    }

    fn on_transcribe_done(&mut self, job_id: u64, result: Result<String, String>) {
        let Some(job) = self.media_jobs.remove(&job_id) else {
            return;
        };
        timers::cancel(job.timer);
        let msg_str = job.message_id.to_string();
        match job.kind {
            MediaJobKind::UiTranscribe { should_open, .. } => match result {
                Ok(text) => {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        self.push_overlays(
                            None,
                            &job.chat,
                            vec![TranscriptOverlay::ready(msg_str, tr("No speech detected"))],
                        );
                    } else {
                        self.save_transcript(&job.chat, job.message_id, trimmed);
                        self.push_overlays(
                            None,
                            &job.chat,
                            vec![TranscriptOverlay::ready(msg_str, trimmed)],
                        );
                    }
                    if should_open {
                        self.mark_media_opened(&job.chat, job.message_id);
                    }
                }
                Err(err) => {
                    self.push_overlays(
                        None,
                        &job.chat,
                        vec![TranscriptOverlay::failed(msg_str, err)],
                    );
                }
            },
            MediaJobKind::Trigger {
                media_kind,
                mut events,
                attachment,
                transcript,
                ..
            } => {
                let final_text = match result {
                    Ok(t) if !t.trim().is_empty() => {
                        let trimmed = t.trim().to_string();
                        self.save_transcript(&job.chat, job.message_id, &trimmed);
                        if asr::asr_enabled() {
                            self.push_overlays(
                                None,
                                &job.chat,
                                vec![TranscriptOverlay::ready(msg_str, &trimmed)],
                            );
                        }
                        Some(trimmed)
                    }
                    Ok(_) => transcript,
                    Err(err) => {
                        log::warn(&format!("Automation transcription failed: {err}"));
                        transcript
                    }
                };
                asr::enrich_trigger_events(
                    &mut events,
                    media_kind.trigger_kind(),
                    final_text.as_deref(),
                );
                emit_trigger_batch(&events, attachment.as_ref());
            }
            MediaJobKind::ToolTranscribe {
                call,
                window,
                target,
                duration,
                ..
            } => match result {
                Ok(text) => {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        self.save_transcript(&job.chat, job.message_id, trimmed);
                        if asr::asr_enabled() {
                            self.push_overlays(
                                None,
                                &job.chat,
                                vec![TranscriptOverlay::ready(msg_str, trimmed)],
                            );
                        }
                    }
                    let empty = Store::default();
                    let store = self.stores.get(&target.key.account).unwrap_or(&empty);
                    let title = target.title(store, &HostWords);
                    let spoken = if trimmed.is_empty() {
                        "(no speech detected)".to_string()
                    } else {
                        trimmed.to_string()
                    };
                    let detail =
                        (duration > 0).then(|| crate::claude::duration(i64::from(duration)));
                    crate::claude::respond(
                        window,
                        call,
                        crate::claude::Answer {
                            text: format!(
                                "Transcript of message [{}] in «{title}»:\n{spoken}",
                                job.message_id
                            ),
                            error: false,
                            summary: Some(HostWords.trf("Transcript «{0}»", &[&title])),
                            detail,
                            excerpt: (!trimmed.is_empty()).then(|| trimmed.to_string()),
                        },
                    );
                }
                Err(err) => {
                    crate::claude::respond(
                        window,
                        call,
                        crate::claude::Answer::error(&format!(
                            "Couldn't transcribe message [{}]: {err}",
                            job.message_id
                        )),
                    );
                }
            },
            MediaJobKind::ToolViewMedia { .. } => {}
        }
    }

    fn mark_media_opened(&mut self, key: &ChatKey, message_id: i64) {
        if self
            .feed
            .message(key, message_id)
            .is_some_and(|message| !message_needs_open(message))
        {
            return;
        }
        self.td.send(
            &key.account,
            json!({
                "@type": "openMessageContent",
                "chat_id": key.chat,
                "message_id": message_id,
            }),
            Asked::Feed(feed::Ask::Done {
                what: "openMessageContent",
                told: None,
            }),
        );
    }

    fn finish_trigger_job(&mut self, job_id: u64, transcript_override: Option<String>) {
        let Some(job) = self.media_jobs.remove(&job_id) else {
            return;
        };
        timers::cancel(job.timer);
        let MediaJobKind::Trigger {
            media_kind,
            mut events,
            attachment,
            transcript,
            ..
        } = job.kind
        else {
            return;
        };
        let final_text = transcript_override.or(transcript);
        asr::enrich_trigger_events(
            &mut events,
            media_kind.trigger_kind(),
            final_text.as_deref(),
        );
        emit_trigger_batch(&events, attachment.as_ref());
    }

    fn fail_media_job(&mut self, job_id: u64, reason: &str) {
        let Some(job) = self.media_jobs.remove(&job_id) else {
            return;
        };
        timers::cancel(job.timer);
        self.asr.cancel_job(job_id);
        match job.kind {
            MediaJobKind::UiTranscribe { .. } => {
                self.push_overlays(
                    None,
                    &job.chat,
                    vec![TranscriptOverlay::failed(
                        job.message_id.to_string(),
                        reason,
                    )],
                );
            }
            MediaJobKind::Trigger {
                media_kind,
                mut events,
                attachment,
                transcript,
                ..
            } => {
                asr::enrich_trigger_events(
                    &mut events,
                    media_kind.trigger_kind(),
                    transcript.as_deref(),
                );
                emit_trigger_batch(&events, attachment.as_ref());
            }
            MediaJobKind::ToolTranscribe { call, window, .. }
            | MediaJobKind::ToolViewMedia { call, window, .. } => {
                crate::claude::respond(window, call, crate::claude::Answer::error(reason));
            }
        }
    }

    fn media_job_timer(&mut self, timer_id: u64) -> bool {
        let found = self
            .media_jobs
            .iter()
            .find_map(|(&id, job)| (job.timer == timer_id).then_some(id));
        let Some(job_id) = found else {
            return false;
        };
        let timeout_msg = tr("Timed out waiting for media");
        self.fail_media_job(job_id, &timeout_msg);
        true
    }

    fn cancel_media_tool(&mut self, call_id: u64) {
        let found = self
            .media_jobs
            .iter()
            .find_map(|(&id, job)| match job.kind {
                MediaJobKind::ToolTranscribe { call, .. }
                | MediaJobKind::ToolViewMedia { call, .. }
                    if call == call_id =>
                {
                    Some(id)
                }
                _ => None,
            });
        if let Some(job_id) = found
            && let Some(job) = self.media_jobs.remove(&job_id)
        {
            timers::cancel(job.timer);
            self.asr.cancel_job(job_id);
        }
    }

    fn fail_media_jobs(&mut self, account: Option<&str>) {
        let ids: Vec<u64> = self
            .media_jobs
            .iter()
            .filter(|(_, job)| account.is_none_or(|acc| job.chat.account == acc))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.fail_media_job(id, crate::claude::OFFLINE);
        }
    }

    fn add_account(&mut self) {
        if !config::set_up() {
            self.not_set_up = true;
            return;
        }
        if self.pending.is_some() {
            return;
        }
        let key = new_key();
        self.pending = Some(Pending::new(key.clone()));
        if self.td.helper.is_none() && self.restart.is_none() {
            self.start_helper();
        } else {
            self.open_client(&key);
        }
    }

    /// The sign-in starts over with a fresh client (its mode and number kept); the old one closes
    /// and its folder goes.
    fn renew_pending(&mut self) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        let old = std::mem::replace(&mut pending.key, new_key());
        pending.database_key = database_key();
        pending.auth = Auth::WaitParameters;
        pending.forget_requests();
        let key = pending.key.clone();
        self.discard(&old);
        self.open_client(&key);
    }

    /// Closes a client whose folder goes once it is closed.
    fn discard(&mut self, key: &str) {
        if self.td.helper.is_some() {
            self.discarded.insert(key.to_string());
            self.td
                .send(key, json!({"@type": "close"}), Asked::Other("close"));
        } else {
            remove_folder(key);
        }
    }

    fn back(&mut self) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        pending.problem = None;
        if pending.phone_screen || matches!(pending.auth, Auth::WaitPhone) {
            // The phone screen → the QR code.
            self.use_qr();
        } else {
            // The code, the password, the email → the number again.
            pending.phone_screen = true;
            pending.phone_mode = true;
        }
    }

    /// Back to the QR code (from the phone screen, or the code that didn't come): asked for at
    /// once when TDLib takes the request; a starting client asks for it by itself.
    fn use_qr(&mut self) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        let on_its_way = pending.qr_asked;
        pending.problem = None;
        pending.phone_screen = false;
        pending.phone_mode = false;
        pending.queued_phone = None;
        pending.forget_requests();
        if on_its_way {
            pending.qr_asked = true;
        } else if pending.auth.takes_phone() {
            pending.qr_asked = true;
            let key = pending.key.clone();
            self.td.send(&key, qr_request(), Asked::SignIn(key.clone()));
        }
    }

    fn submit(&mut self, text: &str) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        if pending.busy {
            return;
        }
        let key = pending.key.clone();
        let request = match pending.screen() {
            Screen::Phone => {
                if !looks_like_phone(text) {
                    pending.problem = Some(Problem::InvalidPhone);
                    return;
                }
                let phone: String = text
                    .chars()
                    .filter(|c| c.is_ascii_digit() || *c == '+')
                    .collect();
                // The phone screen stays, Next busy, until TDLib takes the number.
                pending.phone_mode = true;
                if !pending.auth.takes_phone() || pending.qr_asked {
                    // The client is starting, or is to be replaced once its QR code comes: the
                    // number waits for the client that takes it.
                    pending.queued_phone = Some(phone);
                    pending.busy = true;
                    pending.problem = None;
                    return;
                }
                pending.phone_sent = true;
                phone_request(&phone)
            }
            Screen::Code { .. } if !text.is_empty() => {
                json!({"@type": "checkAuthenticationCode", "code": text})
            }
            Screen::Password { .. } if !text.is_empty() => {
                json!({"@type": "checkAuthenticationPassword", "password": text})
            }
            Screen::EmailAddress if text.contains('@') => {
                json!({"@type": "setAuthenticationEmailAddress", "email_address": text})
            }
            Screen::EmailAddress => {
                pending.problem = Some(Problem::InvalidEmail);
                return;
            }
            Screen::EmailCode { .. } if !text.is_empty() => json!({
                "@type": "checkAuthenticationEmailCode",
                "code": {"@type": "emailAddressAuthenticationCode", "code": text}
            }),
            _ => return,
        };
        pending.busy = true;
        pending.problem = None;
        let asked = if request["@type"] == "setAuthenticationPhoneNumber" {
            Asked::Phone(key.clone())
        } else {
            Asked::SignIn(key.clone())
        };
        self.td.send(&key, request, asked);
    }

    fn cancel(&mut self) {
        self.not_set_up = false;
        if let Some(pending) = self.pending.take() {
            self.discard(&pending.key);
        }
    }

    fn sign_out(&mut self, key: &str) {
        if !self.accounts.iter().any(|a| a.key == key) {
            return;
        }
        match self.live.get_mut(key) {
            Some(live) if self.td.helper.is_some() => {
                live.signing_out = true;
                self.td
                    .send(key, json!({"@type": "logOut"}), Asked::Other("logOut"));
            }
            // No helper to tell Telegram: the account goes from this computer.
            _ => self.remove_account(key),
        }
    }

    // --- What the windows show ---

    fn snapshot(&self) -> Snapshot {
        let accounts = self
            .accounts
            .iter()
            .map(|account| AccountView {
                key: account.key.clone(),
                name: account.name(),
                phone: mask_phone(&account.phone),
                label: account.username.as_ref().map(|name| format!("@{name}")),
                color: account.color,
                photo: account.photo.clone(),
                signing_out: self
                    .live
                    .get(&account.key)
                    .is_some_and(|live| live.signing_out),
                connection: match self.live.get(&account.key) {
                    _ if self.losing => Connection::Losing,
                    Some(live) if live.offline => Connection::Waiting,
                    _ => Connection::Ready,
                },
            })
            .collect();
        let sign_in = if self.not_set_up {
            Some(SignIn {
                screen: Screen::NotSetUp,
                busy: false,
                resending: false,
                problem: None,
            })
        } else {
            self.pending.as_ref().map(|pending| SignIn {
                screen: pending.screen(),
                busy: pending.busy,
                resending: pending.resending,
                problem: pending.problem.clone(),
            })
        };
        Snapshot { accounts, sign_in }
    }

    /// Sends the windows the snapshot when it changed.
    fn publish(&mut self) {
        // What is on show now stays on show while TDLib works between two screens.
        if let Some(pending) = &mut self.pending {
            pending.shown = pending.screen();
        }
        let Ok(text) = serde_json::to_string(&self.snapshot()) else {
            return;
        };
        if self.sent.as_deref() == Some(text.as_str()) {
            return;
        }
        let _ = service::broadcast_json(&Note::State(self.snapshot()));
        self.sent = Some(text);
    }
}

/// The file types Clear Cache deletes: the media of messages and their stickers (the small
/// thumbnails and profile photos stay — the lists look right at once).
const CLEARED: &[&str] = &[
    "fileTypePhoto",
    "fileTypeVideo",
    "fileTypeVoiceNote",
    "fileTypeVideoNote",
    "fileTypeAnimation",
    "fileTypeAudio",
    "fileTypeDocument",
    "fileTypeSticker",
];

/// The plugin's media settings (`[[settings]]` of the manifest), with the folder of the rendered
/// animations.
fn media_options() -> MediaOptions {
    let on = |key: &str| flux_plugin_api::setting::<bool>(key).unwrap_or(true);
    MediaOptions {
        autoplay: on("autoplay"),
        loop_stickers: on("loop-stickers"),
        photos: on("download-photos"),
        voice: on("download-voice"),
        gifs: on("download-gifs"),
        frames: frames_dir(),
        rendered: Default::default(),
    }
}

/// The cache's limit in bytes (the setting is in GB; 0 — none).
fn cache_limit() -> u64 {
    let gb = flux_plugin_api::setting::<String>("cache-limit")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(CACHE_LIMIT_GB);
    gb << 30
}

/// What each part of the cache — TDLib's `files`, the animations' `frames` — is trimmed to when
/// together they are over `limit` (0 — none): its share of the limit, as of the total. None —
/// within it.
fn cache_shares(files: u64, frames: u64, limit: u64) -> Option<(u64, u64)> {
    let total = files + frames;
    if limit == 0 || total <= limit {
        return None;
    }
    // u128: a limit of 10 GB times a folder of gigabytes.
    let frames_to = (u128::from(limit) * u128::from(frames) / u128::from(total)) as u64;
    Some((limit - frames_to, frames_to))
}

/// The animations' folder removed by the plugin itself (no helper to ask, or one too old).
fn remove_frames() {
    if let Err(err) = std::fs::remove_dir_all(frames_dir())
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn(&format!("Couldn't clear the animations: {err}"));
    }
}

/// The rendered animations: `<data>/cache/frames`.
pub fn frames_dir() -> String {
    format!("{}/cache/frames", storage::dir())
}

/// `setTdlibParameters` of the client `key`.
fn parameters(key: &str, database_key: &str) -> Value {
    let language = host::i18n::language();
    Parameters {
        folder: &folder(key),
        database_key,
        language: &language,
        test_dc: config::TEST_DC,
        api_id: config::API_ID,
        api_hash: config::API_HASH,
    }
    .request()
}

fn phone_request(phone: &str) -> Value {
    json!({"@type": "setAuthenticationPhoneNumber", "phone_number": phone, "settings": null})
}

fn qr_request() -> Value {
    json!({"@type": "requestQrCodeAuthentication", "other_user_ids": []})
}

/// The account's folder: its database and files.
fn folder(key: &str) -> String {
    format!("{}/accounts/{key}", storage::dir())
}

fn remove_folder(key: &str) {
    let path = folder(key);
    if let Err(err) = std::fs::remove_dir_all(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn(&format!("Couldn't remove {path}: {err}"));
    }
}

/// The secret with the database's encryption key of the account `key`.
/// The accounts' names for Claude, by key, where there are several: "Egor Ageev"; one account
/// needs none.
fn account_names(accounts: &[Account]) -> HashMap<String, String> {
    if accounts.len() < 2 {
        return HashMap::new();
    }
    accounts
        .iter()
        .map(|account| (account.key.clone(), account.name()))
        .collect()
}

fn secret_key(key: &str) -> String {
    format!("database/{key}")
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    if let Err(err) = getrandom::fill(&mut bytes) {
        log::error(&format!("No randomness: {err}"));
    }
    bytes
}

/// A new account's key: "a" and eight hex digits.
fn new_key() -> String {
    let bytes: [u8; 4] = random();
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("a{hex}")
}

/// A new database encryption key: 32 random bytes, base64.
fn database_key() -> String {
    base64::engine::general_purpose::STANDARD.encode(random::<32>())
}

/// Whether a TDLib message is an incoming voice or round video message not yet listened to or
/// viewed (`openMessageContent` clears its unread mark in Telegram).
fn message_needs_open(message: &Value) -> bool {
    if message["is_outgoing"].as_bool().unwrap_or(false) {
        return false;
    }
    let content = &message["content"];
    match content["@type"].as_str().unwrap_or_default() {
        "messageVoiceNote" => content["is_listened"] == false,
        "messageVideoNote" => content["is_viewed"] == false,
        _ => false,
    }
}

/// Emits a batch of scoped trigger events, attaching an optional RAM-only image (API 0.10).
fn emit_trigger_batch(
    events: &[(
        flux_plugin_api::automation::TriggerEvent,
        flux_plugin_api::automation::EventScope,
    )],
    attachment: Option<&flux_plugin_api::automation::MediaAttachment>,
) {
    for (event, scope) in events {
        let res = match attachment {
            Some(att) => {
                automation::emit_scoped_with_media(event, *scope, std::slice::from_ref(att))
            }
            None => automation::emit_scoped(event, *scope),
        };
        if let Err(err) = res {
            log::warn(&format!("Couldn't emit automation trigger: {err}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_limit_is_shared_by_tdlibs_files_and_the_animations() {
        const GB: u64 = 1 << 30;
        // Within the limit, or none: nothing is trimmed.
        assert_eq!(cache_shares(GB / 2, GB / 4, GB), None);
        assert_eq!(cache_shares(3 * GB, GB, 0), None);
        // Over it: each part to its share — a quarter of the total is animations.
        assert_eq!(cache_shares(3 * GB, GB, 2 * GB), Some((3 * GB / 2, GB / 2)));
        // No animations: TDLib's files take the whole limit.
        assert_eq!(cache_shares(3 * GB, 0, 2 * GB), Some((2 * GB, 0)));
        // Large sizes don't overflow.
        let (files, frames) = cache_shares(40 * GB, 20 * GB, 10 * GB).unwrap();
        assert_eq!(files + frames, 10 * GB);
    }

    #[test]
    fn message_needs_open_matches_unheard_incoming_voice_and_round_only() {
        let incoming_voice = json!({
            "is_outgoing": false,
            "content": {"@type": "messageVoiceNote", "is_listened": false}
        });
        assert!(message_needs_open(&incoming_voice));

        let listened_voice = json!({
            "is_outgoing": false,
            "content": {"@type": "messageVoiceNote", "is_listened": true}
        });
        assert!(!message_needs_open(&listened_voice));

        let outgoing_voice = json!({
            "is_outgoing": true,
            "content": {"@type": "messageVoiceNote", "is_listened": false}
        });
        assert!(!message_needs_open(&outgoing_voice));

        let incoming_round = json!({
            "is_outgoing": false,
            "content": {"@type": "messageVideoNote", "is_viewed": false}
        });
        assert!(message_needs_open(&incoming_round));

        let viewed_round = json!({
            "is_outgoing": false,
            "content": {"@type": "messageVideoNote", "is_viewed": true}
        });
        assert!(!message_needs_open(&viewed_round));

        let outgoing_round = json!({
            "is_outgoing": true,
            "content": {"@type": "messageVideoNote", "is_viewed": false}
        });
        assert!(!message_needs_open(&outgoing_round));

        let text = json!({
            "is_outgoing": false,
            "content": {"@type": "messageText"}
        });
        assert!(!message_needs_open(&text));
    }
}
