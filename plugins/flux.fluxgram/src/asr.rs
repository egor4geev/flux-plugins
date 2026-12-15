//! Local Russian speech-to-text (Sber GigaAM v3 + Silero VAD via optional helper `fluxgram-asr`)
//! and in-memory visual media preparation (video-note storyboards and photos) for FluxGram 0.6.0.
//!
//! Privacy & safety invariants:
//! - Both experimental toggles (`experimental-voice-asr` and `experimental-vision-media`) are
//!   independent and off by default.
//! - Audio transcription runs 100% locally in `fluxgram-asr`; audio never leaves the device.
//! - Video-note storyboard frames and resized photos live strictly in RAM and are never written
//!   to disk.
//! - Cached transcripts are encrypted at rest with ChaCha20-Poly1305 and 2048-byte padding:
//!   hidden chats derive their key from `HiddenList.secret` (unavailable while locked), regular
//!   chats use a 32-byte key in Flux's OS secret store.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use flux_plugin_api::automation::{EventScope, MediaAttachment, TriggerEvent};
use flux_plugin_api::conversation::{MessageTranscript, TranscriptState};
use flux_plugin_api::media::{self, StoryboardOptions};
use flux_plugin_api::process::{self, OutputChannel, ProcessOutput};
use flux_plugin_api::settings::{self, Tone};
use flux_plugin_api::{log, notify, secrets, storage, timers, tr, trf};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::Zeroize;

use crate::claude::duration;
use crate::hidden;
use crate::model::{ChatKey, Lines, Words};
use crate::profile::size_text;
use crate::service::HostWords;
use crate::store::Store;

/// Helper name declared in `flux-plugin.toml` (`[[helpers]]`).
pub const HELPER: &str = "fluxgram-asr";
/// Independent opt-in toggle #1: local GigaAM v3 transcription (off by default).
pub const SETTING_ASR: &str = "experimental-voice-asr";
/// Sub-option under local transcription: auto-transcribe incoming messages for automations.
pub const SETTING_AUTO_ASR: &str = "experimental-voice-asr-auto";
/// Independent opt-in toggle #2: video-note storyboards & photos for agents (off by default).
pub const SETTING_VISION: &str = "experimental-vision-media";
/// Status line key in Settings → FluxGram → Experimental.
pub const STATUS_KEY: &str = "asr-model-status";
/// Commands declared in `flux-plugin.toml`.
pub const DOWNLOAD_CMD: &str = "download-asr-model";
pub const DELETE_CMD: &str = "delete-asr-model";
/// Action id emitted when the user clicks the `Aa` / `Retry` pill in a chat conversation.
pub const TRANSCRIBE_ACTION: &str = "transcribe";

/// Maximum video/GIF file size `view_media` will download automatically (50 MB).
pub const MAX_VISION_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Maximum cached transcripts retained per chat.
const MAX_CACHED_PER_CHAT: usize = 200;
/// Idle timeout before closing `fluxgram-asr` stdin so it exits and releases RAM.
const HELPER_IDLE_SECS: u64 = 180;

/// Secret store key for regular (non-hidden) chat transcript cache encryption.
const LOCAL_KEY_SECRET: &str = "transcripts-key";
/// Storage index tracking opaque transcript slots.
const INDEX_KEY: &str = "transcripts/index";
/// Ciphertext padding quantum (matches `memory.rs`).
const BLOCK: usize = 2048;
/// Domain separation for hidden-chat transcript keys derived from `HiddenList.secret`.
const HIDDEN_KEY_DOMAIN: &[u8] = b"fluxgram.transcripts.hidden.key.v1";
const HIDDEN_AAD_PREFIX: &str = "fluxgram.transcripts.hidden.v1:";
const REGULAR_AAD_PREFIX: &str = "fluxgram.transcripts.regular.v1:";
const SLOT_CHARS: usize = 22;

/// Error returned to agents when local transcription is disabled.
pub const ASR_DISABLED_ERROR: &str = "Local speech transcription is turned off. The user can \
     enable «Local voice & video-note transcription (GigaAM v3)» in Settings → FluxGram → \
     Experimental.";

/// Error returned to agents when the model has not been downloaded yet.
pub const MODEL_NOT_DOWNLOADED_ERROR: &str = "The local Russian speech model is not downloaded \
     yet (~260 MB). Ask the user to click «Download Speech Model» in Settings → FluxGram → \
     Experimental (or click →A on any voice message).";

/// Error returned to agents when visual media inspection is disabled.
pub const VISION_DISABLED_ERROR: &str = "Visual media inspection is turned off. The user can \
     enable «Send video-note frames and photos to agents in automations» in Settings → FluxGram → \
     Experimental.";

/// Whether local Russian voice/video-note transcription is enabled.
pub fn asr_enabled() -> bool {
    flux_plugin_api::setting::<bool>(SETTING_ASR).unwrap_or(false)
}

/// Whether incoming voice/video-note messages should be auto-transcribed for automations.
pub fn auto_asr_enabled() -> bool {
    asr_enabled() && flux_plugin_api::setting::<bool>(SETTING_AUTO_ASR).unwrap_or(true)
}

/// Whether sending video-note storyboards and photos to agents (and `view_media`) is enabled.
pub fn vision_enabled() -> bool {
    flux_plugin_api::setting::<bool>(SETTING_VISION).unwrap_or(false)
}

/// Directory inside plugin storage where `fluxgram-asr` stores ONNX Runtime + models.
pub fn models_dir() -> String {
    format!("{}/asr/models", storage::dir())
}

// --- Model disk status (zero helper spawns) ---

/// Cheap on-disk check matching `helpers/fluxgram-asr/src/models.rs` `.verified` markers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelDiskStatus {
    Ready { bytes: u64 },
    NotDownloaded,
}

pub fn model_disk_status() -> ModelDiskStatus {
    model_disk_status_in(Path::new(&models_dir()))
}

pub fn models_ready_on_disk() -> bool {
    matches!(model_disk_status(), ModelDiskStatus::Ready { .. })
}

pub fn model_disk_status_in(dir: &Path) -> ModelDiskStatus {
    let required = [
        "v3_e2e_ctc.int8.onnx",
        "v3_e2e_ctc_vocab.txt",
        "silero_vad_16k_op15.onnx",
    ];
    let mut total = 0u64;
    for name in required {
        let file = dir.join(name);
        let marker = dir.join(format!("{name}.verified"));
        let Ok(meta) = std::fs::metadata(&file) else {
            return ModelDiskStatus::NotDownloaded;
        };
        if !meta.is_file() || meta.len() == 0 || !marker.is_file() {
            return ModelDiskStatus::NotDownloaded;
        }
        total += meta.len();
    }
    match find_verified_ort_library(dir) {
        Some(bytes) => ModelDiskStatus::Ready {
            bytes: total + bytes,
        },
        None => ModelDiskStatus::NotDownloaded,
    }
}

/// Returns true if `name` is an ONNX Runtime shared library filename produced by `fluxgram-asr`
/// (e.g. `libonnxruntime.1.23.2.dylib`, `libonnxruntime.dylib`, `onnxruntime.dll`,
/// `libonnxruntime.so`, `libonnxruntime.so.1.23.2`).
fn is_ort_library_name(name: &str) -> bool {
    if name.ends_with(".verified") || name.ends_with(".part") || name.ends_with(".extract") {
        return false;
    }
    if name.eq_ignore_ascii_case("onnxruntime.dll") {
        return true;
    }
    if !name.starts_with("libonnxruntime") {
        return false;
    }
    name.ends_with(".dylib") || name.ends_with(".so") || name.contains(".so.")
}

/// Checks for a verified ONNX Runtime shared library in `dir` — first via known filenames, then
/// scanning `dir` so version bumps (e.g. `libonnxruntime.1.23.2.dylib`) never break detection.
fn find_verified_ort_library(dir: &Path) -> Option<u64> {
    let check_file = |file: &Path| -> Option<u64> {
        let meta = std::fs::metadata(file).ok()?;
        if !meta.is_file() || meta.len() == 0 {
            return None;
        }
        let mut marker = file.as_os_str().to_os_string();
        marker.push(".verified");
        Path::new(&marker).is_file().then_some(meta.len())
    };

    let known = [
        "libonnxruntime.1.23.2.dylib",
        "onnxruntime.dll",
        "libonnxruntime.dylib",
        "libonnxruntime.so",
    ];
    for name in known {
        if let Some(bytes) = check_file(&dir.join(name)) {
            return Some(bytes);
        }
    }

    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_ort_library_name(name)
            && let Some(bytes) = check_file(&path)
        {
            return Some(bytes);
        }
    }
    None
}

/// Removes downloaded model files directly from `<data>/asr/models` (used when the helper is idle).
pub fn delete_models_on_disk() -> Result<(), String> {
    let dir_str = models_dir();
    let dir = Path::new(&dir_str);
    if !dir.exists() {
        return Ok(());
    }
    std::fs::remove_dir_all(dir).map_err(|err| err.to_string())
}

/// Updates the `asr-model-status` status line in Settings → FluxGram → Experimental.
pub fn refresh_settings_status(downloading_pct: Option<u32>, last_error: Option<&str>) {
    if let Some(pct) = downloading_pct {
        let pct_str = pct.to_string();
        settings::busy(
            STATUS_KEY,
            &trf("Downloading Russian speech model… {0}%", &[&pct_str]),
        );
        return;
    }
    if let Some(err) = last_error {
        settings::status(
            STATUS_KEY,
            &trf("Speech model error: {0}", &[&err]),
            Tone::Error,
        );
        return;
    }
    match model_disk_status() {
        ModelDiskStatus::Ready { bytes } => {
            let size = size_text(bytes, &HostWords);
            settings::status(
                STATUS_KEY,
                &trf("Speech model ready ({0})", &[&size]),
                Tone::Success,
            );
        }
        ModelDiskStatus::NotDownloaded => {
            settings::status(
                STATUS_KEY,
                &tr("Speech model not downloaded (~260 MB)"),
                Tone::Muted,
            );
        }
    }
}

// --- Window ⇄ Service messages ---

/// Window → Service requests for speech transcription and model management.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "asr", rename_all = "kebab-case")]
pub enum AsrAsk {
    /// User clicked `Aa` / `Retry` on a voice or round video message in a chat tab.
    Transcribe { key: ChatKey, message: String },
    /// Window wants cached/in-flight transcript overlays for an open chat tab.
    SyncChat { key: ChatKey },
    /// User clicked «Download Speech Model» in Settings → FluxGram → Experimental.
    DownloadModel,
    /// User confirmed «Delete Speech Model» in Settings → FluxGram → Experimental.
    DeleteModel,
}

/// Service → Window notifications updating transcript overlays in open chat tabs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "asr", rename_all = "kebab-case")]
pub enum AsrNote {
    /// Apply or update transcript overlays in `key`'s open tab.
    Overlays {
        key: ChatKey,
        items: Vec<TranscriptOverlay>,
    },
    /// Clear transcript overlays in `key`'s open tab (empty = clear all).
    Clear { key: ChatKey, messages: Vec<String> },
}

/// Serializable state of one message's transcript overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverlayState {
    Idle,
    Pending,
    Ready,
    Failed,
}

/// Serializable transcript overlay mirrored to `flux_plugin_api::conversation::MessageTranscript`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptOverlay {
    pub message: String,
    pub state: OverlayState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl TranscriptOverlay {
    pub fn idle(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            state: OverlayState::Idle,
            text: None,
        }
    }

    pub fn pending(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            state: OverlayState::Pending,
            text: None,
        }
    }

    pub fn ready(message: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            state: OverlayState::Ready,
            text: Some(text.into()),
        }
    }

    pub fn failed(message: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            state: OverlayState::Failed,
            text: Some(reason.into()),
        }
    }

    pub fn into_api(self) -> MessageTranscript {
        MessageTranscript {
            message: self.message,
            state: match self.state {
                OverlayState::Idle => TranscriptState::Idle,
                OverlayState::Pending => TranscriptState::Pending,
                OverlayState::Ready => TranscriptState::Ready,
                OverlayState::Failed => TranscriptState::Failed,
            },
            text: self.text,
            action: TRANSCRIBE_ACTION.to_string(),
        }
    }
}

// --- Encrypted per-chat transcript cache ---

/// Decrypted map of `message_id -> transcript` for one chat (in RAM only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptStore {
    #[serde(default)]
    pub entries: BTreeMap<i64, String>,
}

impl TranscriptStore {
    pub fn insert(&mut self, message_id: i64, text: String) {
        self.entries.insert(message_id, text);
        while self.entries.len() > MAX_CACHED_PER_CHAT {
            self.entries.pop_first();
        }
    }

    pub fn get(&self, message_id: i64) -> Option<&str> {
        self.entries.get(&message_id).map(String::as_str)
    }
}

/// Sealed ciphertext blob stored under an opaque key in plugin storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedTranscripts {
    pub nonce: String,
    pub data: String,
}

/// Encryption scope for one chat's transcript cache.
pub enum TranscriptScope {
    Hidden { handle: String, key: [u8; 32] },
    Regular { chat: ChatKey, key: [u8; 32] },
}

impl Drop for TranscriptScope {
    fn drop(&mut self) {
        match self {
            TranscriptScope::Hidden { key, .. } | TranscriptScope::Regular { key, .. } => {
                key.zeroize();
            }
        }
    }
}

impl TranscriptScope {
    pub fn hidden(handle: &str, secret_b64: &str) -> Option<Self> {
        if !hidden::is_handle(handle) {
            return None;
        }
        let key = derive_hidden_key(secret_b64)?;
        Some(TranscriptScope::Hidden {
            handle: handle.to_string(),
            key,
        })
    }

    pub fn regular(chat: ChatKey, key: [u8; 32]) -> Self {
        TranscriptScope::Regular { chat, key }
    }

    pub fn slot(&self) -> Option<String> {
        match self {
            TranscriptScope::Hidden { handle, .. } => {
                let suffix = handle.strip_prefix(hidden::HANDLE)?;
                if suffix.is_empty() {
                    return None;
                }
                Some(format!("transcripts/h/{suffix}"))
            }
            TranscriptScope::Regular { chat, key } => {
                let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).ok()?;
                mac.update(chat.tab().as_bytes());
                let full = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
                Some(format!("transcripts/c/{}", &full[..SLOT_CHARS]))
            }
        }
    }

    fn aad(&self) -> String {
        match self {
            TranscriptScope::Hidden { handle, .. } => format!("{HIDDEN_AAD_PREFIX}{handle}"),
            TranscriptScope::Regular { chat, .. } => {
                format!("{REGULAR_AAD_PREFIX}{}", chat.tab())
            }
        }
    }

    fn key(&self) -> &[u8; 32] {
        match self {
            TranscriptScope::Hidden { key, .. } | TranscriptScope::Regular { key, .. } => key,
        }
    }

    pub fn seal(&self, store: &TranscriptStore, nonce: [u8; 12]) -> SealedTranscripts {
        let mut plain = serde_json::to_vec(store).unwrap_or_default();
        let padded = plain.len().div_ceil(BLOCK).max(1) * BLOCK;
        plain.resize(padded, b' ');
        let cipher = ChaCha20Poly1305::new(self.key().into());
        let data = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &plain,
                    aad: self.aad().as_bytes(),
                },
            )
            .unwrap_or_default();
        plain.zeroize();
        SealedTranscripts {
            nonce: BASE64.encode(nonce),
            data: BASE64.encode(data),
        }
    }

    pub fn open(&self, sealed: &SealedTranscripts) -> Option<TranscriptStore> {
        let nonce: [u8; 12] = BASE64.decode(&sealed.nonce).ok()?.try_into().ok()?;
        let data = BASE64.decode(&sealed.data).ok()?;
        let cipher = ChaCha20Poly1305::new(self.key().into());
        let mut plain = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &data,
                    aad: self.aad().as_bytes(),
                },
            )
            .ok()?;
        let parsed = serde_json::from_slice(&plain).ok();
        plain.zeroize();
        parsed
    }
}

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
    secrets::set(LOCAL_KEY_SECRET, &BASE64.encode(key)).ok()?;
    Some(key)
}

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

pub fn load_transcripts(scope: &TranscriptScope) -> TranscriptStore {
    let Some(slot) = scope.slot() else {
        return TranscriptStore::default();
    };
    let Some(sealed) = storage::get::<SealedTranscripts>(&slot) else {
        return TranscriptStore::default();
    };
    scope.open(&sealed).unwrap_or_default()
}

pub fn save_transcripts(scope: &TranscriptScope, store: &TranscriptStore) {
    let Some(slot) = scope.slot() else {
        return;
    };
    if store.entries.is_empty() {
        storage::remove(&slot);
        return;
    }
    let sealed = scope.seal(store, hidden::random::<12>());
    storage::set(&slot, &sealed);
    let mut index: Vec<String> = storage::get(INDEX_KEY).unwrap_or_default();
    if !index.iter().any(|s| s == &slot) {
        index.push(slot);
        storage::set(INDEX_KEY, &index);
    }
}

// --- TDLib media extraction & storyboard/image preparation ---

/// Kind of media carried by a TDLib message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Voice,
    VideoNote,
    Photo,
    Video,
    Animation,
}

impl MediaKind {
    pub fn is_audio(self) -> bool {
        matches!(self, MediaKind::Voice | MediaKind::VideoNote)
    }

    pub fn is_visual(self) -> bool {
        matches!(
            self,
            MediaKind::Photo | MediaKind::VideoNote | MediaKind::Video | MediaKind::Animation
        )
    }

    /// Value placed in automation trigger payload `media_kind`.
    pub fn trigger_kind(self) -> Option<&'static str> {
        match self {
            MediaKind::Voice => Some("voice"),
            MediaKind::VideoNote => Some("video_note"),
            MediaKind::Photo => Some("photo"),
            MediaKind::Video | MediaKind::Animation => None,
        }
    }

    pub fn english_label(self) -> &'static str {
        match self {
            MediaKind::Voice => "Voice message",
            MediaKind::VideoNote => "Video message",
            MediaKind::Photo => "Photo",
            MediaKind::Video => "Video",
            MediaKind::Animation => "GIF",
        }
    }
}

/// Extracted TDLib file metadata for a media message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSource {
    pub kind: MediaKind,
    pub file_id: i64,
    pub path: Option<String>,
    pub duration: u32,
    pub size_bytes: u64,
    pub caption: String,
}

/// Extracts voice, round-video, photo, video, or GIF metadata from a TDLib message JSON.
pub fn extract_media(store: &Store, message: &Value) -> Option<MediaSource> {
    let content = &message["content"];
    let caption = content["caption"]["text"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();

    let from_file = |kind: MediaKind, file: &Value, dur: u32| -> Option<MediaSource> {
        let file_id = file["id"].as_i64().filter(|&id| id != 0)?;
        let path = store
            .file_path(file_id)
            .map(str::to_string)
            .or_else(|| crate::model::downloaded(file));
        let size_bytes = file["size"]
            .as_u64()
            .filter(|&s| s > 0)
            .or_else(|| file["expected_size"].as_u64())
            .unwrap_or_default();
        Some(MediaSource {
            kind,
            file_id,
            path,
            duration: dur,
            size_bytes,
            caption: caption.clone(),
        })
    };

    match content["@type"].as_str().unwrap_or_default() {
        "messageVoiceNote" => {
            let voice = &content["voice_note"];
            let dur = voice["duration"].as_u64().unwrap_or_default() as u32;
            from_file(MediaKind::Voice, &voice["voice"], dur)
        }
        "messageVideoNote" => {
            let note = &content["video_note"];
            let dur = note["duration"].as_u64().unwrap_or_default() as u32;
            from_file(MediaKind::VideoNote, &note["video"], dur)
        }
        "messagePhoto" => {
            let sizes = content["photo"]["sizes"].as_array()?;
            let chosen = pick_photo_size(sizes)?;
            from_file(MediaKind::Photo, &chosen["photo"], 0)
        }
        "messageVideo" => {
            let video = &content["video"];
            let dur = video["duration"].as_u64().unwrap_or_default() as u32;
            from_file(MediaKind::Video, &video["video"], dur)
        }
        "messageAnimation" => {
            let anim = &content["animation"];
            let dur = anim["duration"].as_u64().unwrap_or_default() as u32;
            from_file(MediaKind::Animation, &anim["animation"], dur)
        }
        _ => None,
    }
}

/// Picks a crisp yet compact photo size: smallest size with `max(w, h) >= 800`, or the largest.
fn pick_photo_size(sizes: &[Value]) -> Option<&Value> {
    let dim = |s: &&Value| {
        s["width"]
            .as_u64()
            .unwrap_or_default()
            .max(s["height"].as_u64().unwrap_or_default())
    };
    sizes
        .iter()
        .filter(|s| s["photo"]["id"].as_i64().is_some_and(|id| id != 0))
        .filter(|s| dim(s) >= 800)
        .min_by_key(dim)
        .or_else(|| {
            sizes
                .iter()
                .filter(|s| s["photo"]["id"].as_i64().is_some_and(|id| id != 0))
                .max_by_key(dim)
        })
}

/// Storyboard framing tuned for Telegram round video messages and short clips.
pub fn storyboard_options(duration_secs: u32) -> StoryboardOptions {
    StoryboardOptions {
        max_frames: if duration_secs > 35 { 12 } else { 9 },
        interval_secs: 2.5,
        tile_size: 320,
        jpeg_quality: 82,
    }
}

/// Prepared RAM-only visual attachment ready for an automation trigger or `view_media` tool reply.
#[derive(Debug, Clone)]
pub struct PreparedVisual {
    pub media_type: String,
    pub data: Vec<u8>,
    pub caption: String,
    pub detail: String,
}

impl PreparedVisual {
    pub fn into_trigger_attachment(self) -> MediaAttachment {
        MediaAttachment {
            media_type: self.media_type,
            data: self.data,
            caption: Some(self.caption),
        }
    }
}

/// Decodes a downloaded photo or video into a compact in-memory JPEG (photo or timestamped storyboard).
pub fn prepare_visual(
    kind: MediaKind,
    path: &str,
    duration_secs: u32,
) -> Result<PreparedVisual, String> {
    match kind {
        MediaKind::Photo => {
            let img = media::prepare_image(path, 1280, 82)?;
            let detail = format!("{}×{}", img.width, img.height);
            Ok(PreparedVisual {
                media_type: img.media_type,
                data: img.data,
                caption: format!("Photo ({detail})"),
                detail,
            })
        }
        MediaKind::VideoNote | MediaKind::Video | MediaKind::Animation => {
            let sb = media::video_storyboard(path, storyboard_options(duration_secs))?;
            let ts: Vec<String> = sb
                .timestamps_ms
                .iter()
                .map(|&ms| duration((ms as i64 + 500) / 1000))
                .collect();
            let frames = sb.frame_count;
            let dur_secs = i64::from(((sb.duration_ms + 500) / 1000).max(duration_secs));
            let dur_str = duration(dur_secs);
            let caption = format!(
                "{} ({dur_str}) storyboard collage ({frames} frame{}, {}×{}, timestamps: {})",
                kind.english_label(),
                if frames == 1 { "" } else { "s" },
                sb.width,
                sb.height,
                ts.join(", "),
            );
            let detail = HostWords.count(u64::from(frames), "{0} frame", "{0} frames");
            Ok(PreparedVisual {
                media_type: "image/jpeg".to_string(),
                data: sb.jpeg,
                caption,
                detail,
            })
        }
        MediaKind::Voice => Err("Voice messages do not contain visual frames.".into()),
    }
}

/// Enriches automation trigger events' JSON payloads with `media_kind` and `transcript`
/// (and appends the transcript to `text` so flows reading `{{event.text}}` get it directly).
pub fn enrich_trigger_events(
    events: &mut [(TriggerEvent, EventScope)],
    media_kind: Option<&str>,
    transcript: Option<&str>,
) {
    let transcript = transcript.map(str::trim).filter(|s| !s.is_empty());
    if media_kind.is_none() && transcript.is_none() {
        return;
    }
    for (event, _) in events.iter_mut() {
        let Ok(mut payload) = serde_json::from_str::<Value>(&event.payload) else {
            continue;
        };
        let Some(obj) = payload.as_object_mut() else {
            continue;
        };
        if let Some(kind) = media_kind {
            obj.insert("media_kind".to_string(), json!(kind));
        }
        if let Some(text) = transcript {
            obj.insert("transcript".to_string(), json!(text));
            let base = obj
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let combined = if base.is_empty() {
                format!("Transcript: {text}")
            } else {
                format!("{base}\nTranscript: {text}")
            };
            obj.insert("text".to_string(), json!(combined));
        }
        event.payload = payload.to_string();
    }
}

// --- Tool arguments for `transcribe` and `view_media` ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaToolArgs {
    pub chat: String,
    pub message_id: i64,
}

pub fn parse_media_tool_args(arguments: &str) -> Result<MediaToolArgs, String> {
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let chat = args["chat"].as_str().unwrap_or_default().trim().to_string();
    if chat.is_empty() {
        return Err("Give the chat's key (`chat`): the `chats` tool lists them.".into());
    }
    let message_id = match &args["message_id"] {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().trim_matches(['[', ']', '#']).parse().ok(),
        _ => None,
    }
    .ok_or("`message_id` is a message's id, as the lines show it: [id].")?;
    Ok(MediaToolArgs { chat, message_id })
}

// --- `fluxgram-asr` native helper client ---

/// A transcription job queued while the speech model downloads.
struct QueuedTranscribe {
    job_id: u64,
    pcm_s16le: Vec<u8>,
}

/// Completed transcription result returned from `fluxgram-asr`.
#[derive(Debug)]
pub struct TranscribeResult {
    pub job_id: u64,
    pub result: Result<String, String>,
}

/// Manages the optional `fluxgram-asr` child process and JSON-lines protocol.
#[derive(Default)]
pub struct AsrHelper {
    process: Option<u64>,
    lines: Lines,
    next_req: u64,
    downloading: bool,
    download_req: Option<u64>,
    delete_req: Option<u64>,
    last_pct: Option<u32>,
    /// Helper request id -> caller `job_id`.
    in_flight: HashMap<u64, u64>,
    /// Jobs waiting for an in-progress model download to finish.
    queued_after_download: Vec<QueuedTranscribe>,
    idle_timer: Option<u64>,
}

impl AsrHelper {
    pub fn owns_process(&self, process_id: u64) -> bool {
        self.process == Some(process_id)
    }

    pub fn owns_timer(&self, timer_id: u64) -> bool {
        self.idle_timer == Some(timer_id)
    }

    /// Re-publishes the current speech model status (progress if downloading, else disk state)
    /// to Settings → FluxGram → Experimental across all open windows.
    pub fn refresh_status(&self) {
        let pct = if self.downloading {
            self.last_pct.or(Some(0))
        } else {
            None
        };
        refresh_settings_status(pct, None);
    }

    /// Gracefully stops the helper on plugin deactivation or idle timeout.
    pub fn stop(&mut self) {
        self.cancel_idle_timer();
        if let Some(pid) = self.process.take() {
            let _ = process::write(pid, b"{\"id\":0,\"op\":\"quit\"}\n");
            process::close_stdin(pid);
        }
        self.lines.clear();
    }

    fn ensure_started(&mut self) -> Result<u64, String> {
        if let Some(pid) = self.process {
            return Ok(pid);
        }
        let dir = models_dir();
        if let Err(err) = std::fs::create_dir_all(&dir) {
            return Err(format!("Couldn't create ASR models folder: {err}"));
        }
        let path = process::helper(HELPER)?;
        let pid = process::command(&path).cwd(&storage::dir()).spawn()?;
        self.process = Some(pid);
        self.lines.clear();
        Ok(pid)
    }

    fn send_op(&mut self, mut req: Value) -> Result<u64, String> {
        let pid = self.ensure_started()?;
        self.cancel_idle_timer();
        self.next_req += 1;
        let id = self.next_req;
        req["id"] = json!(id);
        let mut line = req.to_string();
        line.push('\n');
        if let Err(err) = process::write(pid, line.as_bytes()) {
            self.process = None;
            return Err(format!("Couldn't send request to speech helper: {err}"));
        }
        Ok(id)
    }

    /// Starts downloading the GigaAM v3 + Silero VAD + ONNX Runtime bundle (no-op if already
    /// running or already verified on disk).
    pub fn start_download(&mut self, notify_user: bool) -> Result<(), String> {
        if self.downloading {
            return Ok(());
        }
        if models_ready_on_disk() {
            refresh_settings_status(None, None);
            if notify_user {
                notify::info(&tr("Russian speech model ready"));
            }
            return Ok(());
        }
        let id = self.send_op(build_download_request(&models_dir()))?;
        self.downloading = true;
        self.download_req = Some(id);
        self.last_pct = Some(0);
        refresh_settings_status(Some(0), None);
        if notify_user {
            notify::info(&tr("Downloading Russian speech model (~260 MB)…"));
        }
        Ok(())
    }

    /// Deletes downloaded speech model files (asks helper to unload first if running).
    pub fn delete_model(&mut self) -> Result<(), String> {
        if self.downloading {
            return Err(tr("Wait for the current download to finish first."));
        }
        if self.process.is_some() {
            let id = self.send_op(build_delete_request(&models_dir()))?;
            self.delete_req = Some(id);
            Ok(())
        } else {
            delete_models_on_disk()?;
            refresh_settings_status(None, None);
            notify::info(&tr("Speech model deleted"));
            Ok(())
        }
    }

    /// Submits 16 kHz mono s16le PCM for transcription under `job_id`.
    /// If `allow_download` is true and the model is not yet installed, triggers on-demand download
    /// first and runs this transcription immediately after it completes.
    pub fn transcribe(
        &mut self,
        job_id: u64,
        pcm_s16le: Vec<u8>,
        allow_download: bool,
    ) -> Result<(), String> {
        if self.downloading {
            self.queued_after_download
                .push(QueuedTranscribe { job_id, pcm_s16le });
            return Ok(());
        }
        if !models_ready_on_disk() {
            if !allow_download {
                return Err(MODEL_NOT_DOWNLOADED_ERROR.to_string());
            }
            self.start_download(true)?;
            self.queued_after_download
                .push(QueuedTranscribe { job_id, pcm_s16le });
            return Ok(());
        }
        self.send_transcribe(job_id, &pcm_s16le)
    }

    fn send_transcribe(&mut self, job_id: u64, pcm_s16le: &[u8]) -> Result<(), String> {
        let req_id = self.send_op(build_transcribe_request(&models_dir(), pcm_s16le))?;
        self.in_flight.insert(req_id, job_id);
        Ok(())
    }

    /// Cancels a queued or in-flight job if its caller gave up (timeout or tool cancel).
    pub fn cancel_job(&mut self, job_id: u64) {
        self.queued_after_download.retain(|q| q.job_id != job_id);
        self.in_flight.retain(|_, jid| *jid != job_id);
        self.arm_idle_timer_if_idle();
    }

    /// Processes stdout/stderr bytes from `fluxgram-asr`.
    pub fn output(&mut self, output: ProcessOutput) -> Vec<TranscribeResult> {
        if !self.owns_process(output.process) {
            return Vec::new();
        }
        if output.channel == OutputChannel::Stderr {
            let text = String::from_utf8_lossy(&output.bytes);
            for line in text.lines().filter(|l| !l.trim().is_empty()) {
                log::info(&format!("[fluxgram-asr] {line}"));
            }
            return Vec::new();
        }
        let mut results = Vec::new();
        for line in self.lines.push(&output.bytes) {
            match serde_json::from_str::<Value>(&line) {
                Ok(val) => self.handle_line(val, &mut results),
                Err(err) => log::warn(&format!("Not JSON from fluxgram-asr ({err}): {line}")),
            }
        }
        self.arm_idle_timer_if_idle();
        results
    }

    fn handle_line(&mut self, val: Value, results: &mut Vec<TranscribeResult>) {
        if val["type"].as_str() == Some("ready") {
            log::info(&format!(
                "fluxgram-asr {} ready",
                val["version"].as_str().unwrap_or("?"),
            ));
            return;
        }
        if let Some(pct) = parse_progress_pct(&val) {
            if self.last_pct != Some(pct) {
                self.last_pct = Some(pct);
                refresh_settings_status(Some(pct), None);
            }
            return;
        }

        let Some(id) = val["id"].as_u64() else {
            return;
        };
        let Some(ok) = val["ok"].as_bool() else {
            return;
        };
        let error = val["error"]
            .as_str()
            .unwrap_or("Speech helper returned an error.")
            .to_string();

        if self.download_req == Some(id) {
            self.download_req = None;
            self.downloading = false;
            self.last_pct = None;
            if ok {
                refresh_settings_status(None, None);
                notify::success(&tr("Russian speech model ready"));
                let queued = std::mem::take(&mut self.queued_after_download);
                for item in queued {
                    if let Err(err) = self.send_transcribe(item.job_id, &item.pcm_s16le) {
                        results.push(TranscribeResult {
                            job_id: item.job_id,
                            result: Err(err),
                        });
                    }
                }
            } else {
                refresh_settings_status(None, Some(&error));
                notify::error(&tr("Couldn't download speech model"), Some(&error));
                for item in std::mem::take(&mut self.queued_after_download) {
                    results.push(TranscribeResult {
                        job_id: item.job_id,
                        result: Err(error.clone()),
                    });
                }
            }
            return;
        }

        if self.delete_req == Some(id) {
            self.delete_req = None;
            if ok {
                refresh_settings_status(None, None);
                notify::info(&tr("Speech model deleted"));
            } else {
                notify::error(&tr("Couldn't delete speech model"), Some(&error));
            }
            return;
        }

        if let Some(job_id) = self.in_flight.remove(&id) {
            let result = if ok {
                Ok(val["text"].as_str().unwrap_or_default().trim().to_string())
            } else {
                Err(error)
            };
            results.push(TranscribeResult { job_id, result });
        }
    }

    /// Handles unexpected exit of `fluxgram-asr`: fails all pending jobs cleanly.
    pub fn exited(&mut self, process_id: u64, code: Option<i32>) -> Vec<TranscribeResult> {
        if !self.owns_process(process_id) {
            return Vec::new();
        }
        self.process = None;
        self.lines.clear();
        self.cancel_idle_timer();
        let reason = match code {
            Some(c) => format!("Speech helper stopped unexpectedly (exit code {c})."),
            None => "Speech helper stopped unexpectedly.".to_string(),
        };
        let mut results = Vec::new();
        if self.downloading {
            self.downloading = false;
            self.download_req = None;
            self.last_pct = None;
            refresh_settings_status(None, Some(&reason));
        }
        self.delete_req = None;
        for (_, job_id) in self.in_flight.drain() {
            results.push(TranscribeResult {
                job_id,
                result: Err(reason.clone()),
            });
        }
        for item in std::mem::take(&mut self.queued_after_download) {
            results.push(TranscribeResult {
                job_id: item.job_id,
                result: Err(reason.clone()),
            });
        }
        results
    }

    /// Fires when the idle shutdown timer elapses.
    pub fn timer(&mut self, timer_id: u64) -> bool {
        if self.idle_timer != Some(timer_id) {
            return false;
        }
        self.idle_timer = None;
        if self.is_idle() {
            log::info("Stopping idle fluxgram-asr helper to free memory");
            self.stop();
        }
        true
    }

    fn is_idle(&self) -> bool {
        !self.downloading
            && self.delete_req.is_none()
            && self.in_flight.is_empty()
            && self.queued_after_download.is_empty()
    }

    fn cancel_idle_timer(&mut self) {
        if let Some(t) = self.idle_timer.take() {
            timers::cancel(t);
        }
    }

    fn arm_idle_timer_if_idle(&mut self) {
        if self.process.is_some() && self.is_idle() && self.idle_timer.is_none() {
            self.idle_timer = Some(timers::after(Duration::from_secs(HELPER_IDLE_SECS)));
        }
    }
}

/// Builds the JSON request body for `fluxgram-asr` `download` (matching `helpers/fluxgram-asr`).
pub fn build_download_request(dir: &str) -> Value {
    json!({"op": "download", "dir": dir})
}

/// Builds the JSON request body for `fluxgram-asr` `delete`.
pub fn build_delete_request(dir: &str) -> Value {
    json!({"op": "delete", "dir": dir})
}

/// Builds the JSON request body for `fluxgram-asr` `transcribe`.
pub fn build_transcribe_request(dir: &str, pcm_le: &[u8]) -> Value {
    json!({
        "op": "transcribe",
        "dir": dir,
        "pcm_le_b64": BASE64.encode(pcm_le),
    })
}

/// Extracts overall download percentage (0..=100) from a `fluxgram-asr` progress line.
pub fn parse_progress_pct(val: &Value) -> Option<u32> {
    let progress = val.get("progress")?;
    let done = progress["overall_downloaded"].as_u64()?;
    let total = progress["overall_total"].as_u64()?.max(1);
    Some(((done.saturating_mul(100)) / total).min(100) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_plugin_api::automation::EventSource;

    fn sample_secret() -> String {
        BASE64.encode([42u8; 32])
    }

    #[test]
    fn hidden_transcripts_roundtrip_encrypted_and_reject_wrong_key() {
        let handle = "hidden:abc123def456";
        let scope = TranscriptScope::hidden(handle, &sample_secret()).unwrap();
        let mut store = TranscriptStore::default();
        store.insert(101, "Привет, встречаемся в пять!".into());
        store.insert(202, "Ок, договорились.".into());

        let sealed = scope.seal(&store, [7u8; 12]);
        // Ciphertext must not contain plaintext or handle, and must be padded to 2 KB blocks.
        let raw_ct = BASE64.decode(&sealed.data).unwrap();
        assert_eq!(raw_ct.len(), BLOCK + 16); // 2048 bytes + 16-byte Poly1305 tag
        assert!(!sealed.data.contains("Привет"));

        assert_eq!(scope.open(&sealed), Some(store));

        // Wrong secret fails decryption.
        let wrong_secret = BASE64.encode([99u8; 32]);
        let wrong_scope = TranscriptScope::hidden(handle, &wrong_secret).unwrap();
        assert_eq!(wrong_scope.open(&sealed), None);

        // Wrong handle (different AAD) fails decryption.
        let other_handle = TranscriptScope::hidden("hidden:other", &sample_secret()).unwrap();
        assert_eq!(other_handle.open(&sealed), None);
    }

    #[test]
    fn regular_transcripts_roundtrip_and_cap_prunes_oldest() {
        let scope = TranscriptScope::regular(ChatKey::new("a1", 77), [11u8; 32]);
        let slot = scope.slot().unwrap();
        assert!(slot.starts_with("transcripts/c/"));
        assert!(!slot.contains("77"));

        let mut store = TranscriptStore::default();
        for id in 1..=(MAX_CACHED_PER_CHAT as i64 + 15) {
            store.insert(id, format!("msg {id}"));
        }
        assert_eq!(store.entries.len(), MAX_CACHED_PER_CHAT);
        assert_eq!(store.get(1), None);
        assert_eq!(store.get(16), Some("msg 16"));

        let sealed = scope.seal(&store, [3u8; 12]);
        assert_eq!(scope.open(&sealed), Some(store));
    }

    #[test]
    fn extract_media_reads_voice_video_note_and_photo() {
        let store = Store::default();

        let voice = json!({
            "content": {
                "@type": "messageVoiceNote",
                "caption": {"text": ""},
                "voice_note": {
                    "duration": 14,
                    "voice": {"id": 55, "size": 12000, "local": {"is_downloading_completed": true, "path": "/tmp/v.ogg"}}
                }
            }
        });
        let m = extract_media(&store, &voice).unwrap();
        assert_eq!(m.kind, MediaKind::Voice);
        assert_eq!(m.file_id, 55);
        assert_eq!(m.duration, 14);
        assert_eq!(m.path.as_deref(), Some("/tmp/v.ogg"));

        let round = json!({
            "content": {
                "@type": "messageVideoNote",
                "video_note": {
                    "duration": 22,
                    "video": {"id": 88, "size": 340000, "local": {"is_downloading_completed": false, "path": ""}}
                }
            }
        });
        let m = extract_media(&store, &round).unwrap();
        assert_eq!(m.kind, MediaKind::VideoNote);
        assert_eq!(m.file_id, 88);
        assert_eq!(m.duration, 22);
        assert_eq!(m.path, None);

        let photo = json!({
            "content": {
                "@type": "messagePhoto",
                "caption": {"text": "Look!"},
                "photo": {
                    "sizes": [
                        {"width": 320, "height": 240, "photo": {"id": 10, "size": 5000}},
                        {"width": 1280, "height": 960, "photo": {"id": 11, "size": 95000}},
                        {"width": 2560, "height": 1920, "photo": {"id": 12, "size": 450000}}
                    ]
                }
            }
        });
        let m = extract_media(&store, &photo).unwrap();
        assert_eq!(m.kind, MediaKind::Photo);
        // Picks smallest >= 800 px (1280x960), not tiny 320px or huge 2560px.
        assert_eq!(m.file_id, 11);
        assert_eq!(m.caption, "Look!");
    }

    #[test]
    fn enrich_trigger_events_adds_media_kind_and_transcript() {
        let ev = TriggerEvent {
            trigger_id: "new-message".into(),
            event_id: "e1".into(),
            source: EventSource::OtherPerson,
            self_echo: false,
            origin_target: Some("a1:42".into()),
            label: Some("Anna".into()),
            payload: json!({"text": "[voice 0:12]", "message_id": "99"}).to_string(),
            created_at_unix: Some(1_700_000_000),
        };
        let mut list = vec![(ev, EventScope::Open)];
        enrich_trigger_events(&mut list, Some("voice"), Some("Привет, как дела?"));
        let payload: Value = serde_json::from_str(&list[0].0.payload).unwrap();
        assert_eq!(payload["media_kind"], "voice");
        assert_eq!(payload["transcript"], "Привет, как дела?");
        assert_eq!(
            payload["text"],
            "[voice 0:12]\nTranscript: Привет, как дела?"
        );
    }

    #[test]
    fn parse_media_tool_args_accepts_string_and_number_ids() {
        let a = parse_media_tool_args(r#"{"chat": "a1:123", "message_id": "[4567]"}"#).unwrap();
        assert_eq!(a.chat, "a1:123");
        assert_eq!(a.message_id, 4567);

        let b = parse_media_tool_args(r#"{"chat": "hidden:xyz", "message_id": 890}"#).unwrap();
        assert_eq!(b.chat, "hidden:xyz");
        assert_eq!(b.message_id, 890);

        assert!(parse_media_tool_args(r#"{"chat": ""}"#).is_err());
    }

    #[test]
    fn storyboard_options_scale_with_duration() {
        assert_eq!(storyboard_options(15).max_frames, 9);
        assert_eq!(storyboard_options(58).max_frames, 12);
    }

    #[test]
    fn helper_protocol_matches_fluxgram_asr() {
        let dl = build_download_request("/data/asr/models");
        assert_eq!(dl["op"], "download");
        assert_eq!(dl["dir"], "/data/asr/models");

        let del = build_delete_request("/data/asr/models");
        assert_eq!(del["op"], "delete");
        assert_eq!(del["dir"], "/data/asr/models");

        let tr_req = build_transcribe_request("/data/asr/models", &[0x01, 0x02, 0x03, 0x04]);
        assert_eq!(tr_req["op"], "transcribe");
        assert_eq!(tr_req["dir"], "/data/asr/models");
        assert_eq!(
            tr_req["pcm_le_b64"],
            BASE64.encode([0x01, 0x02, 0x03, 0x04])
        );

        let prog = json!({
            "id": 1,
            "progress": {
                "stage": "model",
                "downloaded": 50,
                "total": 100,
                "overall_downloaded": 130,
                "overall_total": 260
            }
        });
        assert_eq!(parse_progress_pct(&prog), Some(50));
        assert_eq!(parse_progress_pct(&json!({"id": 1, "ok": true})), None);
    }

    #[test]
    fn model_disk_status_recognizes_versioned_macos_dylib_and_windows_dll() {
        let base =
            std::env::temp_dir().join(format!("fluxgram-asr-status-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        let write_verified = |dir: &Path, name: &str, bytes: &[u8]| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(name), bytes).unwrap();
            std::fs::write(dir.join(format!("{name}.verified")), "tag:len").unwrap();
        };

        // macOS versioned library (`libonnxruntime.1.23.2.dylib`) — exact filename `fluxgram-asr` extracts.
        let mac = base.join("mac");
        write_verified(&mac, "v3_e2e_ctc.int8.onnx", b"model");
        write_verified(&mac, "v3_e2e_ctc_vocab.txt", b"vocab");
        write_verified(&mac, "silero_vad_16k_op15.onnx", b"vad");
        assert_eq!(model_disk_status_in(&mac), ModelDiskStatus::NotDownloaded);

        write_verified(&mac, "libonnxruntime.1.23.2.dylib", b"ort-mac");
        assert_eq!(
            model_disk_status_in(&mac),
            ModelDiskStatus::Ready {
                bytes: (b"model".len() + b"vocab".len() + b"vad".len() + b"ort-mac".len()) as u64,
            }
        );

        // Future versioned ORT library detected via directory scan.
        let future = base.join("future");
        write_verified(&future, "v3_e2e_ctc.int8.onnx", b"m");
        write_verified(&future, "v3_e2e_ctc_vocab.txt", b"v");
        write_verified(&future, "silero_vad_16k_op15.onnx", b"d");
        write_verified(&future, "libonnxruntime.1.99.0.dylib", b"ort");
        assert_eq!(
            model_disk_status_in(&future),
            ModelDiskStatus::Ready { bytes: 6 }
        );

        // Windows DLL without `.verified` marker stays NotDownloaded until verified.
        let win = base.join("win");
        write_verified(&win, "v3_e2e_ctc.int8.onnx", b"m");
        write_verified(&win, "v3_e2e_ctc_vocab.txt", b"v");
        write_verified(&win, "silero_vad_16k_op15.onnx", b"d");
        std::fs::write(win.join("onnxruntime.dll"), b"dll").unwrap();
        assert_eq!(model_disk_status_in(&win), ModelDiskStatus::NotDownloaded);
        std::fs::write(win.join("onnxruntime.dll.verified"), "tag:3").unwrap();
        assert_eq!(
            model_disk_status_in(&win),
            ModelDiskStatus::Ready { bytes: 6 }
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
