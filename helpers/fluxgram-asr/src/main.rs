//! `fluxgram-asr`: optional local Russian speech-to-text helper for FluxGram.
//!
//! Protocol: JSON lines on stdin → JSON lines on stdout. Emits `{"type":"ready","version":"..."}`
//! on startup. Automatically unloads ONNX sessions from RAM after 150 seconds of inactivity.

mod asr;
mod mel;
mod models;
mod vad;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Automatically drop loaded GigaAM + Silero VAD sessions from RAM after 2.5 minutes idle.
const IDLE_UNLOAD: Duration = Duration::from_secs(150);

fn emit(value: &Value) {
    let mut out = io::stdout().lock();
    let _ = serde_json::to_writer(&mut out, value);
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

fn reply_ok(id: &Value, mut payload: serde_json::Map<String, Value>) {
    payload.insert("id".into(), id.clone());
    payload.insert("ok".into(), Value::Bool(true));
    emit(&Value::Object(payload));
}

fn reply_err(id: &Value, error: impl Into<String>) {
    emit(&json!({
        "id": id,
        "ok": false,
        "error": error.into(),
    }));
}

fn main() {
    emit(&json!({
        "type": "ready",
        "version": VERSION,
    }));

    // Read JSON lines on a dedicated thread so the worker loop can unload idle ONNX models via
    // `recv_timeout` without blocking forever on stdin.
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut reader = io::BufReader::new(stdin.lock());
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf).trim().to_string();
                    if !line.is_empty() && tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut loaded: Option<(PathBuf, asr::AsrEngine)> = None;

    loop {
        let line = match rx.recv_timeout(IDLE_UNLOAD) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                if loaded.take().is_some() {
                    eprintln!("fluxgram-asr: unloaded models after idle timeout");
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };

        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(err) => {
                reply_err(&Value::Null, format!("invalid JSON: {err}"));
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let op = req.get("op").and_then(Value::as_str).unwrap_or("");

        match op {
            "ping" => {
                let mut m = serde_json::Map::new();
                m.insert("version".into(), json!(VERSION));
                m.insert("loaded".into(), json!(loaded.is_some()));
                reply_ok(&id, m);
            }
            "status" => {
                let Some(dir) = req.get("dir").and_then(Value::as_str) else {
                    reply_err(&id, "missing `dir`");
                    continue;
                };
                match models::status(PathBuf::from(dir).as_path()) {
                    Ok(st) => {
                        let mut m = serde_json::Map::new();
                        m.insert("ready".into(), json!(st.ready));
                        m.insert("total_bytes".into(), json!(st.total_bytes));
                        m.insert("installed_bytes".into(), json!(st.installed_bytes));
                        m.insert("missing".into(), json!(st.missing));
                        m.insert("loaded".into(), json!(loaded.is_some()));
                        reply_ok(&id, m);
                    }
                    Err(err) => reply_err(&id, err),
                }
            }
            "download" => {
                let Some(dir) = req.get("dir").and_then(Value::as_str) else {
                    reply_err(&id, "missing `dir`");
                    continue;
                };
                let dir_path = PathBuf::from(dir);
                match models::download_all(&dir_path, |progress| {
                    emit(&json!({
                        "id": id,
                        "progress": progress,
                    }));
                }) {
                    Ok(installed_bytes) => {
                        let mut m = serde_json::Map::new();
                        m.insert("installed_bytes".into(), json!(installed_bytes));
                        reply_ok(&id, m);
                    }
                    Err(err) => reply_err(&id, err),
                }
            }
            "delete" => {
                let Some(dir) = req.get("dir").and_then(Value::as_str) else {
                    reply_err(&id, "missing `dir`");
                    continue;
                };
                loaded = None;
                match models::delete_all(PathBuf::from(dir).as_path()) {
                    Ok(()) => reply_ok(&id, serde_json::Map::new()),
                    Err(err) => reply_err(&id, err),
                }
            }
            "unload" => {
                loaded = None;
                reply_ok(&id, serde_json::Map::new());
            }
            "transcribe" => {
                let Some(dir) = req.get("dir").and_then(Value::as_str) else {
                    reply_err(&id, "missing `dir`");
                    continue;
                };
                let Some(pcm_b64) = req.get("pcm_le_b64").and_then(Value::as_str) else {
                    reply_err(&id, "missing `pcm_le_b64`");
                    continue;
                };
                let bytes = match base64::engine::general_purpose::STANDARD.decode(pcm_b64) {
                    Ok(b) => b,
                    Err(err) => {
                        reply_err(&id, format!("invalid base64 PCM: {err}"));
                        continue;
                    }
                };
                let pcm_i16: Vec<i16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&chunk| i16::from_le_bytes(chunk))
                    .collect();

                let dir_path = PathBuf::from(dir);
                let need_load = loaded
                    .as_ref()
                    .is_none_or(|(loaded_dir, _)| loaded_dir != &dir_path);
                if need_load {
                    loaded = None;
                    match asr::AsrEngine::load(&dir_path) {
                        Ok(engine) => loaded = Some((dir_path, engine)),
                        Err(err) => {
                            reply_err(&id, err);
                            continue;
                        }
                    }
                }
                let Some((_, engine)) = loaded.as_mut() else {
                    reply_err(&id, "ASR engine unavailable");
                    continue;
                };
                match engine.transcribe_pcm(&pcm_i16) {
                    Ok(res) => {
                        let mut m = serde_json::Map::new();
                        m.insert("text".into(), json!(res.text));
                        m.insert("duration_ms".into(), json!(res.duration_ms));
                        m.insert("segments".into(), json!(res.segments));
                        reply_ok(&id, m);
                    }
                    Err(err) => reply_err(&id, err),
                }
            }
            "quit" => {
                reply_ok(&id, serde_json::Map::new());
                break;
            }
            other => reply_err(&id, format!("unknown op \"{other}\"")),
        }
    }
}
