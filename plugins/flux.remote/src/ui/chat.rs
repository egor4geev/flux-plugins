//! Right-hand mirror chat pane of the Flux Remote large window (`remote`, `remote-setup`,
//! `st-pl-bot-busy`), plus HTML/Markdown-to-Conversation conversion and `/` command suggestions.

use flux_plugin_api::conversation::{
    self as chat, Delivery, KeyboardKind, Message, Part, RichSpan, Suggestion, keyboard_button,
    rich,
};
use flux_plugin_api::tr;
use flux_plugin_api::view::*;

use crate::commands::COMMANDS;
use crate::model::{Connection, MirrorFormat, MirrorMessage};
use crate::ui::SIDE_WIDTH;
use crate::window::Window;

/// Element id of the embedded Conversation widget.
pub const CHAT_ID: &str = "bot-chat";
/// Maximum visible characters on a topic chip before truncating with `…`.
const TOPIC_CHIP_CHARS: usize = 18;

/// Renders the right-hand pane: live chat mirror when bound, empty placeholder otherwise.
pub fn side(state: &Window) -> Element {
    if !state.is_bound() {
        return pane(
            "side",
            SIDE_WIDTH,
            [middle(
                "side-empty",
                240,
                [
                    title("side-title", &tr("Chat with the bot")),
                    note(
                        "side-note",
                        &tr("Appears here once the bot is connected and linked."),
                    ),
                ],
            )
            .icon("phone")],
        );
    }

    let bot_name = if state.bot_title.trim().is_empty() {
        "Flux Remote"
    } else {
        state.bot_title.trim()
    };
    let subtitle = match &state.connection {
        Connection::Ready { .. } => tr("bot"),
        Connection::Conflict { .. } => tr("bot is busy"),
        Connection::Offline { .. } => tr("no connection"),
        _ => tr("not connected"),
    };
    let avatar = AvatarSpec::initials(&initials(bot_name), 1);
    let head = bar(
        "chat-head",
        [header("bot-header", bot_name)
            .avatar(avatar)
            .subtitle([span(&subtitle).tone(Tone::Muted)])
            .into()],
    );

    let active = state.effective_thread();
    let topic_buttons = state.topics.iter().map(|topic| {
        let short = truncate_chars(&topic.title, TOPIC_CHIP_CHARS);
        let mut btn = button(&format!("topic:{}", topic.thread), &short).tooltip(&topic.title);
        if topic.is_general {
            btn = btn.icon("hash");
        }
        if active == Some(topic.thread) {
            btn = btn.primary();
        }
        if topic.unread > 0 {
            btn = btn.badge(&topic.unread.to_string());
        }
        btn
    });
    let topics_bar = bar("topics-bar", [chips("topics", topic_buttons)]);

    let spec = if state.connection.is_ready() {
        let composer = chat::composer(&tr("Message"))
            .formatting()
            .triggers(["/"])
            .action("slash", "/", None);
        chat::spec()
            .composer(composer)
            .empty_text(&tr("No messages yet"))
    } else {
        chat::spec()
            .field_note(&tr("No connection"))
            .empty_text(&tr("No messages yet"))
    };

    pane(
        "side",
        SIDE_WIDTH,
        [head, topics_bar, conversation(CHAT_ID, spec)],
    )
}

/// Builds `/` command autocomplete suggestions for the conversation composer.
pub fn command_suggestions(query: &str) -> Vec<Suggestion> {
    command_suggestions_with(query, tr)
}

fn command_suggestions_with(query: &str, translate: impl Fn(&str) -> String) -> Vec<Suggestion> {
    let q = query.trim().to_ascii_lowercase();
    COMMANDS
        .iter()
        .filter(|(name, _, _)| q.is_empty() || name.starts_with(&q))
        .map(|(name, _, about)| {
            let insert = if *name == "rename" {
                format!("/{name} ")
            } else {
                format!("/{name}")
            };
            Suggestion::new(name, &format!("/{name}"), &insert).detail(&translate(about))
        })
        .collect()
}

/// Converts a mirrored bot/user message into a Flux `Conversation` message.
pub fn to_conversation_message(msg: &MirrorMessage) -> Message {
    let mut out = Message::new(&msg.id, msg.order, msg.date);
    if msg.outgoing {
        out = out.outgoing(Delivery::Sent);
    }
    let parts = match msg.format {
        MirrorFormat::Html => html_to_parts(&msg.text),
        MirrorFormat::Markdown => markdown_to_parts(&msg.text),
        MirrorFormat::Plain => vec![Part::Text(vec![rich(&msg.text)])],
    };
    if parts.is_empty() {
        out = out.text(&msg.text);
    } else {
        for part in parts {
            out = out.part(part);
        }
    }
    for (row_idx, row) in msg.keyboard.iter().enumerate() {
        let buttons = row
            .iter()
            .enumerate()
            .filter_map(|(col_idx, btn)| {
                if let Some(data) = &btn.data {
                    Some(keyboard_button(
                        &format!("{row_idx}:{col_idx}:cb:{data}"),
                        &btn.text,
                        KeyboardKind::Action,
                    ))
                } else {
                    btn.url.as_ref().map(|url| {
                        keyboard_button(
                            &format!("{row_idx}:{col_idx}:url:{url}"),
                            &btn.text,
                            KeyboardKind::Link,
                        )
                    })
                }
            })
            .collect();
        out = out.keyboard_row(buttons);
    }
    out
}

/// Decodes a button id created by [`to_conversation_message`]: `("cb" | "url", payload)`.
pub fn decode_button_id(id: &str) -> Option<(&str, &str)> {
    let (_, rest) = id.split_once(':')?;
    let (_, rest) = rest.split_once(':')?;
    rest.split_once(':')
}

fn initials(name: &str) -> String {
    let mut letters = String::new();
    for word in name.split_whitespace().take(2) {
        if let Some(ch) = word.chars().find(|c| c.is_alphanumeric()) {
            for upper in ch.to_uppercase() {
                letters.push(upper);
            }
        }
    }
    if letters.is_empty() {
        "FR".into()
    } else {
        letters
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

// --- Telegram HTML → Conversation parts ---

#[derive(Default, Clone)]
struct StyleState {
    bold: usize,
    italic: usize,
    underline: usize,
    strike: usize,
    code: usize,
    link: Option<String>,
}

impl StyleState {
    fn span(&self, text: String) -> RichSpan {
        RichSpan {
            text,
            bold: self.bold > 0,
            italic: self.italic > 0,
            underline: self.underline > 0,
            strikethrough: self.strike > 0,
            code: self.code > 0,
            spoiler: false,
            highlight: false,
            link: self.link.clone(),
        }
    }
}

/// Parses Telegram HTML (`<b>`, `<i>`, `<u>`, `<s>`, `<code>`, `<pre>`, `<blockquote>`, `<a>`)
/// into Flux `Conversation` message parts. Never panics on malformed markup.
pub fn html_to_parts(html: &str) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut spans: Vec<RichSpan> = Vec::new();
    let mut style = StyleState::default();
    let mut in_pre = false;
    let mut pre_lang: Option<String> = None;
    let mut pre_buf = String::new();
    let mut in_quote = false;
    let mut quote_spans: Vec<RichSpan> = Vec::new();

    let flush_text = |spans: &mut Vec<RichSpan>, parts: &mut Vec<Part>| {
        trim_outer_blank_spans(spans);
        if !spans.is_empty() {
            parts.push(Part::Text(std::mem::take(spans)));
        }
    };

    let mut rest = html;
    while !rest.is_empty() {
        if let Some(lt) = rest.find('<') {
            if lt > 0 {
                let decoded = decode_entities(&rest[..lt]);
                if in_pre {
                    pre_buf.push_str(&decoded);
                } else if in_quote {
                    quote_spans.push(style.span(decoded));
                } else {
                    spans.push(style.span(decoded));
                }
            }
            let after_lt = &rest[lt + 1..];
            let Some(gt) = after_lt.find('>') else {
                let tail = decode_entities(&rest[lt..]);
                if in_pre {
                    pre_buf.push_str(&tail);
                } else {
                    spans.push(style.span(tail));
                }
                break;
            };
            let tag = after_lt[..gt].trim();
            rest = &after_lt[gt + 1..];
            let lower = tag.to_ascii_lowercase();
            match lower.as_str() {
                "b" | "strong" => style.bold += 1,
                "/b" | "/strong" => style.bold = style.bold.saturating_sub(1),
                "i" | "em" => style.italic += 1,
                "/i" | "/em" => style.italic = style.italic.saturating_sub(1),
                "u" => style.underline += 1,
                "/u" => style.underline = style.underline.saturating_sub(1),
                "s" | "strike" | "del" => style.strike += 1,
                "/s" | "/strike" | "/del" => style.strike = style.strike.saturating_sub(1),
                "br" | "br/" | "br /" => {
                    if in_pre {
                        pre_buf.push('\n');
                    } else if in_quote {
                        quote_spans.push(style.span("\n".into()));
                    } else {
                        spans.push(style.span("\n".into()));
                    }
                }
                "pre" => {
                    flush_text(&mut spans, &mut parts);
                    in_pre = true;
                    pre_lang = None;
                    pre_buf.clear();
                }
                "/pre" => {
                    if in_pre {
                        in_pre = false;
                        let code_text = pre_buf.trim_end_matches('\n').to_string();
                        if !code_text.is_empty() {
                            parts.push(chat::code(&code_text, pre_lang.as_deref()));
                        }
                        pre_buf.clear();
                        pre_lang = None;
                    }
                }
                "blockquote" | "blockquote expandable" => {
                    flush_text(&mut spans, &mut parts);
                    in_quote = true;
                    quote_spans.clear();
                }
                "/blockquote" => {
                    if in_quote {
                        in_quote = false;
                        trim_outer_blank_spans(&mut quote_spans);
                        if !quote_spans.is_empty() {
                            parts.push(Part::Quote(std::mem::take(&mut quote_spans)));
                        }
                    }
                }
                "/code" => {
                    if !in_pre {
                        style.code = style.code.saturating_sub(1);
                    }
                }
                "/a" => style.link = None,
                _ if lower.starts_with("code") => {
                    if in_pre {
                        pre_lang = extract_code_lang(tag);
                    } else {
                        style.code += 1;
                    }
                }
                _ if lower.starts_with("a ") => {
                    style.link = extract_attr(tag, "href").map(|h| decode_entities(&h));
                }
                _ => {}
            }
        } else {
            let decoded = decode_entities(rest);
            if in_pre {
                pre_buf.push_str(&decoded);
            } else if in_quote {
                quote_spans.push(style.span(decoded));
            } else {
                spans.push(style.span(decoded));
            }
            break;
        }
    }

    if in_pre && !pre_buf.is_empty() {
        parts.push(chat::code(
            pre_buf.trim_end_matches('\n'),
            pre_lang.as_deref(),
        ));
    }
    if in_quote && !quote_spans.is_empty() {
        parts.push(Part::Quote(quote_spans));
    }
    flush_text(&mut spans, &mut parts);
    parts
}

fn trim_outer_blank_spans(spans: &mut Vec<RichSpan>) {
    while let Some(first) = spans.first_mut() {
        let trimmed = first.text.trim_start_matches('\n');
        if trimmed.is_empty() {
            spans.remove(0);
        } else {
            if trimmed.len() != first.text.len() {
                first.text = trimmed.to_string();
            }
            break;
        }
    }
    while let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end_matches('\n');
        if trimmed.is_empty() {
            spans.pop();
        } else {
            if trimmed.len() != last.text.len() {
                last.text = trimmed.to_string();
            }
            break;
        }
    }
}

fn extract_code_lang(tag: &str) -> Option<String> {
    let class = extract_attr(tag, "class")?;
    class
        .split_whitespace()
        .find_map(|word| word.strip_prefix("language-"))
        .filter(|lang| !lang.is_empty())
        .map(str::to_string)
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let pos = tag.to_ascii_lowercase().find(&needle)?;
    let rest = tag[pos + needle.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let inner = &rest[quote.len_utf8()..];
        let end = inner.find(quote)?;
        Some(inner[..end].to_string())
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
}

// --- Markdown (`sendRichMessage` / drafts) → Conversation parts ---

/// Converts agent Markdown (including `<details><summary>…</summary>…</details>` and fenced code
/// blocks) into Flux `Conversation` message parts.
pub fn markdown_to_parts(md: &str) -> Vec<Part> {
    // Expand simple `<details><summary>Title</summary>Body</details>` into clean Markdown first.
    let expanded = flatten_details(md);
    let mut parts = Vec::new();
    let mut text_lines: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut fence_lang: Option<String> = None;
    let mut fence_lines: Vec<String> = Vec::new();

    let flush_text = |lines: &mut Vec<String>, parts: &mut Vec<Part>| {
        let joined = lines.join("\n");
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            parts.push(Part::Text(parse_inline_markdown(trimmed)));
        }
        lines.clear();
    };

    for line in expanded.lines() {
        let trimmed = line.trim_start();
        if let Some(after) = trimmed.strip_prefix("```") {
            if in_fence {
                in_fence = false;
                parts.push(chat::code(&fence_lines.join("\n"), fence_lang.as_deref()));
                fence_lines.clear();
                fence_lang = None;
            } else {
                flush_text(&mut text_lines, &mut parts);
                in_fence = true;
                let lang = after.trim();
                fence_lang = (!lang.is_empty()).then(|| lang.to_string());
                fence_lines.clear();
            }
        } else if in_fence {
            fence_lines.push(line.to_string());
        } else {
            text_lines.push(line.to_string());
        }
    }
    if in_fence && !fence_lines.is_empty() {
        parts.push(chat::code(&fence_lines.join("\n"), fence_lang.as_deref()));
    }
    flush_text(&mut text_lines, &mut parts);
    parts
}

fn flatten_details(md: &str) -> String {
    if !md.contains("<details") {
        return md.to_string();
    }
    let mut out = md.to_string();
    for tag in ["<details>", "</details>", "<summary>", "</summary>"] {
        let repl = match tag {
            "<summary>" => "**",
            "</summary>" => "**\n",
            _ => "",
        };
        out = out.replace(tag, repl);
    }
    out
}

fn parse_inline_markdown(text: &str) -> Vec<RichSpan> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
            && end > 0
        {
            if !buf.is_empty() {
                spans.push(rich(&std::mem::take(&mut buf)));
            }
            spans.push(rich(&after[..end]).bold());
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
            && end > 0
        {
            if !buf.is_empty() {
                spans.push(rich(&std::mem::take(&mut buf)));
            }
            spans.push(rich(&after[..end]).code());
            rest = &after[end + 1..];
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        buf.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    if !buf.is_empty() {
        spans.push(rich(&buf));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::MirrorButton;

    #[test]
    fn html_parses_bold_code_pre_blockquote_and_entities() {
        let html = "<b>Claude спрашивает</b>\nЗапустить команду?\n<code>cargo test &amp; check</code>\n<pre><code class=\"language-rust\">fn main() {}</code></pre>\n<blockquote>Черновик &lt;ok&gt;</blockquote>";
        let parts = html_to_parts(html);
        assert_eq!(parts.len(), 3);
        let Part::Text(spans) = &parts[0] else {
            panic!("expected text");
        };
        assert!(spans[0].bold && spans[0].text == "Claude спрашивает");
        assert!(
            spans
                .iter()
                .any(|s| s.code && s.text == "cargo test & check")
        );
        let Part::Code(code) = &parts[1] else {
            panic!("expected code");
        };
        assert_eq!(code.language.as_deref(), Some("rust"));
        assert_eq!(code.text, "fn main() {}");
        let Part::Quote(quote) = &parts[2] else {
            panic!("expected quote");
        };
        assert_eq!(quote[0].text, "Черновик <ok>");
    }

    #[test]
    fn markdown_parses_details_fences_and_inline_marks() {
        let md = "Готово: **палитра** и `color.rs`\n```rust\nlet x = 1;\n```";
        let parts = markdown_to_parts(md);
        assert_eq!(parts.len(), 2);
        let Part::Text(spans) = &parts[0] else {
            panic!("expected text");
        };
        assert!(spans.iter().any(|s| s.bold && s.text == "палитра"));
        assert!(spans.iter().any(|s| s.code && s.text == "color.rs"));
        let Part::Code(code) = &parts[1] else {
            panic!("expected code");
        };
        assert_eq!(code.language.as_deref(), Some("rust"));
        assert_eq!(code.text, "let x = 1;");
    }

    #[test]
    fn keyboard_button_ids_roundtrip_uniquely() {
        let msg = MirrorMessage {
            id: "tg:42".into(),
            tg_message_id: Some(42),
            order: 1,
            date: 1000,
            outgoing: false,
            text: "Allow?".into(),
            format: MirrorFormat::Html,
            keyboard: vec![vec![
                MirrorButton {
                    text: "Allow".into(),
                    data: Some("r:1:a".into()),
                    url: None,
                },
                MirrorButton {
                    text: "Docs".into(),
                    data: None,
                    url: Some("https://example.com".into()),
                },
            ]],
            is_draft: false,
        };
        let conv = to_conversation_message(&msg);
        assert_eq!(conv.keyboard.len(), 1);
        assert_eq!(
            decode_button_id(&conv.keyboard[0][0].id),
            Some(("cb", "r:1:a"))
        );
        assert_eq!(
            decode_button_id(&conv.keyboard[0][1].id),
            Some(("url", "https://example.com"))
        );
    }

    #[test]
    fn command_suggestions_filter_prefix() {
        let all = command_suggestions_with("", str::to_string);
        assert_eq!(all.len(), COMMANDS.len());
        let filtered = command_suggestions_with("con", str::to_string);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "/context");
    }
}
