//! Sber GigaAM v3 E2E CTC INT8 inference engine + Silero VAD chunking.

use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use ndarray::Array1;
use ort::session::Session;
use ort::value::TensorRef;
use serde::Serialize;

use crate::mel::{MelExtractor, SAMPLE_RATE};
use crate::models::ModelPaths;
use crate::vad::SileroVad;

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();

#[derive(Debug, Clone, Serialize)]
pub struct Segment {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranscriptResult {
    pub text: String,
    pub duration_ms: u32,
    pub segments: Vec<Segment>,
}

pub struct AsrEngine {
    mel: MelExtractor,
    gigaam: Session,
    vad: SileroVad,
    vocab: Vec<String>,
    blank_id: usize,
}

impl AsrEngine {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let paths = ModelPaths::in_dir(dir)?;
        for (label, path) in [
            ("ONNX Runtime", &paths.ort_lib),
            ("GigaAM v3 model", &paths.model),
            ("GigaAM v3 vocab", &paths.vocab),
            ("Silero VAD", &paths.vad),
        ] {
            if !path.is_file() {
                return Err(format!(
                    "{label} not found at {} — download the ASR model first",
                    path.display()
                ));
            }
        }

        // Initialize the dynamically loaded ONNX Runtime once per process.
        ORT_INIT
            .get_or_init(|| {
                ort::init_from(&paths.ort_lib)
                    .map(|builder| {
                        builder.commit();
                    })
                    .map_err(|e| format!("load ONNX Runtime {}: {e}", paths.ort_lib.display()))
            })
            .as_ref()
            .map_err(Clone::clone)?;

        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);
        let gigaam = Session::builder()
            .map_err(|e| format!("GigaAM session builder: {e}"))?
            .with_intra_threads(threads)
            .map_err(|e| format!("GigaAM intra threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("GigaAM inter threads: {e}"))?
            .commit_from_file(&paths.model)
            .map_err(|e| format!("load GigaAM {}: {e}", paths.model.display()))?;

        let vad = SileroVad::load(&paths.vad)?;
        let (vocab, blank_id) = load_vocab(&paths.vocab)?;

        Ok(Self {
            mel: MelExtractor::new(),
            gigaam,
            vad,
            vocab,
            blank_id,
        })
    }

    /// Transcribes 16 kHz mono signed 16-bit PCM into Russian text (with punctuation & casing
    /// from GigaAM v3 E2E CTC). Long audio (>25 s) is automatically chunked on pauses via Silero
    /// VAD.
    pub fn transcribe_pcm(&mut self, pcm_i16: &[i16]) -> Result<TranscriptResult, String> {
        let duration_ms = ((pcm_i16.len() as u64 * 1000) / SAMPLE_RATE as u64) as u32;
        if pcm_i16.is_empty() {
            return Ok(TranscriptResult {
                text: String::new(),
                duration_ms: 0,
                segments: Vec::new(),
            });
        }
        let waveform: Vec<f32> = pcm_i16.iter().map(|&s| f32::from(s) / 32768.0).collect();
        let chunks = self.vad.segment(&waveform)?;
        let mut segments = Vec::with_capacity(chunks.len());
        let mut joined = Vec::with_capacity(chunks.len());

        for chunk in chunks {
            if chunk.end <= chunk.start {
                continue;
            }
            let slice = &waveform[chunk.start..chunk.end];
            let text = self.transcribe_chunk(slice)?;
            if !text.is_empty() {
                let start_ms = ((chunk.start as u64 * 1000) / SAMPLE_RATE as u64) as u32;
                let end_ms = ((chunk.end as u64 * 1000) / SAMPLE_RATE as u64) as u32;
                joined.push(text.clone());
                segments.push(Segment {
                    start_ms,
                    end_ms,
                    text,
                });
            }
        }

        Ok(TranscriptResult {
            text: joined.join(" "),
            duration_ms,
            segments,
        })
    }

    fn transcribe_chunk(&mut self, slice: &[f32]) -> Result<String, String> {
        let (features, feat_len) = self.mel.extract(slice);
        let lengths = Array1::<i64>::from_vec(vec![feat_len]);

        let feat_tensor = TensorRef::from_array_view(features.view())
            .map_err(|e| format!("GigaAM features tensor: {e}"))?;
        let len_tensor = TensorRef::from_array_view(lengths.view())
            .map_err(|e| format!("GigaAM lengths tensor: {e}"))?;

        let outputs = self
            .gigaam
            .run(ort::inputs![
                "features" => feat_tensor,
                "feature_lengths" => len_tensor,
            ])
            .map_err(|e| format!("GigaAM run: {e}"))?;

        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| format!("GigaAM log_probs tensor: {e}"))?;
        if shape.len() != 3 || shape[0] < 1 {
            return Err(format!("unexpected GigaAM output shape: {shape:?}"));
        }
        let time_steps = shape[1] as usize;
        let vocab_size = shape[2] as usize;
        if vocab_size == 0 || data.len() < time_steps * vocab_size {
            return Err(format!(
                "truncated GigaAM output: shape={shape:?} len={}",
                data.len()
            ));
        }

        Ok(greedy_ctc_decode(
            data,
            time_steps,
            vocab_size,
            &self.vocab,
            self.blank_id,
        ))
    }
}

fn load_vocab(path: &Path) -> Result<(Vec<String>, usize), String> {
    let content =
        fs::read_to_string(path).map_err(|e| format!("read vocab {}: {e}", path.display()))?;
    let mut entries: Vec<(usize, String)> = Vec::new();
    let mut max_id = 0usize;
    let mut blank_id = None;

    for line in content.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some((token, id_str)) = line.rsplit_once(' ') else {
            continue;
        };
        let Ok(id) = id_str.trim().parse::<usize>() else {
            continue;
        };
        if token == "<blk>" {
            blank_id = Some(id);
        }
        max_id = max_id.max(id);
        entries.push((id, token.to_string()));
    }
    if entries.is_empty() {
        return Err("vocabulary file is empty".into());
    }
    let mut vocab = vec![String::new(); max_id + 1];
    for (id, token) in entries {
        vocab[id] = token;
    }
    let blank_id = blank_id.unwrap_or(max_id);
    Ok((vocab, blank_id))
}

fn greedy_ctc_decode(
    log_probs: &[f32],
    time_steps: usize,
    vocab_size: usize,
    vocab: &[String],
    blank_id: usize,
) -> String {
    let mut raw = String::new();
    let mut prev = blank_id;

    for t in 0..time_steps {
        let row = &log_probs[t * vocab_size..(t + 1) * vocab_size];
        let mut best_id = blank_id;
        let mut best_val = f32::NEG_INFINITY;
        for (idx, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_id = idx;
            }
        }
        if best_id != prev
            && best_id != blank_id
            && let Some(tok) = vocab.get(best_id)
            && tok != "<unk>"
            && tok != "<blk>"
        {
            raw.push_str(tok);
        }
        prev = best_id;
    }

    // SentencePiece word boundary `▁` (\u{2581}) -> space, collapse whitespace.
    let replaced = raw.replace('\u{2581}', " ");
    let mut clean = String::with_capacity(replaced.len());
    let mut prev_space = true;
    for ch in replaced.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                clean.push(' ');
                prev_space = true;
            }
        } else {
            clean.push(ch);
            prev_space = false;
        }
    }
    clean.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greedy_ctc_collapses_repeats_and_formats_sentencepiece() {
        let vocab = vec![
            "<unk>".into(),
            "▁".into(),
            "П".into(),
            "ри".into(),
            "вет".into(),
            "!".into(),
            "<blk>".into(),
        ];
        let blank = 6;
        let seq = [6, 1, 2, 2, 3, 6, 4, 4, 5, 6];
        let mut logits = vec![-10.0f32; seq.len() * vocab.len()];
        for (t, &tok) in seq.iter().enumerate() {
            logits[t * vocab.len() + tok] = 0.0;
        }
        let text = greedy_ctc_decode(&logits, seq.len(), vocab.len(), &vocab, blank);
        assert_eq!(text, "Привет!");
    }
}
