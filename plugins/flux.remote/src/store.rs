//! What the service keeps between runs — the plugin's storage, one JSON value under [`KEY`]: the
//! bot it belongs to, the owner, «Общее» (its status message, the country's block), the topic of
//! each session, where the polling goes on from. A token of another bot starts a new one
//! ([`Store::for_bot`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host::Host;

pub const KEY: &str = "state";

/// The agent of everything 0.1.x saved: it knew only Claude.
pub const LEGACY_AGENT: &str = "claude";
const LEGACY_AGENT_NAME: &str = "Claude";

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Store {
    /// The bot (its Telegram id) this state belongs to.
    #[serde(default)]
    pub bot: Option<i64>,
    /// The only person the bot answers; the private chat with the bot has the same id.
    #[serde(default)]
    pub owner: Option<Owner>,
    /// The binding's one-time code while it waits, and when it ends (ms since 1970).
    #[serde(default)]
    pub code: Option<(String, u64)>,
    /// «Общее»: its topic.
    #[serde(default)]
    pub general: Option<i64>,
    /// The status message in «Общее».
    #[serde(default)]
    pub status_message: Option<i64>,
    /// 0.1.x's region message (Claude's): read into `region_messages`, written back as its mirror.
    #[serde(default)]
    pub region_message: Option<i64>,
    /// Per-agent region block message in «Общее», keyed by agent id.
    #[serde(default)]
    pub region_messages: BTreeMap<String, i64>,
    /// A topic per session.
    #[serde(default)]
    pub topics: Vec<Topic>,
    /// Where the polling goes on from.
    #[serde(default)]
    pub offset: Option<i64>,
    /// The last draft id given (they only grow: Telegram tells a draft by it).
    #[serde(default)]
    pub last_draft: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Owner {
    pub id: i64,
    /// "Egor Ageev (@egor)".
    pub name: String,
}

/// A session's topic.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Topic {
    pub thread: i64,
    /// The session id.
    pub session: String,
    /// The project's folder.
    pub project: String,
    /// The topic's name as the bot set it last.
    pub title: String,
    /// The topic's first message, «📁 project · agent · mode»: it follows the session's mode.
    #[serde(default)]
    pub head: Option<i64>,
    /// Coding agent id owning this session (e.g. `"claude"`, `"gemini"`).
    #[serde(default)]
    pub agent: String,
    /// Coding agent display name (e.g. `"Claude"`, `"Gemini"`).
    #[serde(default)]
    pub agent_name: String,
}

impl Store {
    pub fn load(host: &dyn Host) -> Self {
        let mut store: Store = host
            .load(KEY)
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        store.migrate();
        store
    }

    /// The state 0.1.x saved: Claude was the only agent, so its region message and every topic
    /// without an agent are Claude's. Running it again changes nothing.
    fn migrate(&mut self) {
        if let Some(legacy) = self.region_message.take() {
            self.region_messages
                .entry(LEGACY_AGENT.to_string())
                .or_insert(legacy);
        }
        for topic in &mut self.topics {
            if topic.agent.trim().is_empty() {
                topic.agent = LEGACY_AGENT.to_string();
            }
            if topic.agent_name.trim().is_empty() && topic.agent == LEGACY_AGENT {
                topic.agent_name = LEGACY_AGENT_NAME.to_string();
            }
        }
    }

    pub fn save(&self, host: &mut dyn Host) {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        // Claude's region message under the 0.1.x key too: a rollback to 0.1.x still knows it.
        if let Some(object) = value.as_object_mut() {
            let legacy = self.region_messages.get(LEGACY_AGENT).copied();
            object.insert("region_message".into(), serde_json::json!(legacy));
        }
        host.save(KEY, Some(&value));
    }

    /// The state for this bot: the same one, or a new one for another bot.
    pub fn for_bot(&mut self, bot: i64) {
        if self.bot != Some(bot) {
            *self = Store {
                bot: Some(bot),
                last_draft: self.last_draft,
                ..Default::default()
            };
        }
    }

    /// The owner's private chat; none — not bound yet.
    pub fn chat(&self) -> Option<i64> {
        self.owner.as_ref().map(|owner| owner.id)
    }

    pub fn topic_by_thread(&self, thread: i64) -> Option<&Topic> {
        self.topics.iter().find(|topic| topic.thread == thread)
    }

    pub fn topic_by_session(&self, session: &str) -> Option<&Topic> {
        self.topics.iter().find(|topic| topic.session == session)
    }

    /// A session's topic: replaces what the thread or the session had.
    pub fn add_topic(&mut self, topic: Topic) {
        self.topics
            .retain(|old| old.thread != topic.thread && old.session != topic.session);
        self.topics.push(topic);
    }

    pub fn forget_topic(&mut self, thread: i64) {
        self.topics.retain(|topic| topic.thread != thread);
    }

    /// A new draft's id: never 0, never one given before.
    pub fn next_draft(&mut self, now_ms: u64) -> i64 {
        let floor = (now_ms / 1000 % 1_000_000_000) as i64;
        self.last_draft = (self.last_draft + 1).max(floor).max(1);
        self.last_draft
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_are_one_per_session_and_thread() {
        let mut store = Store::default();
        let topic = |thread, session: &str| Topic {
            thread,
            session: session.into(),
            ..Default::default()
        };
        store.add_topic(topic(1, "a"));
        store.add_topic(topic(2, "b"));
        store.add_topic(topic(3, "a"));
        assert_eq!(store.topic_by_session("a").unwrap().thread, 3);
        assert!(store.topic_by_thread(1).is_none());
        store.forget_topic(2);
        assert!(store.topic_by_session("b").is_none());
    }

    #[test]
    fn state_of_0_1_loads_as_claude_s_and_rolls_back() {
        let mut host = crate::testing::FakeHost::default();
        // As 0.1.x saved it: no agents, one region message.
        host.storage.insert(
            KEY.into(),
            serde_json::json!({
                "bot": 77,
                "general": 500,
                "region_message": 42,
                "topics": [
                    { "thread": 80, "session": "s1", "project": "/p", "title": "Fix", "head": 81 }
                ],
            }),
        );
        let store = Store::load(&host);
        assert_eq!(store.region_messages.get("claude"), Some(&42));
        let topic = store.topic_by_thread(80).unwrap();
        assert_eq!(
            (topic.agent.as_str(), topic.agent_name.as_str()),
            ("claude", "Claude")
        );
        assert_eq!(topic.head, Some(81));
        // Saved and loaded again: the same; 0.1.x still finds Claude's region message.
        store.save(&mut host);
        assert_eq!(host.storage[KEY]["region_message"], 42);
        assert_eq!(Store::load(&host), store);
        let mut allowed = store.clone();
        allowed.region_messages.clear();
        allowed.save(&mut host);
        assert!(host.storage[KEY]["region_message"].is_null());
        assert!(Store::load(&host).region_messages.is_empty());
    }

    #[test]
    fn another_bot_starts_afresh_and_drafts_only_grow() {
        let mut store = Store {
            bot: Some(1),
            general: Some(5),
            ..Default::default()
        };
        let first = store.next_draft(5_000);
        assert!(store.next_draft(1_000) > first);
        store.for_bot(1);
        assert_eq!(store.general, Some(5));
        store.for_bot(2);
        assert_eq!(store.general, None);
        assert!(store.next_draft(0) > first);
    }
}
