//! Automations in Flux Remote (API 0.8, ADR-045):
//!
//! - `/flows` — shows configured automations, their status (enabled / paused / disabled),
//!   per-flow toggle buttons, and the global `🛑 Stop All` / `▶ Resume All` kill switch.
//! - `Event::FlowApproval` — posts an approval card in «General» (`✓ Send`, `✎ Edit`, `✕ Decline`).
//!   Choosing `✎ Edit` waits for the owner's next message in «General» and submits the edited text.
//! - `Event::FlowApprovalResolved` — updates the Telegram card to `✓ Resolved in Flux` and clears
//!   its buttons when resolved or expired in Flux.
//! - `Event::FlowNotice` — posts engine notices (paused, resumed, failure, kill switch, digest
//!   ready). `DigestReady` notices with a `digest_id` include `Process` (`Разобрать`) and `Hide`
//!   (`Скрыть`) buttons.
//! - `Event::FlowsChanged` — refreshes the latest `/flows` message in place.

use std::collections::BTreeMap;

use flux_plugin_api::automation::{
    ApprovalAction, ApprovalItem, EngineStatus, FlowNotice, NoticeKind,
};
use serde_json::Value;

use crate::activity;
use crate::bot::Bot;
use crate::host::{Host, trf};
use crate::keys::{self, Kind};
use crate::model::LogKind;
use crate::render::{cut, escape};
use crate::telegram::{self, Button, CallbackQuery, Keyboard, Message, TgError};
use crate::transport::{Lane, Module, Purpose};

/// Maximum flows that get individual toggle buttons in `/flows` (keeps the keyboard compact).
const MAX_FLOW_BUTTONS: usize = 8;
/// Maximum draft characters shown inside an approval blockquote (well under Telegram's 4096 limit).
const MAX_DRAFT_CHARS: usize = 2800;
/// Maximum flow name characters on an inline toggle button.
const BUTTON_NAME_CHARS: usize = 24;
/// Upper bound on retained resolved approval/digest cards before pruning.
const MAX_TRACKED_CARDS: usize = 64;

#[derive(Default)]
pub struct State {
    next_key: u64,
    approvals: BTreeMap<String, ApprovalCard>,
    approval_keys: BTreeMap<u64, String>,
    editing_approval: Option<String>,
    digests: BTreeMap<String, DigestCard>,
    digest_keys: BTreeMap<u64, String>,
    flow_keys: BTreeMap<u64, String>,
    /// Most recent `/flows` status message: `(thread_id, message_id)` for live refresh.
    flows_message: Option<(i64, i64)>,
}

impl State {
    fn alloc_key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    fn prune_resolved(&mut self) {
        if self.approvals.len() > MAX_TRACKED_CARDS {
            let remove: Vec<String> = self
                .approvals
                .iter()
                .filter(|(_, card)| card.resolved)
                .take(self.approvals.len() - MAX_TRACKED_CARDS)
                .map(|(id, _)| id.clone())
                .collect();
            for id in remove {
                if let Some(card) = self.approvals.remove(&id) {
                    self.approval_keys.remove(&card.key);
                }
            }
        }
        if self.digests.len() > MAX_TRACKED_CARDS {
            let remove: Vec<String> = self
                .digests
                .iter()
                .filter(|(_, card)| card.resolved)
                .take(self.digests.len() - MAX_TRACKED_CARDS)
                .map(|(id, _)| id.clone())
                .collect();
            for id in remove {
                self.digests.remove(&id);
            }
        }
    }
}

struct ApprovalCard {
    key: u64,
    item: ApprovalItem,
    message_id: Option<i64>,
    resolved: bool,
    resolved_label: Option<String>,
}

struct DigestCard {
    title: String,
    body: String,
    message_id: Option<i64>,
    resolved: bool,
}

/// Clears all transient automation UI state when the bot is unbound.
pub fn forget(bot: &mut Bot) {
    bot.flows = State::default();
}

/// `/flows`: posts the current automation status with toggle buttons and the kill switch.
pub fn show_status(bot: &mut Bot, host: &mut dyn Host, thread: i64) {
    let Some(chat) = bot.chat() else {
        return;
    };
    let status = match host.flow_status() {
        Ok(status) => status,
        Err(err) => {
            let text = trf(host, "Automations aren't available: {0}", &[&err]);
            bot.call(
                host,
                telegram::send_message(chat, Some(thread), &escape(&text), None),
                Lane::Topic(thread),
                Purpose::none(),
            );
            return;
        }
    };
    let (html, keyboard) = render_status(&mut bot.flows, host, &status);
    let markup = (!keyboard.is_empty()).then_some(&keyboard);
    bot.call(
        host,
        telegram::send_message(chat, Some(thread), &html, markup),
        Lane::Topic(thread),
        Purpose::new(Module::Flows, format!("flows:{thread}")),
    );
}

/// Clears any pending approval-edit capture (e.g. when the user sends a `/command` instead).
pub fn cancel_edit(bot: &mut Bot) {
    bot.flows.editing_approval = None;
}

/// `Event::FlowsChanged`: refreshes the tracked `/flows` message and syncs digest cards handled in Flux.
pub fn on_flows_changed(bot: &mut Bot, host: &mut dyn Host) {
    let Some(chat) = bot.chat() else {
        return;
    };
    let Ok(status) = host.flow_status() else {
        return;
    };
    if let Some((thread, message_id)) = bot.flows.flows_message {
        let (html, keyboard) = render_status(&mut bot.flows, host, &status);
        let markup = (!keyboard.is_empty()).then_some(&keyboard);
        bot.call(
            host,
            telegram::edit_text(chat, message_id, &html, markup),
            Lane::Latest(format!("flows:{thread}")),
            Purpose::new(Module::Flows, "flows-edit"),
        );
    }
    // Sync digest cards that were processed or dismissed inside Flux.
    let live_digests: std::collections::BTreeSet<&str> =
        status.digest.iter().map(|d| d.id.as_str()).collect();
    let label = format!("✓ {}", host.tr("Handled in Flux"));
    let mut updates: Vec<(i64, String)> = Vec::new();
    let mut resolved_ids: Vec<String> = Vec::new();
    for (digest_id, card) in &mut bot.flows.digests {
        if !card.resolved && !live_digests.contains(digest_id.as_str()) {
            card.resolved = true;
            resolved_ids.push(digest_id.clone());
            if let Some(msg_id) = card.message_id {
                updates.push((
                    msg_id,
                    notice_html("📬", &card.title, &card.body, Some(&label)),
                ));
            }
        }
    }
    if !resolved_ids.is_empty() {
        bot.flows
            .digest_keys
            .retain(|_, id| !resolved_ids.iter().any(|r| r == id));
    }
    if let Some(general) = bot.store.general {
        for (msg_id, html) in updates {
            bot.call(
                host,
                telegram::edit_text(chat, msg_id, &html, None),
                Lane::Topic(general),
                Purpose::none(),
            );
        }
    }
    bot.flows.prune_resolved();
}

/// `Event::FlowApproval`: posts an approval card with Send / Edit / Decline buttons in «General».
pub fn on_approval(bot: &mut Bot, host: &mut dyn Host, item: ApprovalItem) {
    let (Some(chat), Some(general)) = (bot.chat(), bot.store.general) else {
        return;
    };
    if bot.flows.approvals.contains_key(&item.id) {
        return;
    }
    let key = bot.flows.alloc_key();
    let html = approval_html(host, &item, None);
    let keyboard = approval_keyboard(host, key, item.allow_edit);
    let approval_id = item.id.clone();
    bot.flows.approval_keys.insert(key, approval_id.clone());
    bot.flows.approvals.insert(
        approval_id.clone(),
        ApprovalCard {
            key,
            item,
            message_id: None,
            resolved: false,
            resolved_label: None,
        },
    );
    bot.call(
        host,
        telegram::send_message(chat, Some(general), &html, Some(&keyboard)),
        Lane::Topic(general),
        Purpose::new(Module::Flows, format!("approval:{approval_id}")),
    );
}

/// `Event::FlowApprovalResolved`: updates the Telegram card when resolved or expired in Flux.
pub fn on_approval_resolved(bot: &mut Bot, host: &mut dyn Host, approval_id: &str) {
    if bot.flows.editing_approval.as_deref() == Some(approval_id) {
        bot.flows.editing_approval = None;
    }
    let Some(card) = bot.flows.approvals.get_mut(approval_id) else {
        return;
    };
    if card.resolved {
        return;
    }
    let label = format!("✓ {}", host.tr("Resolved in Flux"));
    card.resolved = true;
    card.resolved_label = Some(label.clone());
    let key = card.key;
    let message_id = card.message_id;
    let html = approval_html(host, &card.item, Some(&label));
    bot.flows.approval_keys.remove(&key);
    bot.flows.prune_resolved();
    if let (Some(chat), Some(general), Some(msg_id)) = (bot.chat(), bot.store.general, message_id) {
        bot.call(
            host,
            telegram::edit_text(chat, msg_id, &html, None),
            Lane::Topic(general),
            Purpose::none(),
        );
    }
}

/// `Event::FlowNotice`: posts a workflow alert in «General» (with Digest buttons when applicable).
pub fn on_notice(bot: &mut Bot, host: &mut dyn Host, notice: FlowNotice) {
    // `Event::FlowApproval` already posts the full interactive approval card; avoid duplicate noise.
    if notice.kind == NoticeKind::ApprovalNeeded {
        return;
    }
    let (Some(chat), Some(general)) = (bot.chat(), bot.store.general) else {
        return;
    };
    let icon = match notice.kind {
        NoticeKind::Paused => "⏸",
        NoticeKind::Resumed => "▶",
        NoticeKind::ApprovalNeeded => "⏳",
        NoticeKind::DigestReady => "📬",
        NoticeKind::RunFailed => "⚠️",
        NoticeKind::KillSwitch => "🛑",
    };
    let html = notice_html(icon, &notice.title, &notice.body, None);
    if let Some(digest_id) = notice.digest_id.filter(|id| !id.trim().is_empty()) {
        let key = bot.flows.alloc_key();
        let keyboard = vec![vec![
            Button::press(
                &host.tr("Process"),
                keys::encode(Kind::Flow, key, "digest-run"),
            )
            .primary(),
            Button::press(
                &host.tr("Hide"),
                keys::encode(Kind::Flow, key, "digest-hide"),
            ),
        ]];
        bot.flows.digest_keys.insert(key, digest_id.clone());
        bot.flows.digests.insert(
            digest_id.clone(),
            DigestCard {
                title: notice.title,
                body: notice.body,
                message_id: None,
                resolved: false,
            },
        );
        bot.call(
            host,
            telegram::send_message(chat, Some(general), &html, Some(&keyboard)),
            Lane::Topic(general),
            Purpose::new(Module::Flows, format!("digest:{digest_id}")),
        );
    } else {
        bot.call(
            host,
            telegram::send_message(chat, Some(general), &html, None),
            Lane::Topic(general),
            Purpose::none(),
        );
    }
}

/// Captures the owner's edited draft reply in «General» after clicking `✎ Edit` on an approval card.
pub fn on_general_message(bot: &mut Bot, host: &mut dyn Host, message: &Message) -> bool {
    let Some(approval_id) = bot.flows.editing_approval.clone() else {
        return false;
    };
    let text = message
        .text
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_string();
    if text.is_empty() {
        return false;
    }
    bot.flows.editing_approval = None;
    let (Some(chat), Some(general)) = (bot.chat(), bot.store.general) else {
        return true;
    };
    if let Err(err) = host.resolve_approval(&approval_id, &ApprovalAction::Edit(text.clone())) {
        let note = trf(host, "Couldn't send the edited draft: {0}", &[&err]);
        bot.call(
            host,
            telegram::send_message(chat, Some(general), &escape(&note), None),
            Lane::Topic(general),
            Purpose::none(),
        );
        return true;
    }
    let label = format!("✓ {}", host.tr("Edited and sent"));
    let flow_name = bot
        .flows
        .approvals
        .get(&approval_id)
        .map(|card| card.item.flow_name.clone())
        .unwrap_or_default();
    if let Some(card) = bot.flows.approvals.get_mut(&approval_id) {
        card.item.draft_text = text;
        card.resolved = true;
        card.resolved_label = Some(label.clone());
        let key = card.key;
        let msg_id = card.message_id;
        let html = approval_html(host, &card.item, Some(&label));
        bot.flows.approval_keys.remove(&key);
        if let Some(msg_id) = msg_id {
            bot.call(
                host,
                telegram::edit_text(chat, msg_id, &html, None),
                Lane::Topic(general),
                Purpose::none(),
            );
        }
    }
    let log_title = trf(host, "Approval: «{0}»", &[&flow_name]);
    let log_outcome = host.tr("Edited and sent");
    activity::record(
        bot,
        host,
        LogKind::Decision,
        "flows",
        false,
        log_title,
        log_outcome,
    );
    let done = format!("✓ {}", host.tr("Edited and sent"));
    bot.call(
        host,
        telegram::send_message(chat, Some(general), &escape(&done), None).silent(),
        Lane::Topic(general),
        Purpose::none(),
    );
    true
}

/// Handles inline button presses (`Kind::Flow`).
pub fn on_press(bot: &mut Bot, host: &mut dyn Host, query: &CallbackQuery, key: u64, choice: &str) {
    match choice {
        "stop-all" => match host.set_kill_switch(true) {
            Ok(()) => {
                let toast = host.tr("All automations stopped");
                bot.answer_press(host, query, Some(&toast));
                activity::record(bot, host, LogKind::Command, "flows", false, "/flows", toast);
                refresh_query_status(bot, host, query);
            }
            Err(err) => bot.answer_press(host, query, Some(&err)),
        },
        "resume-all" => match host.set_kill_switch(false) {
            Ok(()) => {
                let toast = host.tr("Automations resumed");
                bot.answer_press(host, query, Some(&toast));
                activity::record(bot, host, LogKind::Command, "flows", false, "/flows", toast);
                refresh_query_status(bot, host, query);
            }
            Err(err) => bot.answer_press(host, query, Some(&err)),
        },
        "toggle" => {
            let Some(flow_id) = bot.flows.flow_keys.get(&key).cloned() else {
                let toast = host.tr("This button is old");
                bot.answer_press(host, query, Some(&toast));
                return;
            };
            let current = host
                .flow_status()
                .ok()
                .and_then(|s| s.flows.into_iter().find(|f| f.id == flow_id))
                .map(|f| f.enabled);
            let Some(enabled) = current else {
                let toast = host.tr("Flow not found");
                bot.answer_press(host, query, Some(&toast));
                return;
            };
            match host.set_flow_enabled(&flow_id, !enabled) {
                Ok(()) => {
                    let toast = if !enabled {
                        host.tr("Enabled")
                    } else {
                        host.tr("Paused")
                    };
                    bot.answer_press(host, query, Some(&toast));
                    refresh_query_status(bot, host, query);
                }
                Err(err) => bot.answer_press(host, query, Some(&err)),
            }
        }
        "ok" => resolve_approval_press(bot, host, query, key, true),
        "no" => resolve_approval_press(bot, host, query, key, false),
        "edit" => {
            let Some(approval_id) = bot.flows.approval_keys.get(&key).cloned() else {
                let toast = host.tr("Already resolved");
                bot.answer_press(host, query, Some(&toast));
                return;
            };
            let Some(card) = bot.flows.approvals.get(&approval_id) else {
                let toast = host.tr("Already resolved");
                bot.answer_press(host, query, Some(&toast));
                return;
            };
            if card.resolved || !card.item.allow_edit {
                let toast = host.tr("Already resolved");
                bot.answer_press(host, query, Some(&toast));
                return;
            }
            bot.flows.editing_approval = Some(approval_id);
            bot.answer_press(host, query, None);
            if let (Some(chat), Some(general)) = (bot.chat(), bot.store.general) {
                let prompt = host.tr("Write the edited text in one message.");
                let keyboard = vec![vec![Button::press(
                    &host.tr("Cancel"),
                    keys::encode(Kind::Flow, 0, "cancel-edit"),
                )]];
                bot.call(
                    host,
                    telegram::send_message(chat, Some(general), &escape(&prompt), Some(&keyboard)),
                    Lane::Topic(general),
                    Purpose::none(),
                );
            }
        }
        "cancel-edit" => {
            bot.flows.editing_approval = None;
            let text = host.tr("Edit cancelled.");
            bot.answer_press(host, query, Some(&text));
            edit_query(bot, host, query, &format!("<i>{}</i>", escape(&text)), None);
        }
        "digest-run" => resolve_digest_press(bot, host, query, key, true),
        "digest-hide" => resolve_digest_press(bot, host, query, key, false),
        _ => bot.answer_press(host, query, None),
    }
}

/// Telegram answers to calls initiated by this module.
pub fn on_answer(bot: &mut Bot, host: &mut dyn Host, tag: &str, result: Result<Value, TgError>) {
    let Ok(message) = result.and_then(telegram::result::<Message>) else {
        return;
    };
    if let Some(rest) = tag.strip_prefix("flows:") {
        if let Ok(thread) = rest.parse::<i64>() {
            bot.flows.flows_message = Some((thread, message.message_id));
        }
    } else if let Some(approval_id) = tag.strip_prefix("approval:") {
        if let Some(card) = bot.flows.approvals.get_mut(approval_id) {
            card.message_id = Some(message.message_id);
            if card.resolved {
                let label = card
                    .resolved_label
                    .clone()
                    .unwrap_or_else(|| format!("✓ {}", host.tr("Resolved in Flux")));
                let html = approval_html(host, &card.item, Some(&label));
                if let (Some(chat), Some(general)) = (bot.chat(), bot.store.general) {
                    bot.call(
                        host,
                        telegram::edit_text(chat, message.message_id, &html, None),
                        Lane::Topic(general),
                        Purpose::none(),
                    );
                }
            }
        }
    } else if let Some(digest_id) = tag.strip_prefix("digest:")
        && let Some(card) = bot.flows.digests.get_mut(digest_id)
    {
        card.message_id = Some(message.message_id);
    }
}

fn resolve_approval_press(
    bot: &mut Bot,
    host: &mut dyn Host,
    query: &CallbackQuery,
    key: u64,
    approve: bool,
) {
    let Some(approval_id) = bot.flows.approval_keys.get(&key).cloned() else {
        let toast = host.tr("Already resolved");
        bot.answer_press(host, query, Some(&toast));
        return;
    };
    if bot.flows.editing_approval.as_deref() == Some(approval_id.as_str()) {
        bot.flows.editing_approval = None;
    }
    let action = if approve {
        ApprovalAction::Approve
    } else {
        ApprovalAction::Reject
    };
    if let Err(err) = host.resolve_approval(&approval_id, &action) {
        bot.answer_press(host, query, Some(&err));
        return;
    }
    let label = if approve {
        format!("✓ {}", host.tr("Sent"))
    } else {
        format!("✕ {}", host.tr("Declined"))
    };
    bot.answer_press(host, query, Some(&label));
    bot.flows.approval_keys.remove(&key);
    let flow_name = bot
        .flows
        .approvals
        .get(&approval_id)
        .map(|card| card.item.flow_name.clone())
        .unwrap_or_default();
    let html = if let Some(card) = bot.flows.approvals.get_mut(&approval_id) {
        card.resolved = true;
        card.resolved_label = Some(label.clone());
        approval_html(host, &card.item, Some(&label))
    } else {
        escape(&label)
    };
    let outcome = if approve {
        host.tr("Sent")
    } else {
        host.tr("Declined")
    };
    let log_title = trf(host, "Approval: «{0}»", &[&flow_name]);
    activity::record(
        bot,
        host,
        LogKind::Decision,
        "flows",
        false,
        log_title,
        outcome,
    );
    edit_query(bot, host, query, &html, None);
}

fn resolve_digest_press(
    bot: &mut Bot,
    host: &mut dyn Host,
    query: &CallbackQuery,
    key: u64,
    process: bool,
) {
    let Some(digest_id) = bot.flows.digest_keys.get(&key).cloned() else {
        let toast = host.tr("This button is old");
        bot.answer_press(host, query, Some(&toast));
        return;
    };
    // Verify the digest entry still exists in Flux before posting (calls are post-only).
    if let Ok(status) = host.flow_status()
        && !status.digest.iter().any(|d| d.id == digest_id)
    {
        let label = format!("✓ {}", host.tr("Handled in Flux"));
        bot.answer_press(host, query, Some(&label));
        bot.flows.digest_keys.remove(&key);
        let html = if let Some(card) = bot.flows.digests.get_mut(&digest_id) {
            card.resolved = true;
            notice_html("📬", &card.title, &card.body, Some(&label))
        } else {
            escape(&label)
        };
        bot.flows.prune_resolved();
        edit_query(bot, host, query, &html, None);
        return;
    }
    let result = if process {
        host.process_digest(&digest_id)
    } else {
        host.dismiss_digest(&digest_id)
    };
    if let Err(err) = result {
        bot.answer_press(host, query, Some(&err));
        return;
    }
    let label = if process {
        format!("▶ {}", host.tr("Processing…"))
    } else {
        host.tr("Hidden")
    };
    bot.answer_press(host, query, Some(&label));
    bot.flows.digest_keys.remove(&key);
    let digest_title = bot
        .flows
        .digests
        .get(&digest_id)
        .map(|card| card.title.clone())
        .unwrap_or_default();
    let html = if let Some(card) = bot.flows.digests.get_mut(&digest_id) {
        card.resolved = true;
        notice_html("📬", &card.title, &card.body, Some(&label))
    } else {
        escape(&label)
    };
    let outcome = if process {
        host.tr("Processed")
    } else {
        host.tr("Hidden")
    };
    let log_title = trf(host, "Digest: «{0}»", &[&digest_title]);
    activity::record(
        bot,
        host,
        LogKind::Decision,
        "flows",
        false,
        log_title,
        outcome,
    );
    edit_query(bot, host, query, &html, None);
}

fn refresh_query_status(bot: &mut Bot, host: &mut dyn Host, query: &CallbackQuery) {
    let Ok(status) = host.flow_status() else {
        return;
    };
    let (html, keyboard) = render_status(&mut bot.flows, host, &status);
    let markup = (!keyboard.is_empty()).then_some(&keyboard);
    edit_query(bot, host, query, &html, markup);
}

fn edit_query(
    bot: &mut Bot,
    host: &mut dyn Host,
    query: &CallbackQuery,
    html: &str,
    keyboard: Option<&Keyboard>,
) {
    let (Some(chat), Some(message)) = (bot.chat(), &query.message) else {
        return;
    };
    let thread = message.thread().unwrap_or(0);
    bot.call(
        host,
        telegram::edit_text(chat, message.message_id, html, keyboard),
        Lane::Topic(thread),
        Purpose::none(),
    );
}

fn render_status(state: &mut State, host: &dyn Host, status: &EngineStatus) -> (String, Keyboard) {
    let mut lines = vec![format!("<b>{}</b>", escape(&host.tr("Automations")))];
    if status.kill_switch {
        lines.push(format!(
            "🛑 <b>{}</b>",
            escape(&host.tr("All automations stopped"))
        ));
    }
    if status.flows.is_empty() {
        lines.push(escape(&host.tr("No automations configured in Flux yet.")));
    } else {
        lines.push(String::new());
        for flow in &status.flows {
            let dot = if status.kill_switch || !flow.enabled {
                "⚪"
            } else if flow.paused {
                "⏸"
            } else {
                "🟢"
            };
            let mut details = Vec::new();
            if flow.paused {
                if let Some(reason) = flow.pause_reason.as_deref().filter(|r| !r.is_empty()) {
                    details.push(reason.to_string());
                } else {
                    details.push(host.tr("paused"));
                }
            } else if flow.enabled {
                details.push(host.tr("active"));
            } else {
                details.push(host.tr("off"));
            }
            if flow.active_runs > 0 {
                details.push(trf(host, "runs: {0}", &[&flow.active_runs]));
            }
            if flow.pending_approvals > 0 {
                details.push(trf(host, "approvals: {0}", &[&flow.pending_approvals]));
            }
            if flow.digest_count > 0 {
                details.push(trf(host, "digest: {0}", &[&flow.digest_count]));
            }
            lines.push(format!(
                "{dot} <b>{}</b> — {}",
                escape(&flow.name),
                escape(&details.join(" · "))
            ));
        }
    }
    if !status.pending_approvals.is_empty() {
        lines.push(String::new());
        let pending = trf(
            host,
            "Pending approvals: {0}",
            &[&status.pending_approvals.len()],
        );
        lines.push(format!("⏳ {}", escape(&pending)));
    }
    if !status.digest.is_empty() {
        let count = trf(host, "While Flux was closed: {0}", &[&status.digest.len()]);
        lines.push(format!("📬 {}", escape(&count)));
    }

    state.flow_keys.clear();
    let mut rows = Keyboard::new();
    for flow in status.flows.iter().take(MAX_FLOW_BUTTONS) {
        let key = state.alloc_key();
        state.flow_keys.insert(key, flow.id.clone());
        let label = if flow.enabled {
            format!("⏸ {}", cut(&flow.name, BUTTON_NAME_CHARS))
        } else {
            format!("▶ {}", cut(&flow.name, BUTTON_NAME_CHARS))
        };
        rows.push(vec![Button::press(
            &label,
            keys::encode(Kind::Flow, key, "toggle"),
        )]);
    }
    if !status.flows.is_empty() || status.kill_switch {
        let kill_button = if status.kill_switch {
            Button::press(
                &format!("▶ {}", host.tr("Resume All")),
                keys::encode(Kind::Flow, 0, "resume-all"),
            )
            .green()
        } else {
            Button::press(
                &format!("🛑 {}", host.tr("Stop All")),
                keys::encode(Kind::Flow, 0, "stop-all"),
            )
            .red()
        };
        rows.push(vec![kill_button]);
    }
    (lines.join("\n"), rows)
}

fn approval_html(host: &dyn Host, item: &ApprovalItem, resolved: Option<&str>) -> String {
    let mut lines = vec![format!("<b>{}</b>", escape(&item.title))];
    let subtitle = match item.target.as_deref().filter(|t| !t.is_empty()) {
        Some(target) => format!("{} · {target}", item.flow_name),
        None => item.flow_name.clone(),
    };
    lines.push(format!("<i>{}</i>", escape(&subtitle)));
    if item.tainted {
        lines.push(format!(
            "⚠️ {}",
            escape(&host.tr("Contains external text — review carefully before sending."))
        ));
    }
    if !item.draft_text.trim().is_empty() {
        let draft = cut(&item.draft_text, MAX_DRAFT_CHARS);
        lines.push(format!("<blockquote>{}</blockquote>", escape(&draft)));
    }
    if let Some(status) = resolved {
        lines.push(format!("<i>{}</i>", escape(status)));
    }
    lines.join("\n")
}

fn approval_keyboard(host: &dyn Host, key: u64, allow_edit: bool) -> Keyboard {
    let mut row = vec![
        Button::press(
            &format!("✓ {}", host.tr("Send")),
            keys::encode(Kind::Flow, key, "ok"),
        )
        .green(),
    ];
    if allow_edit {
        row.push(Button::press(
            &format!("✎ {}", host.tr("Edit")),
            keys::encode(Kind::Flow, key, "edit"),
        ));
    }
    row.push(
        Button::press(
            &format!("✕ {}", host.tr("Decline")),
            keys::encode(Kind::Flow, key, "no"),
        )
        .red(),
    );
    vec![row]
}

fn notice_html(icon: &str, title: &str, body: &str, status: Option<&str>) -> String {
    let mut lines = vec![format!("{icon} <b>{}</b>", escape(title))];
    if !body.trim().is_empty() {
        lines.push(escape(body.trim()));
    }
    if let Some(status) = status {
        lines.push(format!("<i>{}</i>", escape(status)));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use flux_plugin_api::automation::{
        ApprovalItem, EngineStatus, FlowInfo, FlowNotice, NoticeKind,
    };

    use crate::bot::ClaudeEvent;
    use crate::testing::{FakeHost, bound_bot, press, settle, user_message};

    fn sample_flow(id: &str, name: &str, enabled: bool) -> FlowInfo {
        FlowInfo {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            enabled,
            paused: false,
            pause_reason: None,
            active_runs: 0,
            pending_approvals: 0,
            digest_count: 0,
        }
    }

    fn sample_approval(id: &str) -> ApprovalItem {
        ApprovalItem {
            id: id.into(),
            flow_id: "tg-reply".into(),
            flow_name: "Telegram Responder".into(),
            run_id: "run-1".into(),
            title: "Reply in Team Chat".into(),
            target: Some("demo:1001".into()),
            draft_text: "Deploy is on track for 17:00.".into(),
            allow_edit: true,
            tainted: true,
            created_at_unix: 1_700_000_000,
            expires_at_unix: None,
        }
    }

    #[test]
    fn flows_command_toggles_and_triggers_kill_switch() {
        let mut host = FakeHost::default();
        host.flow_status = EngineStatus {
            kill_switch: false,
            flows: vec![sample_flow("tg-reply", "Telegram Responder", true)],
            pending_approvals: Vec::new(),
            digest: Vec::new(),
        };
        let mut bot = bound_bot(&mut host);
        let general = bot.store.general.unwrap();

        bot.on_update(&mut host, user_message(1, Some(general), "/flows"));
        settle(&mut bot, &mut host);

        let (_, sent) = host.last_call("sendMessage").unwrap();
        assert!(
            sent["text"]
                .as_str()
                .unwrap()
                .contains("Telegram Responder")
        );
        let rows = sent["reply_markup"]["inline_keyboard"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let toggle_data = rows[0][0]["callback_data"].as_str().unwrap().to_string();
        let stop_data = rows[1][0]["callback_data"].as_str().unwrap().to_string();
        assert!(stop_data.ends_with(":stop-all"));

        // Press toggle button -> disables flow.
        bot.on_update(&mut host, press(2, 601, general, &toggle_data));
        settle(&mut bot, &mut host);
        assert!(host.flows.iter().any(|l| l == "enable tg-reply false"));

        // Press Stop All -> activates kill switch.
        bot.on_update(&mut host, press(3, 601, general, &stop_data));
        settle(&mut bot, &mut host);
        assert!(host.flows.iter().any(|l| l == "kill true"));
        let (_, edited) = host.last_call("editMessageText").unwrap();
        assert!(
            edited["text"]
                .as_str()
                .unwrap()
                .contains("All automations stopped")
        );
    }

    #[test]
    fn approval_card_supports_approve_edit_and_flux_sync() {
        let mut host = FakeHost::default();
        let mut bot = bound_bot(&mut host);
        let general = bot.store.general.unwrap();

        // 1. Approval posted with taint warning and 3 buttons, then approved.
        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowApproval(sample_approval("appr-1")),
        );
        settle(&mut bot, &mut host);
        let (_, sent) = host.last_call("sendMessage").unwrap();
        let text = sent["text"].as_str().unwrap();
        assert!(text.contains("Reply in Team Chat"));
        assert!(text.contains("external text"));
        assert!(text.contains("Deploy is on track"));
        let buttons = sent["reply_markup"]["inline_keyboard"][0]
            .as_array()
            .unwrap();
        assert_eq!(buttons.len(), 3);
        let ok_data = buttons[0]["callback_data"].as_str().unwrap().to_string();

        bot.on_update(&mut host, press(10, 701, general, &ok_data));
        settle(&mut bot, &mut host);
        assert!(host.flows.iter().any(|l| l == "resolve appr-1 approve"));

        // 2. Edit flow: click Edit, then send replacement text in General.
        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowApproval(sample_approval("appr-2")),
        );
        settle(&mut bot, &mut host);
        let (_, sent2) = host.last_call("sendMessage").unwrap();
        let edit_data = sent2["reply_markup"]["inline_keyboard"][0][1]["callback_data"]
            .as_str()
            .unwrap()
            .to_string();
        bot.on_update(&mut host, press(11, 702, general, &edit_data));
        settle(&mut bot, &mut host);
        bot.on_update(
            &mut host,
            user_message(12, Some(general), "Deploy moved to 18:00."),
        );
        settle(&mut bot, &mut host);
        assert!(
            host.flows
                .iter()
                .any(|l| l == "resolve appr-2 edit:Deploy moved to 18:00.")
        );

        // 3. Resolved in Flux -> Telegram card is updated and buttons are cleared.
        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowApproval(sample_approval("appr-3")),
        );
        settle(&mut bot, &mut host);
        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowApprovalResolved("appr-3".into()),
        );
        settle(&mut bot, &mut host);
        let (_, edited) = host.last_call("editMessageText").unwrap();
        assert!(
            edited["text"]
                .as_str()
                .unwrap()
                .contains("Resolved in Flux")
        );
        assert!(edited.get("reply_markup").is_none());
    }

    #[test]
    fn digest_notice_offers_process_and_hide_buttons() {
        let mut host = FakeHost::default();
        host.flow_status
            .digest
            .push(flux_plugin_api::automation::DigestItem {
                id: "dig-42".into(),
                flow_id: "tg-reply".into(),
                flow_name: "Telegram Responder".into(),
                label: "Team Chat".into(),
                reason: "While Flux was closed".into(),
                count: 1,
                added_at_unix: 1_700_000_000,
            });
        let mut bot = bound_bot(&mut host);
        let general = bot.store.general.unwrap();

        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowNotice(FlowNotice {
                kind: NoticeKind::DigestReady,
                flow_id: Some("tg-reply".into()),
                title: "While Flux was closed".into(),
                body: "Team Chat was added to the digest.".into(),
                digest_id: Some("dig-42".into()),
            }),
        );
        settle(&mut bot, &mut host);
        let (_, sent) = host.last_call("sendMessage").unwrap();
        let buttons = sent["reply_markup"]["inline_keyboard"][0]
            .as_array()
            .unwrap();
        assert_eq!(buttons.len(), 2);
        let run_data = buttons[0]["callback_data"].as_str().unwrap().to_string();
        assert!(run_data.ends_with(":digest-run"));

        bot.on_update(&mut host, press(20, 801, general, &run_data));
        settle(&mut bot, &mut host);
        assert!(host.flows.iter().any(|l| l == "digest-process dig-42"));

        // Digest handled inside Flux syncs card on FlowsChanged and clears buttons.
        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowNotice(FlowNotice {
                kind: NoticeKind::DigestReady,
                flow_id: Some("tg-reply".into()),
                title: "While Flux was closed".into(),
                body: "Other Chat".into(),
                digest_id: Some("dig-99".into()),
            }),
        );
        settle(&mut bot, &mut host);
        host.flow_status.digest.clear();
        bot.on_claude(&mut host, ClaudeEvent::FlowsChanged);
        settle(&mut bot, &mut host);
        let (_, edited) = host.last_call("editMessageText").unwrap();
        assert!(edited["text"].as_str().unwrap().contains("Handled in Flux"));
        assert!(edited.get("reply_markup").is_none());
    }

    #[test]
    fn edit_capture_can_be_cancelled() {
        let mut host = FakeHost::default();
        let mut bot = bound_bot(&mut host);
        let general = bot.store.general.unwrap();

        bot.on_claude(
            &mut host,
            ClaudeEvent::FlowApproval(sample_approval("appr-cancel")),
        );
        settle(&mut bot, &mut host);
        let (_, sent) = host.last_call("sendMessage").unwrap();
        let edit_data = sent["reply_markup"]["inline_keyboard"][0][1]["callback_data"]
            .as_str()
            .unwrap()
            .to_string();
        bot.on_update(&mut host, press(30, 810, general, &edit_data));
        settle(&mut bot, &mut host);
        let (_, prompt) = host.last_call("sendMessage").unwrap();
        let cancel_data = prompt["reply_markup"]["inline_keyboard"][0][0]["callback_data"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(cancel_data.ends_with(":cancel-edit"));

        bot.on_update(&mut host, press(31, 811, general, &cancel_data));
        settle(&mut bot, &mut host);
        bot.on_update(
            &mut host,
            user_message(32, Some(general), "Random note after cancel"),
        );
        settle(&mut bot, &mut host);
        assert!(
            !host
                .flows
                .iter()
                .any(|l| l.starts_with("resolve appr-cancel"))
        );
    }
}
