//! A chat's tab drawn: the header with its buttons and menu, the search bar, the feed with what
//! its messages and field offer, an agent's message waiting for the user's word over the field.

use flux_plugin_api::conversation::{self as conv, AvatarSpec, ComposerSpec, PanelTab};
use flux_plugin_api::host::ui::{self, ButtonSpec, ConversationSpec, ElementKind, Span};
use flux_plugin_api::tools::ConfirmChoice;
use flux_plugin_api::view::*;
use flux_plugin_api::{agents, picker, tr, trf};

use super::{
    BOT_MENU, DELETE_SELECTED, FEED, FIND, FIND_CLOSE, FIND_COUNT, FIND_FIELD, FIND_NEWER,
    FIND_OLDER, Find, HEADER, JOIN, MORE, MUTE_CHANNEL, SILENT, START_BOT, Tab, TabGo, Tabs,
    UNBLOCK_BOT, UNMUTE_CHANNEL, for_claude,
};
use crate::claude::Card;
use crate::convert::{
    ABOUT_AD, COPY_LINK, DELETE, DELETE_FOR_ME, EDIT, FAVE_STICKER, FORWARD, PIN, REPLY,
    REPLY_CLAUDE, REPORT_AD, RESEND, RETRACT_VOTE, SAVE_GIF, STOP_POLL, UNFAVE_STICKER, UNPIN,
};
use crate::model::{ChatHeader, ChatKey, Connection, initials};
use crate::service::HostWords;

/// The buttons of an agent's card: `agent-card/<what>`.
const CARD: &str = "agent-card/";

impl Tabs {
    /// The tab's view: the header over the conversation (its field when the user may write).
    pub(super) fn render(&mut self, key: &ChatKey) {
        let Some(tab) = self.tabs.get(key) else {
            return;
        };
        let mut children = vec![self.draw_top(key, tab)];
        if tab.gone {
            let words = tr("Signed out of this account.");
            let hint = tr("Sign in again to go on reading this chat.");
            let texts = [title("gone-title", &words), note("gone-hint", &hint)];
            children.push(middle("gone", 320, texts).icon("send"));
        } else {
            children.extend(tab.find.as_ref().map(draw_find));
            children.push(conversation(FEED, self.feed_spec(key, tab)));
            children.extend(self.cards.get(key).map(|(_, card)| draw_card(card)));
        }
        let view = column("root", children).into_styled_view();
        let Some(tab) = self.tabs.get_mut(key) else {
            return;
        };
        if tab.view.as_ref() == Some(&view) {
            return;
        }
        ui::set_styled_view(&tab.window, &view.0, &view.1);
        tab.view = Some(view);
    }

    /// The chat's picture, name and state (a click opens the profile), whether agents may read it,
    /// the search and ⋯.
    fn draw_top(&self, key: &ChatKey, tab: &Tab) -> Element {
        let header = tab.header.as_ref();
        let title = header.map_or(tab.title.as_str(), |header| header.title.as_str());
        let avatar = header.map_or_else(
            || AvatarSpec::initials(&initials(title), 0),
            |header| header.avatar.clone(),
        );
        let status = self.status(key, header);
        // With two accounts or more: whose chat it is, after the line.
        let account = self.names.get(&key.account).map(|name| {
            let name = match status {
                Some(_) => format!(" · {name}"),
                None => name.clone(),
            };
            span(&name).tone(Tone::Dim)
        });
        let mut parts: Vec<Element> = vec![
            flux_plugin_api::view::header(HEADER, title)
                .avatar(avatar)
                .subtitle(status.into_iter().chain(account))
                .into(),
        ];
        if !tab.gone {
            if self.claude_on(key) && !tab.hidden {
                // The dot is of the first span's tone, the words quieter.
                let words = span(&tr("Available to agents")).tone(Tone::Muted);
                let words = [span("").tone(Tone::Accent), words];
                parts.push(text("agents-on", words).look(Look::Status));
            }
            parts.push(icon_button(FIND, "search", &tr("Search in chat")));
            parts.push(icon_button(MORE, "more", &tr("Chat Actions")));
        }
        bar("top", parts)
    }

    /// Who types, "online", "5 members" — or that there is no network.
    fn status(&self, key: &ChatKey, header: Option<&ChatHeader>) -> Option<Span> {
        if self.offline.contains(&key.account) {
            return Some(span(&tr("waiting for the network…")).tone(Tone::Dim));
        }
        let header = header?;
        if let Some(typing) = &header.typing {
            return Some(span(typing).tone(Tone::Accent));
        }
        let tone = if header.online {
            Tone::Accent
        } else {
            Tone::Dim
        };
        (!header.status.is_empty()).then(|| span(&header.status).tone(tone))
    }

    /// The accounts' connections, as the service says them.
    pub(super) fn sync_connections(&mut self, accounts: &[crate::model::AccountView]) -> bool {
        let offline = accounts
            .iter()
            .filter(|account| account.connection != Connection::Ready)
            .map(|account| account.key.clone())
            .collect();
        std::mem::replace(&mut self.offline, offline) != self.offline
    }

    fn feed_spec(&self, key: &ChatKey, tab: &Tab) -> ConversationSpec {
        let header = tab.header.as_ref();
        // A group or a channel the user isn't in (opened by a link, part 5): Join in place of
        // the field.
        let joined = header.is_none_or(|header| header.joined);
        let can_send = joined && header.is_some_and(|header| header.can_send);
        // Reply with {agent} (or "Connect an agent…" when none is enabled).
        let (label, icon) = match &self.default_agent {
            Some(agent) => (trf("Reply with {0}", &[&agent.name]), agent.icon.as_str()),
            None => (tr("Connect an agent…"), "agents"),
        };
        let agents = for_claude(tab.hidden, self.listed.get(&key.account), key.chat)
            .then_some((label.as_str(), icon));
        let mut spec = message_actions(agents)
            // Selecting messages (part 5): the menu's Select, the bar's actions.
            .selection_action(FORWARD, &tr("Forward"), true)
            .selection_action(DELETE_SELECTED, &tr("Delete"), false)
            // Every link comes here: Telegram's open in FluxGram, the web's are asked first
            // as the settings say (part 5, `links.rs`).
            .own_links();
        for action in &mut spec.selection_actions {
            let icon = if action.id == FORWARD {
                "forward"
            } else {
                "trash"
            };
            action.icon = Some(icon.to_string());
        }
        let Some(header) = header else {
            return spec;
        };
        // The reactions the user may put here (part 5): ☺ and the chips.
        spec = spec.reactions(header.reactions.clone());
        if can_send {
            spec.composer = Some(composer(header, agents));
        }
        if let Some((id, label, icon)) = field_button(header, can_send) {
            spec = spec.field_button(id, &tr(label));
            if let Some(button) = &mut spec.field_button {
                button.icon = icon.map(str::to_string);
            }
        } else if !can_send {
            // Not before the header comes: the chat may well take messages.
            spec = spec.field_note(&tr("You can't write in this chat"));
        }
        spec
    }

    // --- Agents ---

    /// The field's Reply with…: the agents to choose from; the only one starts at once.
    pub(super) fn agents_menu(&mut self, key: &ChatKey, draft: String) {
        let agents: Vec<_> = agents::list()
            .into_iter()
            .filter(|agent| agent.enabled)
            .collect();
        let Some(tab) = self.tabs.get(key).filter(|_| agents.len() > 1) else {
            return self.reply_with_claude(key, None, Some(draft), None);
        };
        let items = agents.iter().map(|agent| {
            let item = picker::item(&agent.id, &agent.name).icon(&agent.icon);
            let item = item.group(&tr("Reply with"));
            match (agent.ready, agent.is_default) {
                (false, _) => item.detail(&tr("not signed in")),
                (true, true) => item.detail(&tr("default")),
                (true, false) => item,
            }
        });
        let menu = picker::Picker::menu()
            .items(items)
            .under(&tab.window, &format!("{FEED}/action"));
        self.agents_picker = Some((menu.open(), key.clone(), draft));
    }

    /// An agent's message for the chat waits for the user's word; none — it doesn't any more.
    pub fn set_card(&mut self, call: u64, card: Option<Card>) {
        let key = match card {
            Some(card) => {
                let key = card.chat.clone();
                self.cards.insert(key.clone(), (call, card));
                key
            }
            None => {
                let found = self.cards.iter().find(|(_, (id, _))| *id == call);
                let Some(key) = found.map(|(key, _)| key.clone()) else {
                    return;
                };
                self.cards.remove(&key);
                key
            }
        };
        self.render(&key);
    }

    /// The cards of the service's calls, whole; `own` — the calls this window got itself.
    pub fn set_cards(&mut self, cards: Vec<(u64, Card)>, own: impl Fn(u64) -> bool) {
        let gone: Vec<u64> = self
            .cards
            .values()
            .map(|(call, _)| *call)
            .filter(|call| !own(*call) && !cards.iter().any(|(id, _)| id == call))
            .collect();
        for call in gone {
            self.set_card(call, None);
        }
        for (call, card) in cards {
            self.set_card(call, Some(card));
        }
    }

    /// A button of the card; none — the element isn't one.
    pub(super) fn card_pressed(&mut self, key: &ChatKey, element: &str) -> Option<()> {
        let choice = match element.strip_prefix(CARD)? {
            "send" => ConfirmChoice::Confirmed,
            "edit" => ConfirmChoice::Edit,
            _ => ConfirmChoice::Rejected,
        };
        let (call, _) = self.cards.get(key)?;
        self.go.push(TabGo::Card(*call, choice));
        Some(())
    }

    // --- The menu ---

    pub(super) fn open_menu(&mut self, key: &ChatKey) {
        let Some(tab) = self.tabs.get(key) else {
            return;
        };
        let header = tab.header.as_ref();
        // A chat a link opened that isn't in the list (part 5): Add to FluxGram.
        let listed = self.listed.get(&key.account);
        let in_list = tab.hidden || listed.is_none_or(|chats| chats.contains(&key.chat));
        let mut items = vec![
            picker::item("profile", &tr("Profile")).icon("info"),
            picker::item("media", &tr("Media")).icon("image"),
            picker::item("search", &tr("Search")).icon("search"),
        ];
        // Available to agents: a chat of the list, never a hidden one; ✓ while it is on.
        if for_claude(tab.hidden, listed, key.chat) {
            let icon = if self.claude_on(key) {
                "check"
            } else {
                "agents"
            };
            items.push(picker::item("claude", &tr("Available to agents")).icon(icon));
        }
        items.push(match header.is_some_and(|header| header.muted) {
            true => picker::item("unmute", &tr("Unmute")).icon("volume"),
            false => picker::item("mute", &tr("Mute…")).icon("volume-off"),
        });
        items.push(match header.is_some_and(|header| header.unread) {
            true => picker::item("read", &tr("Mark as Read")).icon("check-all"),
            false => picker::item("unread", &tr("Mark as Unread")).icon("icons/unread.svg"),
        });
        // The folders are plaintext: a hidden chat never goes into one.
        if !tab.hidden {
            items.push(picker::item("folder", &tr("Add to Folder…")).icon("folder-plus"));
        }
        // Encrypted agent memory (experimental, 0.5.0): shown when enabled in Settings → FluxGram.
        if crate::memory::enabled() {
            items.push(picker::item("memory", &tr("Agent Memory…")).icon("note"));
        }
        // A bot (part 5): Stop Bot, or Restart Bot once stopped.
        match header.filter(|header| header.bot) {
            Some(header) if header.blocked => {
                items.push(picker::item("restart-bot", &tr("Restart Bot")).icon("refresh"))
            }
            Some(_) => items.push(picker::item("stop-bot", &tr("Stop Bot")).icon("stop")),
            None => {}
        }
        items.push(match tab.hidden {
            true => picker::item("unhide", &tr("Unhide Chat")).icon("eye"),
            false => picker::item("hide", &tr("Hide Chat")).icon("hidden"),
        });
        items.push(match in_list {
            true => picker::item("remove", &tr("Remove from FluxGram")).icon("close"),
            false => picker::item("add", &tr("Add to FluxGram")).icon("plus"),
        });
        let menu = picker::Picker::menu().items(items).under(&tab.window, MORE);
        self.menu = Some((menu.open(), key.clone()));
    }
}

/// What the messages offer: the catalogue, each message names its own. The first with an icon a
/// message has stands on its hover bar.
fn message_actions(agents: Option<(&str, &str)>) -> ConversationSpec {
    let mut spec = conv::spec()
        .empty_text(&tr("No messages here yet"))
        .message_action(RESEND, &tr("Send Again"), Some("refresh"))
        .message_action(REPLY, &tr("Reply"), Some("corner-down-right"));
    let own = [
        (EDIT, "Edit", "pencil"),
        (FORWARD, "Forward", "forward"),
        (COPY_LINK, "Copy Link", "arrow-up-right"),
        (PIN, "Pin", "arrow-up"),
        (UNPIN, "Unpin", "arrow-up"),
        (FAVE_STICKER, "Add to Favorites", "star"),
        (UNFAVE_STICKER, "Remove from Favorites", "star-filled"),
        (SAVE_GIF, "Save GIF", "download"),
        (RETRACT_VOTE, "Retract Vote", "rollback"),
        (STOP_POLL, "Stop Poll", "stop"),
        (ABOUT_AD, "About the Ad", "info"),
        (REPORT_AD, "Report", "warning"),
        (DELETE, "Delete", "trash"),
        (DELETE_FOR_ME, "Delete", "trash"),
    ];
    spec = own.into_iter().fold(spec, |spec, (id, label, icon)| {
        spec.message_action(id, &tr(label), Some(icon))
    });
    match agents {
        Some((label, icon)) => spec.message_action(REPLY_CLAUDE, label, Some(icon)),
        None => spec,
    }
}

/// The field: formatting wraps the selection in Telegram's Markdown (shown as it is typed), and
/// sending parses it; the panel has Flux's emoji, the account's stickers and GIFs; "@" suggests the
/// members, "/" the bots' commands.
fn composer(header: &ChatHeader, agents: Option<(&str, &str)>) -> ComposerSpec {
    let mut composer = conv::composer(&tr("Message…"))
        .attachments()
        .formatting()
        .panel([PanelTab::Emoji, PanelTab::Stickers, PanelTab::Gifs])
        .triggers(["@", "/"]);
    // Send's menu sends without sound, but in Saved Messages (part 5).
    if !header.saved {
        composer = composer.send_option(SILENT, &tr("Send Without Sound"));
    }
    // A bot's menu of commands (part 5).
    if !header.commands.is_empty() {
        composer = composer.action(BOT_MENU, &tr("Menu"), Some("menu"));
    }
    if let Some((label, icon)) = agents {
        composer = composer.action(REPLY_CLAUDE, label, Some(icon));
        if let Some(action) = composer.actions.last_mut() {
            action.primary = true;
        }
    }
    composer
}

/// The button in place of the field (part 5): a stopped bot's Unblock, a new one's Start; Join, or
/// Mute and Unmute, in a channel the user can't post in.
fn field_button(
    header: &ChatHeader,
    can_send: bool,
) -> Option<(&'static str, &'static str, Option<&'static str>)> {
    if (header.channel || !header.joined) && !can_send {
        return Some(match (header.joined, header.muted) {
            (false, _) => (JOIN, "Join", None),
            (true, false) => (MUTE_CHANNEL, "Mute", Some("volume-off")),
            (true, true) => (UNMUTE_CHANNEL, "Unmute", Some("volume")),
        });
    }
    match header.bot {
        true if header.blocked => Some((UNBLOCK_BOT, "Unblock", None)),
        true if header.empty => Some((START_BOT, "Start", None)),
        _ => None,
    }
}

fn draw_find(find: &Find) -> Element {
    let more_older = find
        .current
        .is_none_or(|index| index + 1 < find.found.len() || find.next != 0);
    let older = !find.found.is_empty() && more_older;
    let newer = find.current.is_some_and(|index| index > 0);
    let count = [span(&find.count()).tone(Tone::Dim)];
    bar(
        "find-bar",
        [
            search_field(FIND_FIELD, &find.text, &tr("Search in chat")),
            text(FIND_COUNT, count),
            step_button(FIND_OLDER, "chevron-up", &tr("Older"), older),
            step_button(FIND_NEWER, "chevron-down", &tr("Newer"), newer),
            icon_button(FIND_CLOSE, "close", &tr("Close the search")),
        ],
    )
}

/// An icon button of the search bar, grayed out when there is no match that way.
fn step_button(id: &str, icon: &str, tooltip: &str, enabled: bool) -> Element {
    Element::raw(
        id,
        ElementKind::Button(ButtonSpec {
            label: None,
            icon: Some(icon.to_string()),
            tooltip: Some(tooltip.to_string()),
            primary: false,
            enabled,
            busy: false,
            badge: None,
        }),
    )
}

/// "Reply in “Backend · team”", the text, Send, Edit, Don't Send: the same question as the card
/// in the agent's chat, over the field of the chat it is about.
fn draw_card(card: &Card) -> Element {
    let id = |part: &str| format!("{CARD}{part}");
    let heading = text(&id("title"), [span(&card.heading(&HostWords)).bold()]).icon("agents");
    group(
        "agent-card",
        [
            row(
                &id("head"),
                [
                    heading,
                    spacer(&id("gap")),
                    icon_button(&id("dismiss"), "close", &tr("Don't Send")),
                ],
            ),
            label(&id("text"), &card.text),
            row(
                &id("buttons"),
                [
                    button(&id("send"), &tr("Send")).primary().into(),
                    button(&id("edit"), &tr("Edit")).into(),
                    button(&id("reject"), &tr("Don't Send"))
                        .look(Look::Quiet)
                        .into(),
                ],
            ),
        ],
    )
}
