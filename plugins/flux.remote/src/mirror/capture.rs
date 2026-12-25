//! Captures completed Telegram API calls made by the bot into the in-memory chat mirror.

use serde_json::Value;

use crate::bot::Bot;
use crate::host::{Host, trf};
use crate::model::{MirrorButton, MirrorFormat, MirrorMessage, ToWindow};
use crate::telegram::{Call, TgError};

use super::{STOP_DATA, broadcast_topics};

/// Captures completed Telegram API calls made by the bot so the mirror reflects the real chat.
pub fn on_tg_call(bot: &mut Bot, host: &mut dyn Host, call: Call, result: Result<Value, TgError>) {
    match call.method {
        "sendMessage" => {
            let Ok(value) = result else { return };
            let Some(msg_id) = value.get("message_id").and_then(Value::as_i64) else {
                return;
            };
            let thread = value
                .get("message_thread_id")
                .and_then(Value::as_i64)
                .or_else(|| call.params.get("message_thread_id").and_then(Value::as_i64))
                .or(bot.store.general);
            let Some(thread) = thread else { return };
            let text = call
                .params
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let date = value
                .get("date")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| (host.now_ms() / 1000) as i64);
            let keyboard = parse_keyboard(&call.params);
            upsert_bot_message(
                bot,
                host,
                thread,
                msg_id,
                date,
                text,
                MirrorFormat::Html,
                keyboard,
            );
        }
        "sendRichMessage" => {
            let Ok(value) = result else { return };
            let Some(msg_id) = value.get("message_id").and_then(Value::as_i64) else {
                return;
            };
            let thread = value
                .get("message_thread_id")
                .and_then(Value::as_i64)
                .or_else(|| call.params.get("message_thread_id").and_then(Value::as_i64))
                .or(bot.store.general);
            let Some(thread) = thread else { return };
            let text = call
                .params
                .get("rich_message")
                .and_then(|rm| rm.get("markdown"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let date = value
                .get("date")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| (host.now_ms() / 1000) as i64);
            let keyboard = parse_keyboard(&call.params);
            upsert_bot_message(
                bot,
                host,
                thread,
                msg_id,
                date,
                text,
                MirrorFormat::Markdown,
                keyboard,
            );
        }
        "sendPhoto" | "sendDocument" | "sendMediaGroup" => {
            let Ok(value) = result else { return };
            let thread = call
                .params
                .get("message_thread_id")
                .and_then(Value::as_i64)
                .or(bot.store.general);
            let Some(thread) = thread else { return };
            let msg_obj = value
                .as_array()
                .and_then(|arr| arr.first())
                .unwrap_or(&value);
            let Some(msg_id) = msg_obj.get("message_id").and_then(Value::as_i64) else {
                return;
            };
            let date = msg_obj
                .get("date")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| (host.now_ms() / 1000) as i64);
            let caption = call
                .params
                .get("caption")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let label = match call.method {
                "sendDocument" => {
                    let name = call
                        .uploads
                        .first()
                        .map(|u| u.name.as_str())
                        .unwrap_or("document");
                    let prefix = trf(host, "File: {0}", &[&name]);
                    if caption.is_empty() {
                        format!("[{prefix}]")
                    } else {
                        format!("[{prefix}]\n{caption}")
                    }
                }
                _ => {
                    let count = call.uploads.len().max(1);
                    let prefix = if count > 1 {
                        trf(host, "Photos: {0}", &[&count])
                    } else {
                        host.tr("Photo")
                    };
                    if caption.is_empty() {
                        format!("[{prefix}]")
                    } else {
                        format!("[{prefix}]\n{caption}")
                    }
                }
            };
            upsert_bot_message(
                bot,
                host,
                thread,
                msg_id,
                date,
                label,
                MirrorFormat::Plain,
                parse_keyboard(&call.params),
            );
        }
        "sendMessageDraft" => {
            if result.is_err() {
                return;
            }
            let Some(thread) = call.params.get("message_thread_id").and_then(Value::as_i64) else {
                return;
            };
            let Some(draft_id) = call.params.get("draft_id").and_then(Value::as_i64) else {
                return;
            };
            if bot.mirror.ended_drafts.contains(&draft_id)
                || !bot.conversation.has_live_draft(draft_id)
            {
                return;
            }
            let text = call
                .params
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let can_stop = call
                .params
                .get("can_stop")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            update_draft(bot, host, thread, draft_id, text, can_stop);
        }
        "editMessageText" => {
            let not_modified = matches!(&result, Err(err) if err.not_modified());
            if result.is_err() && !not_modified {
                return;
            }
            let Some(msg_id) = call.params.get("message_id").and_then(Value::as_i64) else {
                return;
            };
            let text = call
                .params
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let keyboard = parse_keyboard(&call.params);
            let target_id = format!("tg:{msg_id}");
            let found_thread = bot.mirror.topics.iter().find_map(|(&thread, buf)| {
                buf.messages
                    .iter()
                    .any(|m| m.id == target_id)
                    .then_some(thread)
            });
            let thread = found_thread.or_else(|| {
                result
                    .ok()
                    .and_then(|v| v.get("message_thread_id").and_then(Value::as_i64))
                    .or_else(|| {
                        (bot.store.status_message == Some(msg_id))
                            .then_some(bot.store.general)
                            .flatten()
                    })
            });
            let Some(thread) = thread else { return };
            let date = (host.now_ms() / 1000) as i64;
            if let Some(existing) = bot
                .mirror
                .topics
                .get_mut(&thread)
                .and_then(|buf| buf.messages.iter_mut().find(|m| m.id == target_id))
            {
                existing.text = text;
                existing.format = MirrorFormat::Html;
                existing.keyboard = keyboard;
                let updated = existing.clone();
                host.broadcast(&ToWindow::TopicMessages {
                    thread,
                    upsert: vec![updated],
                    remove: Vec::new(),
                    clear: false,
                });
            } else {
                let order = bot.mirror.next_order();
                let msg = MirrorMessage {
                    id: target_id,
                    tg_message_id: Some(msg_id),
                    order,
                    date,
                    outgoing: false,
                    text,
                    format: MirrorFormat::Html,
                    keyboard,
                    is_draft: false,
                };
                let (upserted, removed) = bot.mirror.topics.entry(thread).or_default().upsert(msg);
                host.broadcast(&ToWindow::TopicMessages {
                    thread,
                    upsert: vec![upserted],
                    remove: removed,
                    clear: false,
                });
            }
        }
        "editMessageReplyMarkup" => {
            if result.is_err() {
                return;
            }
            let Some(msg_id) = call.params.get("message_id").and_then(Value::as_i64) else {
                return;
            };
            let keyboard = parse_keyboard(&call.params);
            let target_id = format!("tg:{msg_id}");
            for (&thread, buf) in &mut bot.mirror.topics {
                if let Some(existing) = buf.messages.iter_mut().find(|m| m.id == target_id) {
                    existing.keyboard = keyboard;
                    let updated = existing.clone();
                    host.broadcast(&ToWindow::TopicMessages {
                        thread,
                        upsert: vec![updated],
                        remove: Vec::new(),
                        clear: false,
                    });
                    break;
                }
            }
        }
        "deleteMessage" => {
            if result.is_err() {
                return;
            }
            let Some(msg_id) = call.params.get("message_id").and_then(Value::as_i64) else {
                return;
            };
            let target_id = format!("tg:{msg_id}");
            for (&thread, buf) in &mut bot.mirror.topics {
                if buf.remove_by_id(&target_id) {
                    host.broadcast(&ToWindow::TopicMessages {
                        thread,
                        upsert: Vec::new(),
                        remove: vec![target_id],
                        clear: false,
                    });
                    break;
                }
            }
        }
        "createForumTopic" => {
            let Ok(value) = result else { return };
            let Some(thread) = value.get("message_thread_id").and_then(Value::as_i64) else {
                return;
            };
            let name = value
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| call.params.get("name").and_then(Value::as_str))
                .unwrap_or_default()
                .to_string();
            if Some(thread) != bot.store.general {
                bot.mirror.extra_topics.insert(thread, name);
            }
            broadcast_topics(bot, host);
        }
        "editForumTopic" => {
            if result.is_err() {
                return;
            }
            if let (Some(thread), Some(name)) = (
                call.params.get("message_thread_id").and_then(Value::as_i64),
                call.params.get("name").and_then(Value::as_str),
            ) {
                if let Some(slot) = bot.mirror.extra_topics.get_mut(&thread) {
                    *slot = name.to_string();
                }
                broadcast_topics(bot, host);
            }
        }
        "deleteForumTopic" => {
            if result.is_err() {
                return;
            }
            if let Some(thread) = call.params.get("message_thread_id").and_then(Value::as_i64) {
                bot.mirror.topics.remove(&thread);
                bot.mirror.extra_topics.remove(&thread);
                bot.mirror.unread.remove(&thread);
                bot.mirror.active_drafts.remove(&thread);
                broadcast_topics(bot, host);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn upsert_bot_message(
    bot: &mut Bot,
    host: &mut dyn Host,
    thread: i64,
    msg_id: i64,
    date: i64,
    text: String,
    format: MirrorFormat,
    keyboard: Vec<Vec<MirrorButton>>,
) {
    let mut remove = Vec::new();
    // Any final bot message ends live drafts in the topic, matching Telegram.
    if let Some(draft_id) = bot.mirror.active_drafts.remove(&thread) {
        bot.mirror.ended_drafts.insert(draft_id);
        let draft_key = format!("draft:{draft_id}");
        if bot
            .mirror
            .topics
            .get_mut(&thread)
            .is_some_and(|buf| buf.remove_by_id(&draft_key))
        {
            remove.push(draft_key);
        }
    }
    let msg_key = format!("tg:{msg_id}");
    let existed = bot
        .mirror
        .topics
        .get(&thread)
        .is_some_and(|buf| buf.messages.iter().any(|m| m.id == msg_key));
    let order = bot.mirror.next_order();
    let msg = MirrorMessage {
        id: msg_key,
        tg_message_id: Some(msg_id),
        order,
        date,
        outgoing: false,
        text,
        format,
        keyboard,
        is_draft: false,
    };
    let (upserted, trimmed) = bot.mirror.topics.entry(thread).or_default().upsert(msg);
    remove.extend(trimmed);
    host.broadcast(&ToWindow::TopicMessages {
        thread,
        upsert: vec![upserted],
        remove,
        clear: false,
    });
    if !existed
        && !bot.mirror.local_origin
        && !bot.mirror.is_active_topic(thread, bot.store.general)
    {
        *bot.mirror.unread.entry(thread).or_default() += 1;
        broadcast_topics(bot, host);
    }
}

fn update_draft(
    bot: &mut Bot,
    host: &mut dyn Host,
    thread: i64,
    draft_id: i64,
    text: &str,
    can_stop: bool,
) {
    let mut remove = Vec::new();
    if let Some(prev) = bot.mirror.active_drafts.insert(thread, draft_id)
        && prev != draft_id
    {
        let prev_key = format!("draft:{prev}");
        if bot
            .mirror
            .topics
            .get_mut(&thread)
            .is_some_and(|buf| buf.remove_by_id(&prev_key))
        {
            remove.push(prev_key);
        }
    }
    let shown = if text.trim().is_empty() {
        format!("⏳ {}", host.tr("Thinking…"))
    } else {
        text.to_string()
    };
    let keyboard = if can_stop {
        vec![vec![MirrorButton {
            text: format!("⏹ {}", host.tr("Stop")),
            data: Some(STOP_DATA.into()),
            url: None,
        }]]
    } else {
        Vec::new()
    };
    let order = bot.mirror.next_order();
    let msg = MirrorMessage {
        id: format!("draft:{draft_id}"),
        tg_message_id: None,
        order,
        date: (host.now_ms() / 1000) as i64,
        outgoing: false,
        text: shown,
        format: MirrorFormat::Html,
        keyboard,
        is_draft: true,
    };
    let (upserted, trimmed) = bot.mirror.topics.entry(thread).or_default().upsert(msg);
    remove.extend(trimmed);
    host.broadcast(&ToWindow::TopicMessages {
        thread,
        upsert: vec![upserted],
        remove,
        clear: false,
    });
}

fn parse_keyboard(params: &Value) -> Vec<Vec<MirrorButton>> {
    let Some(rows) = params
        .get("reply_markup")
        .and_then(|rm| rm.get("inline_keyboard"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(Value::as_array)
        .map(|row| {
            row.iter()
                .filter_map(|btn| {
                    let text = btn.get("text")?.as_str()?.to_string();
                    let data = btn
                        .get("callback_data")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let url = btn.get("url").and_then(Value::as_str).map(str::to_string);
                    Some(MirrorButton { text, data, url })
                })
                .collect::<Vec<_>>()
        })
        .filter(|row| !row.is_empty())
        .collect()
}
