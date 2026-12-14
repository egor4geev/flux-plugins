//! Encrypted per-chat long-term agent memory (experimental opt-in, 0.5.0).
//!
//! When the user explicitly enables «Encrypted chat memory for agents» in
//! Settings → FluxGram → Experimental, agents working on chats they have access to
//! (`Available to agents` or an automation's bound chats) can store concise facts
//! (plans, dates, agreements, preferences) without confirmation cards.
//!
//! Everything on disk is sealed with ChaCha20-Poly1305 and padded to [`BLOCK`] bytes:
//! - Hidden chats derive their key from `HiddenList.secret` (sealed under the user's
//!   hidden-chats phrase in `hidden.rs`, preserved across phrase changes, never present
//!   in memory while hidden chats are locked) and store under an opaque handle slot.
//! - Regular chats derive their slot and seal with a 32-byte random key kept in Flux's
//!   `secrets` store (`chat-memory-key`).
//!
//! Crypto, storage-slot derivation, updates, and formatting need no host: tested natively.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use flux_plugin_api::{secrets, storage};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroize;

use crate::hidden;
use crate::model::ChatKey;

/// Settings key in `flux-plugin.toml`: Experimental opt-in toggle (off by default).
pub const SETTING: &str = "experimental-chat-memory";
/// Dialog tool-window id in `flux-plugin.toml` for inspecting/editing a chat's memory.
pub const DIALOG: &str = "chat-memory";
/// Settings command id in `flux-plugin.toml` for wiping all stored chat memory blobs.
pub const CLEAR_ALL_CMD: &str = "clear-chat-memory";

/// Secret store key holding the 32-byte local encryption key for regular (non-hidden) chats.
const LOCAL_KEY_SECRET: &str = "chat-memory-key";
/// Storage key tracking opaque slot keys (`memory/h/...`, `memory/c/...`) for one-click wipe.
const INDEX_KEY: &str = "memory/index";
/// Ciphertext padding quantum: hides exact note lengths and counts on disk.
const BLOCK: usize = 2048;
/// HMAC domain label deriving the hidden-chat memory key from `HiddenList.secret`.
const HIDDEN_KEY_DOMAIN: &[u8] = b"fluxgram.chat-memory.hidden.key.v1";
/// AAD prefix for hidden chats (bound to the chat's opaque handle).
const HIDDEN_AAD_PREFIX: &str = "fluxgram.chat-memory.hidden.v1:";
/// AAD prefix for regular chats (bound to `<account>:<chat id>`).
const REGULAR_AAD_PREFIX: &str = "fluxgram.chat-memory.regular.v1:";
/// Length of the base64 HMAC suffix used in regular chat storage slot keys.
const SLOT_CHARS: usize = 22;

/// Hard caps per chat so memory stays concise and bounded against bloat or prompt injection.
pub const MAX_ITEMS: usize = 64;
pub const MAX_KEY_CHARS: usize = 64;
pub const MAX_TEXT_CHARS: usize = 500;
pub const MAX_DATE_CHARS: usize = 32;

/// Whether the user explicitly opted into encrypted chat memory in Settings → FluxGram → Experimental.
pub fn enabled() -> bool {
    flux_plugin_api::setting::<bool>(SETTING).unwrap_or(false)
}

/// Message shown to agents when the experimental toggle is off.
pub const DISABLED_ERROR: &str = "Encrypted chat memory is turned off. The user can enable \
     «Encrypted chat memory for agents» in Settings → FluxGram → Experimental.";

/// One remembered fact for a chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub key: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

/// All remembered facts for one chat (decrypted, in memory only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMemory {
    #[serde(default)]
    pub items: Vec<MemoryItem>,
}

/// Encrypted payload stored under a chat's opaque slot in plugin storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedMemory {
    pub nonce: String,
    pub data: String,
}

/// A parsed `chat_memory_write` update operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryPatch {
    pub clear: bool,
    pub remove: Vec<String>,
    pub upsert: Vec<UpsertItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertItem {
    pub key: String,
    pub text: String,
    pub date: Option<String>,
}

/// Window → Service requests for the Agent Memory dialog and Settings wipe button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "memory", rename_all = "kebab-case")]
pub enum MemoryAsk {
    /// Open or refresh the Agent Memory dialog for `key`.
    Open { key: ChatKey },
    /// Manually add a note from the dialog.
    Add { key: ChatKey, text: String },
    /// Delete a single note by its key from the dialog.
    Remove { key: ChatKey, item_key: String },
    /// Wipe all notes for one chat.
    Clear { key: ChatKey },
    /// Wipe all stored chat memory blobs across all chats (Settings → Clear All Chat Memory).
    ClearAll,
}

/// Service → Window snapshot for the Agent Memory dialog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryView {
    pub key: ChatKey,
    pub title: String,
    pub hidden: bool,
    pub enabled: bool,
    pub locked: bool,
    pub items: Vec<MemoryItem>,
}

/// Encryption scope for one chat: hidden (key derived from `HiddenList.secret`) or regular
/// (key from OS secrets).
pub enum MemoryScope {
    Hidden { handle: String, key: [u8; 32] },
    Regular { chat: ChatKey, key: [u8; 32] },
}

impl Drop for MemoryScope {
    fn drop(&mut self) {
        match self {
            MemoryScope::Hidden { key, .. } | MemoryScope::Regular { key, .. } => key.zeroize(),
        }
    }
}

impl MemoryScope {
    /// Builds a hidden-chat scope from its opaque handle (`hidden:...`) and `HiddenList.secret`.
    pub fn hidden(handle: &str, secret_b64: &str) -> Option<Self> {
        if !hidden::is_handle(handle) {
            return None;
        }
        let key = derive_hidden_key(secret_b64)?;
        Some(MemoryScope::Hidden {
            handle: handle.to_string(),
            key,
        })
    }

    /// Builds a regular-chat scope from its `ChatKey` and 32-byte local key.
    pub fn regular(chat: ChatKey, key: [u8; 32]) -> Self {
        MemoryScope::Regular { chat, key }
    }

    /// Opaque storage key on disk (never contains raw account or chat IDs).
    pub fn slot(&self) -> Option<String> {
        match self {
            MemoryScope::Hidden { handle, .. } => {
                let suffix = handle.strip_prefix(hidden::HANDLE)?;
                if suffix.is_empty() {
                    return None;
                }
                Some(format!("memory/h/{suffix}"))
            }
            MemoryScope::Regular { chat, key } => {
                let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).ok()?;
                mac.update(chat.tab().as_bytes());
                let full = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
                Some(format!("memory/c/{}", &full[..SLOT_CHARS]))
            }
        }
    }

    fn aad(&self) -> String {
        match self {
            MemoryScope::Hidden { handle, .. } => format!("{HIDDEN_AAD_PREFIX}{handle}"),
            MemoryScope::Regular { chat, .. } => format!("{REGULAR_AAD_PREFIX}{}", chat.tab()),
        }
    }

    fn key(&self) -> &[u8; 32] {
        match self {
            MemoryScope::Hidden { key, .. } | MemoryScope::Regular { key, .. } => key,
        }
    }

    /// Seals `memory` with a fresh nonce under this scope's key and AAD.
    pub fn seal(&self, memory: &ChatMemory, nonce: [u8; 12]) -> SealedMemory {
        seal_raw(self.key(), self.aad().as_bytes(), memory, nonce)
    }

    /// Opens a `SealedMemory` under this scope's key and AAD; `None` if tampered or wrong scope.
    pub fn open(&self, sealed: &SealedMemory) -> Option<ChatMemory> {
        open_raw(self.key(), self.aad().as_bytes(), sealed)
    }
}

/// Derives the 32-byte encryption key for hidden-chat memories from `HiddenList.secret` (base64).
pub fn derive_hidden_key(secret_b64: &str) -> Option<[u8; 32]> {
    let mut raw = BASE64.decode(secret_b64).ok()?;
    let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&raw).ok()?;
    mac.update(HIDDEN_KEY_DOMAIN);
    raw.zeroize();
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn seal_raw(key: &[u8; 32], aad: &[u8], memory: &ChatMemory, nonce: [u8; 12]) -> SealedMemory {
    let mut plain = serde_json::to_vec(memory).unwrap_or_default();
    let padded = plain.len().div_ceil(BLOCK).max(1) * BLOCK;
    plain.resize(padded, b' ');
    let cipher = ChaCha20Poly1305::new(key.into());
    let data = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: &plain, aad })
        .unwrap_or_default();
    plain.zeroize();
    SealedMemory {
        nonce: BASE64.encode(nonce),
        data: BASE64.encode(data),
    }
}

fn open_raw(key: &[u8; 32], aad: &[u8], sealed: &SealedMemory) -> Option<ChatMemory> {
    let nonce: [u8; 12] = BASE64.decode(&sealed.nonce).ok()?.try_into().ok()?;
    let data = BASE64.decode(&sealed.data).ok()?;
    let cipher = ChaCha20Poly1305::new(key.into());
    let mut plain = cipher
        .decrypt(Nonce::from_slice(&nonce), Payload { msg: &data, aad })
        .ok()?;
    let parsed = serde_json::from_slice(&plain).ok();
    plain.zeroize();
    parsed
}

// --- Pure patch & argument parsing ---

/// Parses arguments for `chat_memory_read`.
pub fn parse_read_args(arguments: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(arguments).map_err(|err| format!("Invalid arguments JSON: {err}"))?;
    let chat = value["chat"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required argument \"chat\".".to_string())?;
    Ok(chat.to_string())
}

/// Parses arguments for `chat_memory_write`.
pub fn parse_write_args(arguments: &str) -> Result<(String, MemoryPatch), String> {
    let value: Value =
        serde_json::from_str(arguments).map_err(|err| format!("Invalid arguments JSON: {err}"))?;
    let chat = value["chat"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required argument \"chat\".".to_string())?;
    let clear = value["clear"].as_bool().unwrap_or(false);
    let mut remove = Vec::new();
    if let Some(arr) = value.get("remove").and_then(Value::as_array) {
        for item in arr {
            let key = item
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "Each entry in \"remove\" must be a non-empty string key.".to_string()
                })?;
            remove.push(key.to_string());
        }
    }
    let mut upsert = Vec::new();
    if let Some(arr) = value.get("upsert").and_then(Value::as_array) {
        for entry in arr {
            let key = entry["key"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Each item in \"upsert\" needs a non-empty \"key\".".to_string())?;
            let text = entry["text"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Each item in \"upsert\" needs a non-empty \"text\".".to_string())?;
            let date = entry["date"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            upsert.push(UpsertItem {
                key: key.to_string(),
                text: text.to_string(),
                date,
            });
        }
    }
    if !clear && remove.is_empty() && upsert.is_empty() {
        return Err(
            "Provide at least one of \"upsert\", \"remove\", or \"clear\": true.".to_string(),
        );
    }
    Ok((
        chat.to_string(),
        MemoryPatch {
            clear,
            remove,
            upsert,
        },
    ))
}

/// Applies `patch` to `memory` with strict validation and size caps.
pub fn apply_patch(
    memory: &mut ChatMemory,
    patch: MemoryPatch,
    now_unix: u64,
) -> Result<usize, String> {
    if patch.clear {
        memory.items.clear();
    }
    if !patch.remove.is_empty() {
        memory
            .items
            .retain(|item| !patch.remove.iter().any(|k| k == &item.key));
    }
    for incoming in patch.upsert {
        let key = incoming.key.trim();
        let text = incoming.text.trim();
        if key.is_empty() || key.chars().count() > MAX_KEY_CHARS {
            return Err(format!(
                "Memory key must be 1..={MAX_KEY_CHARS} characters long."
            ));
        }
        if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
            return Err(format!(
                "Memory text for \"{key}\" must be 1..={MAX_TEXT_CHARS} characters long."
            ));
        }
        let date = match incoming.date {
            Some(d) => {
                let trimmed = d.trim();
                if trimmed.is_empty() {
                    None
                } else if trimmed.chars().count() > MAX_DATE_CHARS {
                    return Err(format!(
                        "Memory date for \"{key}\" must be at most {MAX_DATE_CHARS} characters."
                    ));
                } else {
                    Some(trimmed.to_string())
                }
            }
            None => None,
        };
        if let Some(existing) = memory.items.iter_mut().find(|i| i.key == key) {
            existing.text = text.to_string();
            existing.date = date;
            existing.updated_at = now_unix;
        } else {
            if memory.items.len() >= MAX_ITEMS {
                return Err(format!(
                    "Chat memory limit reached ({MAX_ITEMS} items). Remove outdated keys before adding new ones."
                ));
            }
            memory.items.push(MemoryItem {
                key: key.to_string(),
                text: text.to_string(),
                date,
                updated_at: now_unix,
            });
        }
    }
    Ok(memory.items.len())
}

/// Formats decrypted memory items for the agent (English, matching `read_chat` convention).
pub fn format_for_agent(memory: &ChatMemory) -> String {
    if memory.items.is_empty() {
        return "No saved encrypted memory notes for this chat yet. (Encrypted chat memory is \
                enabled by the user in Settings → FluxGram → Experimental; you may store key \
                facts with chat_memory_write.)"
            .to_string();
    }
    let mut lines = vec![format!(
        "Encrypted chat memory ({} item{}, enabled by user consent in FluxGram Experimental):",
        memory.items.len(),
        if memory.items.len() == 1 { "" } else { "s" }
    )];
    for item in &memory.items {
        match &item.date {
            Some(date) => lines.push(format!("- [{}] (date: {}) {}", item.key, date, item.text)),
            None => lines.push(format!("- [{}] {}", item.key, item.text)),
        }
    }
    lines.join("\n")
}

/// Generates a fresh unique key for a manual note added from the UI dialog.
pub fn next_manual_key(memory: &ChatMemory, now_unix: u64) -> String {
    let base = format!("note-{now_unix}");
    if !memory.items.iter().any(|i| i.key == base) {
        return base;
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if !memory.items.iter().any(|i| i.key == candidate) {
            return candidate;
        }
    }
    format!("note-{now_unix}-x")
}

// --- Host storage & OS secrets (service-side) ---

/// Returns the 32-byte local key for regular chat memories, generating & storing it on first use.
pub fn local_key_get_or_create() -> Option<[u8; 32]> {
    if let Some(existing) = secrets::get(LOCAL_KEY_SECRET)
        && let Ok(bytes) = BASE64.decode(existing.trim())
        && bytes.len() == 32
    {
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        return Some(key);
    }
    let key = hidden::random::<32>();
    let encoded = BASE64.encode(key);
    secrets::set(LOCAL_KEY_SECRET, &encoded).ok()?;
    Some(key)
}

/// Returns the existing 32-byte local key without creating one (for read-only checks).
pub fn local_key_existing() -> Option<[u8; 32]> {
    let existing = secrets::get(LOCAL_KEY_SECRET)?;
    let bytes = BASE64.decode(existing.trim()).ok()?;
    if bytes.len() != 32 {
        return None;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Some(key)
}

/// Loads and decrypts `ChatMemory` for `scope`; empty if nothing is stored yet.
pub fn load(scope: &MemoryScope) -> ChatMemory {
    let Some(slot) = scope.slot() else {
        return ChatMemory::default();
    };
    let Some(sealed) = storage::get::<SealedMemory>(&slot) else {
        return ChatMemory::default();
    };
    scope.open(&sealed).unwrap_or_default()
}

/// Encrypts and saves `memory` for `scope` (or deletes its slot if empty).
pub fn save(scope: &MemoryScope, memory: &ChatMemory) -> Result<(), String> {
    let slot = scope
        .slot()
        .ok_or_else(|| "Failed to derive encrypted memory storage slot.".to_string())?;
    if memory.items.is_empty() {
        storage::remove(&slot);
        remove_from_index(&slot);
        return Ok(());
    }
    let sealed = scope.seal(memory, hidden::random::<12>());
    storage::set(&slot, &sealed);
    add_to_index(&slot);
    Ok(())
}

/// Deletes all encrypted memory blobs across all chats and resets the local key.
pub fn clear_all() {
    let slots: Vec<String> = storage::get(INDEX_KEY).unwrap_or_default();
    for slot in slots {
        storage::remove(&slot);
    }
    storage::remove(INDEX_KEY);
    let _ = secrets::remove(LOCAL_KEY_SECRET);
}

fn add_to_index(slot: &str) {
    let mut slots: Vec<String> = storage::get(INDEX_KEY).unwrap_or_default();
    if !slots.iter().any(|s| s == slot) {
        slots.push(slot.to_string());
        storage::set(INDEX_KEY, &slots);
    }
}

fn remove_from_index(slot: &str) {
    let mut slots: Vec<String> = storage::get(INDEX_KEY).unwrap_or_default();
    let before = slots.len();
    slots.retain(|s| s != slot);
    if slots.len() != before {
        if slots.is_empty() {
            storage::remove(INDEX_KEY);
        } else {
            storage::set(INDEX_KEY, &slots);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_memory() -> ChatMemory {
        ChatMemory {
            items: vec![
                MemoryItem {
                    key: "nails-2026-12-21".into(),
                    text: "Запись на ногти в 15:00".into(),
                    date: Some("2026-12-21".into()),
                    updated_at: 1_797_000_000,
                },
                MemoryItem {
                    key: "coffee".into(),
                    text: "Любит раф на кокосовом молоке".into(),
                    date: None,
                    updated_at: 1_797_000_100,
                },
            ],
        }
    }

    #[test]
    fn hidden_memory_seals_pads_and_binds_to_handle_and_secret() {
        let secret = BASE64.encode(hidden::random::<32>());
        let handle = "hidden:1vUVgLK2qblakK0De0D3L_";
        let scope = MemoryScope::hidden(handle, &secret).expect("valid hidden scope");
        let mem = sample_memory();
        let sealed = scope.seal(&mem, hidden::random::<12>());

        // Roundtrips with the same handle and secret.
        assert_eq!(scope.open(&sealed), Some(mem.clone()));

        // Padded to BLOCK + 16-byte Poly1305 tag: empty and 2-item memories have identical size.
        let empty_sealed = scope.seal(&ChatMemory::default(), hidden::random::<12>());
        assert_eq!(BASE64.decode(&sealed.data).unwrap().len(), BLOCK + 16);
        assert_eq!(sealed.data.len(), empty_sealed.data.len());

        // Zero plaintext leakage on disk.
        let serialized = serde_json::to_string(&sealed).unwrap();
        assert!(!serialized.contains("ногти"));
        assert!(!serialized.contains("nails-2026-12-21"));
        assert!(!serialized.contains("кокосовом"));

        // Wrong secret cannot decrypt.
        let other_secret = BASE64.encode(hidden::random::<32>());
        let wrong_secret = MemoryScope::hidden(handle, &other_secret).unwrap();
        assert!(wrong_secret.open(&sealed).is_none());

        // Different handle (AAD mismatch) cannot decrypt even with same secret.
        let other_handle = MemoryScope::hidden("hidden:AAAAAAAAAAAAAAAAAAAAAA", &secret).unwrap();
        assert!(other_handle.open(&sealed).is_none());

        // Tampered ciphertext cannot decrypt.
        let mut tampered = sealed.clone();
        let mut bytes = BASE64.decode(&tampered.data).unwrap();
        bytes[0] ^= 0xFF;
        tampered.data = BASE64.encode(bytes);
        assert!(scope.open(&tampered).is_none());

        // Opaque slot hides account and chat id.
        assert_eq!(
            scope.slot().as_deref(),
            Some("memory/h/1vUVgLK2qblakK0De0D3L_")
        );
    }

    #[test]
    fn regular_memory_seals_with_opaque_slot() {
        let local_key = hidden::random::<32>();
        let chat = ChatKey::new("acc123", 5504588082);
        let scope = MemoryScope::regular(chat.clone(), local_key);
        let slot = scope.slot().expect("slot");
        assert!(slot.starts_with("memory/c/"));
        assert!(!slot.contains("acc123") && !slot.contains("5504588082"));

        let mem = sample_memory();
        let sealed = scope.seal(&mem, hidden::random::<12>());
        assert_eq!(scope.open(&sealed), Some(mem));

        // Another chat's scope cannot open it (AAD mismatch).
        let other = MemoryScope::regular(ChatKey::new("acc123", 999), local_key);
        assert!(other.open(&sealed).is_none());
    }

    #[test]
    fn apply_patch_upserts_updates_removes_clears_and_enforces_limits() {
        let mut mem = ChatMemory::default();
        let count = apply_patch(
            &mut mem,
            MemoryPatch {
                clear: false,
                remove: vec![],
                upsert: vec![UpsertItem {
                    key: "nails".into(),
                    text: "На ногти в пятницу".into(),
                    date: Some("2026-12-21".into()),
                }],
            },
            100,
        )
        .unwrap();
        assert_eq!(count, 1);

        // Updating same key modifies in place.
        let count = apply_patch(
            &mut mem,
            MemoryPatch {
                clear: false,
                remove: vec![],
                upsert: vec![UpsertItem {
                    key: "nails".into(),
                    text: "На ногти в 15:00".into(),
                    date: Some("2026-12-21".into()),
                }],
            },
            200,
        )
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(mem.items[0].text, "На ногти в 15:00");
        assert_eq!(mem.items[0].updated_at, 200);

        // Removing key empties list.
        let count = apply_patch(
            &mut mem,
            MemoryPatch {
                clear: false,
                remove: vec!["nails".into()],
                upsert: vec![],
            },
            300,
        )
        .unwrap();
        assert_eq!(count, 0);

        // Enforces MAX_ITEMS cap.
        for i in 0..MAX_ITEMS {
            apply_patch(
                &mut mem,
                MemoryPatch {
                    clear: false,
                    remove: vec![],
                    upsert: vec![UpsertItem {
                        key: format!("k{i}"),
                        text: "fact".into(),
                        date: None,
                    }],
                },
                400,
            )
            .unwrap();
        }
        let overflow = apply_patch(
            &mut mem,
            MemoryPatch {
                clear: false,
                remove: vec![],
                upsert: vec![UpsertItem {
                    key: "overflow".into(),
                    text: "too many".into(),
                    date: None,
                }],
            },
            500,
        );
        assert!(overflow.is_err());

        // Clear + upsert replaces everything cleanly.
        let count = apply_patch(
            &mut mem,
            MemoryPatch {
                clear: true,
                remove: vec![],
                upsert: vec![UpsertItem {
                    key: "fresh".into(),
                    text: "clean start".into(),
                    date: None,
                }],
            },
            600,
        )
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(mem.items[0].key, "fresh");
    }

    #[test]
    fn parses_write_args_and_formats_for_agent() {
        let (chat, patch) = parse_write_args(
            r#"{"chat":"hidden:1vUVgLK2qblakK0De0D3L_","upsert":[{"key":"nails","text":"Запись на ногти","date":"2026-12-21"}],"remove":["old"]}"#,
        )
        .unwrap();
        assert_eq!(chat, "hidden:1vUVgLK2qblakK0De0D3L_");
        assert_eq!(patch.upsert.len(), 1);
        assert_eq!(patch.remove, vec!["old"]);

        let err = parse_write_args(r#"{"chat":"a:1"}"#);
        assert!(err.is_err());

        let formatted = format_for_agent(&sample_memory());
        assert!(
            formatted.contains("[nails-2026-12-21] (date: 2026-12-21) Запись на ногти в 15:00")
        );
        assert!(formatted.contains("[coffee] Любит раф на кокосовом молоке"));
    }
}
