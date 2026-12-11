//! Automations bound to chats (0.4.0, Flux API 0.9): which flows a chat's message reaches, what
//! the pickers offer, the approvals of private runs.
//!
//! - A flow binds chats by its trigger's `settings.filter.chat` (a key, a list of them; a hidden
//!   chat by its handle — [`crate::hidden`]): [`Bindings`] reads the subscriptions into what each
//!   trigger listens to open (no chat named) and the chats it names.
//! - A message's event goes as [`scope`] says: a chat available to agents — `Open`, as before; a
//!   chat of the list a flow names — `Bound`, to that flow only; a hidden chat a flow names by its
//!   handle — `Private`: its payload and label name «Hidden chat» and the handle, never the chat.
//! - The pickers' chats ([`Target`]): the list's of every account; the hidden ones only while a
//!   window shows them.
//! - A private run's approvals come to the service ([`Approvals`]): kept in memory, shown as a
//!   card at the end of the hidden chat's feed ([`card`]) while a window shows it.
//!
//! No host here: tested natively.

use std::collections::{BTreeMap, HashMap, HashSet};

use flux_plugin_api::automation::{
    ApprovalItem, AutomationTarget, EventScope, TriggerSubscription,
};
use flux_plugin_api::conversation::{self as conv, KeyboardKind, Message};
use serde_json::Value;

use crate::hidden;
use crate::model::Words;

/// The payload's field a flow binds by: `settings.filter.chat`.
pub const FIELD: &str = "chat";

/// What the enabled flows listen to, by trigger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bindings {
    /// Triggers some flow listens to without naming a chat: every chat open to agents.
    open: HashSet<String>,
    /// The chats (keys, handles) each trigger's flows name.
    bound: HashMap<String, HashSet<String>>,
}

impl Bindings {
    /// The subscriptions as Flux gives them (`automation::subscriptions`, `TriggersChanged`).
    pub fn parse(subs: &[TriggerSubscription]) -> Self {
        let mut bindings = Bindings::default();
        for sub in subs {
            let settings: Value = serde_json::from_str(&sub.settings).unwrap_or(Value::Null);
            let named: Option<Vec<String>> = match &settings["filter"][FIELD] {
                Value::String(one) => Some(vec![one.trim().to_string()]),
                Value::Array(many) => Some(
                    many.iter()
                        .filter_map(Value::as_str)
                        .map(|one| one.trim().to_string())
                        .collect(),
                ),
                _ => None,
            };
            match named {
                // A filter naming no chat (an empty list) reaches none: neither open nor bound.
                Some(named) => bindings
                    .bound
                    .entry(sub.trigger_id.clone())
                    .or_default()
                    .extend(named.into_iter().filter(|one| !one.is_empty())),
                None => {
                    bindings.open.insert(sub.trigger_id.clone());
                }
            }
        }
        bindings
    }

    /// No flow listens: nothing is emitted, nothing is followed.
    pub fn is_empty(&self) -> bool {
        self.open.is_empty() && self.bound.values().all(HashSet::is_empty)
    }

    /// Some flow listens to the trigger without naming a chat.
    pub fn listens_open(&self, trigger: &str) -> bool {
        self.open.contains(trigger)
    }

    /// Some flow of the trigger names the chat (a key's `tab()`, a handle).
    pub fn binds(&self, trigger: &str, target: &str) -> bool {
        self.bound
            .get(trigger)
            .is_some_and(|named| named.contains(target))
    }

    /// Every chat some flow names, of whatever trigger.
    pub fn targets(&self) -> impl Iterator<Item = &String> {
        self.bound.values().flatten()
    }
}

/// What a chat is to automations at a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// A hidden chat the service holds (since the phrase's entry): its handle.
    Hidden(String),
    /// Available to agents: its key.
    Open(String),
    /// In the list, not available to agents: its key.
    Listed(String),
    /// Anything else (a hidden chat before its phrase, a chat out of the list): no automation.
    Out,
}

/// Whether the trigger's event goes for the chat, how, and the target it names: none — no flow
/// may hear it.
pub fn scope(bindings: &Bindings, trigger: &str, reach: &Reach) -> Option<(EventScope, String)> {
    match reach {
        Reach::Hidden(handle) if bindings.binds(trigger, handle) => {
            Some((EventScope::Private, handle.clone()))
        }
        Reach::Open(key) if bindings.listens_open(trigger) || bindings.binds(trigger, key) => {
            Some((EventScope::Open, key.clone()))
        }
        Reach::Listed(key) if bindings.binds(trigger, key) => {
            Some((EventScope::Bound, key.clone()))
        }
        _ => None,
    }
}

/// A private event's id: the trigger, the handle, the message — nothing of the chat.
pub fn event_id(trigger: &str, target: &str, message: i64) -> String {
    format!("{trigger}:{target}:{message}")
}

// --- The pickers' chats ---

/// A chat as the pickers offer it, before it is Flux's [`AutomationTarget`].
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    /// What a flow stores: the key, or a hidden chat's handle.
    pub id: String,
    pub title: String,
    /// The kind and the account: «Group · Work».
    pub detail: Option<String>,
    /// Available to agents: flows that bind nothing hear it too.
    pub open: bool,
    /// A hidden chat: binding it makes the flow private.
    pub private: bool,
}

impl Target {
    pub fn into_flux(self) -> AutomationTarget {
        AutomationTarget {
            id: self.id,
            title: self.title,
            detail: self.detail,
            open: self.open,
            private: self.private,
        }
    }
}

/// «Group · Work»: the chat's kind ([`crate::claude::kind_name`]) and the account's name.
pub fn detail(kind: &str, account: &str, words: &dyn Words) -> String {
    let template = match kind {
        "private chat" => "Private chat · {0}",
        "group" => "Group · {0}",
        "channel" => "Channel · {0}",
        "bot" => "Bot · {0}",
        "saved messages" => "Saved messages · {0}",
        _ => "Chat · {0}",
    };
    words.trf(template, &[account])
}

// --- A private run's approvals ---

/// The approvals of private runs the service was given (`FlowApproval`), by id: in memory only.
#[derive(Debug, Default)]
pub struct Approvals {
    items: BTreeMap<String, ApprovalItem>,
}

impl Approvals {
    /// An approval for a hidden chat (its target a handle, resolvable now or once the phrase is
    /// entered): kept; another one is left to Flux (it expires there). True — kept.
    pub fn add(&mut self, item: ApprovalItem) -> bool {
        if !item.target.as_deref().is_some_and(hidden::is_handle) {
            return false;
        }
        self.items.insert(item.id.clone(), item);
        true
    }

    /// Resolved (here, or expired in Flux): it goes. True — it was here.
    pub fn remove(&mut self, id: &str) -> Option<ApprovalItem> {
        self.items.remove(id)
    }

    pub fn get(&self, id: &str) -> Option<&ApprovalItem> {
        self.items.get(id)
    }

    /// The approvals waiting in the hidden chat of `handle`, oldest first.
    pub fn of(&self, handle: &str) -> Vec<&ApprovalItem> {
        let mut items: Vec<&ApprovalItem> = self
            .items
            .values()
            .filter(|item| item.target.as_deref() == Some(handle))
            .collect();
        items.sort_by_key(|item| (item.created_at_unix, item.id.clone()));
        items
    }
}

/// The card's message id: what a button's press names.
pub const CARD: &str = "approval:";
/// The card's buttons.
pub const SEND: &str = "send";
pub const EDIT: &str = "edit";
pub const DECLINE: &str = "decline";
/// Where the cards stand: after every message and the advertisement.
const CARD_ORDER: u64 = u64::MAX / 2 + 1_000;

/// The approval behind a card's message id.
pub fn approval_of(message: &str) -> Option<&str> {
    message.strip_prefix(CARD)
}

/// The approval as a message at the end of the hidden chat's feed: «Automation «…»» over the
/// draft, Send / Edit (when the flow allows it) / Decline under it.
pub fn card(item: &ApprovalItem, index: usize, words: &dyn Words) -> Message {
    let mut buttons = vec![conv::keyboard_button(
        SEND,
        &words.tr("Send"),
        KeyboardKind::Action,
    )];
    if item.allow_edit {
        buttons.push(conv::keyboard_button(
            EDIT,
            &words.tr("Edit"),
            KeyboardKind::Action,
        ));
    }
    buttons.push(conv::keyboard_button(
        DECLINE,
        &words.tr("Decline"),
        KeyboardKind::Action,
    ));
    Message::new(
        &format!("{CARD}{}", item.id),
        CARD_ORDER + index as u64,
        item.created_at_unix as i64,
    )
    .author(
        &words.trf("Automation «{0}»", &[&item.flow_name]),
        5,
        Some(conv::AvatarSpec::initials("⚙", 5)),
    )
    .text(&item.draft_text)
    .keyboard_row(buttons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::English;

    fn sub(trigger: &str, settings: &str) -> TriggerSubscription {
        TriggerSubscription {
            trigger_id: trigger.into(),
            settings: settings.into(),
        }
    }

    fn approval(id: &str, target: Option<&str>, at: u64) -> ApprovalItem {
        ApprovalItem {
            id: id.into(),
            flow_id: "f1".into(),
            flow_name: "Night replies".into(),
            run_id: "r1".into(),
            title: "Send a reply".into(),
            target: target.map(str::to_string),
            draft_text: "On my way".into(),
            allow_edit: true,
            tainted: true,
            created_at_unix: at,
            expires_at_unix: None,
        }
    }

    #[test]
    fn subscriptions_say_what_is_open_and_what_is_bound() {
        let bindings = Bindings::parse(&[
            sub("new-message", "{}"),
            sub(
                "mention",
                r#"{"filter": {"chat": ["a1:42", " hidden:abc "]}}"#,
            ),
            sub(
                "mention",
                r#"{"filter": {"chat": "a1:7", "sender": "Anna"}}"#,
            ),
            sub("direct-message", r#"{"filter": {"chat": []}}"#),
            sub("new-message", "not json"),
        ]);
        assert!(bindings.listens_open("new-message"));
        assert!(!bindings.listens_open("mention"));
        assert!(
            !bindings.listens_open("direct-message"),
            "an empty list binds nothing"
        );
        assert!(bindings.binds("mention", "a1:42"));
        assert!(bindings.binds("mention", "hidden:abc"));
        assert!(bindings.binds("mention", "a1:7"));
        assert!(!bindings.binds("new-message", "a1:42"));
        let mut all: Vec<&String> = bindings.targets().collect();
        all.sort();
        assert_eq!(all, ["a1:42", "a1:7", "hidden:abc"]);
        assert!(!bindings.is_empty());
        assert!(Bindings::parse(&[]).is_empty());
        // A settings' filter on another field only: open.
        let other = Bindings::parse(&[sub("new-message", r#"{"filter": {"sender": "Anna"}}"#)]);
        assert!(other.listens_open("new-message"));
    }

    #[test]
    fn events_reach_open_bound_or_private_flows() {
        let open_only = Bindings::parse(&[sub("new-message", "{}")]);
        let bound = Bindings::parse(&[sub(
            "new-message",
            r#"{"filter": {"chat": ["a1:42", "hidden:abc"]}}"#,
        )]);
        let available = Reach::Open("a1:42".into());
        let listed = Reach::Listed("a1:42".into());
        let hidden = Reach::Hidden("hidden:abc".into());
        // Available to agents: open, to unbound flows and to those naming it.
        assert_eq!(
            scope(&open_only, "new-message", &available),
            Some((EventScope::Open, "a1:42".into()))
        );
        assert_eq!(
            scope(&bound, "new-message", &available),
            Some((EventScope::Open, "a1:42".into()))
        );
        // Listed only: bound flows only.
        assert_eq!(scope(&open_only, "new-message", &listed), None);
        assert_eq!(
            scope(&bound, "new-message", &listed),
            Some((EventScope::Bound, "a1:42".into()))
        );
        assert_eq!(
            scope(&bound, "new-message", &Reach::Listed("a1:43".into())),
            None
        );
        // Hidden: private, to flows naming its handle — never to open ones.
        assert_eq!(scope(&open_only, "new-message", &hidden), None);
        assert_eq!(
            scope(&bound, "new-message", &hidden),
            Some((EventScope::Private, "hidden:abc".into()))
        );
        assert_eq!(scope(&bound, "mention", &hidden), None, "another trigger");
        assert_eq!(scope(&bound, "new-message", &Reach::Out), None);
        assert_eq!(
            event_id("new-message", "hidden:abc", 77),
            "new-message:hidden:abc:77"
        );
    }

    #[test]
    fn details_name_the_kind_and_the_account() {
        assert_eq!(detail("group", "Work", &English), "Group · Work");
        assert_eq!(detail("private chat", "Me", &English), "Private chat · Me");
        assert_eq!(detail("whatever", "Me", &English), "Chat · Me");
        let target = Target {
            id: "hidden:abc".into(),
            title: "Family".into(),
            detail: Some("Group · Work".into()),
            open: false,
            private: true,
        }
        .into_flux();
        assert!(target.private && !target.open && target.id == "hidden:abc");
    }

    #[test]
    fn approvals_of_hidden_chats_are_kept_until_resolved() {
        let mut approvals = Approvals::default();
        assert!(
            !approvals.add(approval("x", Some("a1:42"), 1)),
            "not a hidden chat's"
        );
        assert!(!approvals.add(approval("y", None, 1)));
        assert!(approvals.add(approval("b", Some("hidden:abc"), 20)));
        assert!(approvals.add(approval("a", Some("hidden:abc"), 10)));
        assert!(approvals.add(approval("c", Some("hidden:def"), 5)));
        let ids: Vec<&str> = approvals
            .of("hidden:abc")
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b"], "oldest first, its chat's only");
        assert!(approvals.of("hidden:zzz").is_empty());
        assert!(approvals.remove("a").is_some());
        assert!(approvals.remove("a").is_none());
        assert_eq!(approvals.of("hidden:abc").len(), 1);
        // The card: the flow's name, the draft, the buttons the flow allows.
        let item = approval("b", Some("hidden:abc"), 20);
        let message = card(&item, 0, &English);
        assert_eq!(approval_of(&message.id), Some("b"));
        let json = serde_json::to_string(&message).unwrap();
        assert!(json.contains("Automation «Night replies»") && json.contains("On my way"));
        assert!(json.contains("\"edit\"") && json.contains("\"decline\""));
        let fixed = ApprovalItem {
            allow_edit: false,
            ..item
        };
        let json = serde_json::to_string(&card(&fixed, 1, &English)).unwrap();
        assert!(!json.contains("\"edit\""));
        assert_eq!(approval_of("42"), None);
    }
}
