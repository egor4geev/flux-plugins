//! Silero VAD 16 kHz voice-activity detector and pause-aware chunker for long recordings
//! (>25 seconds), splitting cleanly inside GigaAM v3's optimal accuracy window (<= 24 s).

use std::path::Path;

use ndarray::{Array1, Array2, Array3};
use ort::session::Session;
use ort::value::TensorRef;

use crate::mel::SAMPLE_RATE;

/// Silero VAD window width at 16 kHz (32 ms).
const VAD_WINDOW: usize = 512;
/// Left context prepended to every 512-sample window at 16 kHz.
const VAD_CONTEXT: usize = 64;
/// Maximum chunk duration fed into GigaAM v3 (24 seconds).
pub const MAX_CHUNK_SAMPLES: usize = SAMPLE_RATE * 24;
/// Minimum speech duration before we force a soft-pause split inside an unbroken monologue.
const MIN_SPLIT_SAMPLES: usize = SAMPLE_RATE * 14;
/// Recordings up to this length bypass VAD chunking and run in a single GigaAM shot.
pub const DIRECT_THRESHOLD_SAMPLES: usize = SAMPLE_RATE * 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechChunk {
    pub start: usize,
    pub end: usize,
}

pub struct SileroVad {
    session: Session,
    has_sr_input: bool,
}

impl SileroVad {
    pub fn load(path: &Path) -> Result<Self, String> {
        let session = Session::builder()
            .map_err(|e| format!("VAD session builder: {e}"))?
            .with_intra_threads(1)
            .map_err(|e| format!("VAD intra threads: {e}"))?
            .with_inter_threads(1)
            .map_err(|e| format!("VAD inter threads: {e}"))?
            .commit_from_file(path)
            .map_err(|e| format!("load Silero VAD {}: {e}", path.display()))?;
        let has_sr_input = session.inputs().iter().any(|inp| inp.name() == "sr");
        Ok(Self {
            session,
            has_sr_input,
        })
    }

    /// Runs Silero VAD across 16 kHz mono `waveform`, returning one speech probability per
    /// 512-sample (32 ms) frame.
    pub fn frame_probabilities(&mut self, waveform: &[f32]) -> Result<Vec<f32>, String> {
        let num_frames = waveform.len().div_ceil(VAD_WINDOW);
        let mut probs = Vec::with_capacity(num_frames);
        let mut state = Array3::<f32>::zeros((2, 1, 128));
        let mut context = [0.0f32; VAD_CONTEXT];
        let mut input_buf = Array2::<f32>::zeros((1, VAD_CONTEXT + VAD_WINDOW));
        let sr = Array1::<i64>::from_vec(vec![SAMPLE_RATE as i64]);

        for frame_idx in 0..num_frames {
            let start = frame_idx * VAD_WINDOW;
            for i in 0..VAD_CONTEXT {
                input_buf[[0, i]] = context[i];
            }
            for i in 0..VAD_WINDOW {
                let sample = waveform.get(start + i).copied().unwrap_or(0.0);
                input_buf[[0, VAD_CONTEXT + i]] = sample;
            }
            // Next frame's context is the last 64 samples of this input window.
            for (dst, i) in context.iter_mut().zip(VAD_WINDOW..VAD_WINDOW + VAD_CONTEXT) {
                *dst = input_buf[[0, i]];
            }

            let in_tensor = TensorRef::from_array_view(input_buf.view())
                .map_err(|e| format!("VAD input tensor: {e}"))?;
            let state_tensor = TensorRef::from_array_view(state.view())
                .map_err(|e| format!("VAD state tensor: {e}"))?;

            let outputs = if self.has_sr_input {
                let sr_tensor = TensorRef::from_array_view(sr.view())
                    .map_err(|e| format!("VAD sr tensor: {e}"))?;
                self.session
                    .run(ort::inputs![
                        "input" => in_tensor,
                        "state" => state_tensor,
                        "sr" => sr_tensor,
                    ])
                    .map_err(|e| format!("VAD run: {e}"))?
            } else {
                self.session
                    .run(ort::inputs![
                        "input" => in_tensor,
                        "state" => state_tensor,
                    ])
                    .map_err(|e| format!("VAD run: {e}"))?
            };

            let (_, prob_data) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("VAD output tensor: {e}"))?;
            let prob = prob_data.first().copied().unwrap_or(0.0);
            probs.push(prob);

            let (state_shape, state_data) = outputs[1]
                .try_extract_tensor::<f32>()
                .map_err(|e| format!("VAD stateN tensor: {e}"))?;
            if state_shape.len() == 3 && state_data.len() == 2 * 128 {
                state = Array3::from_shape_vec((2, 1, 128), state_data.to_vec())
                    .map_err(|e| format!("VAD reshape state: {e}"))?;
            }
        }
        Ok(probs)
    }

    /// Segments a long 16 kHz mono recording into speech chunks `<= 24 s` split on pauses.
    pub fn segment(&mut self, waveform: &[f32]) -> Result<Vec<SpeechChunk>, String> {
        if waveform.is_empty() {
            return Ok(Vec::new());
        }
        if waveform.len() <= DIRECT_THRESHOLD_SAMPLES {
            return Ok(vec![SpeechChunk {
                start: 0,
                end: waveform.len(),
            }]);
        }
        let probs = self.frame_probabilities(waveform)?;
        Ok(chunk_from_probabilities(&probs, waveform.len()))
    }
}

/// Converts per-frame (32 ms) VAD probabilities into merged speech chunks `<= MAX_CHUNK_SAMPLES`.
pub fn chunk_from_probabilities(probs: &[f32], total_samples: usize) -> Vec<SpeechChunk> {
    if probs.is_empty() || total_samples == 0 {
        return Vec::new();
    }
    let threshold = 0.50f32;
    let neg_threshold = 0.35f32;
    let min_speech_frames = (250 * SAMPLE_RATE) / (1000 * VAD_WINDOW); // ~8 frames
    let min_silence_frames = (180 * SAMPLE_RATE) / (1000 * VAD_WINDOW); // ~6 frames
    let pad_samples = (80 * SAMPLE_RATE) / 1000;

    let mut raw: Vec<SpeechChunk> = Vec::new();
    let mut speaking = false;
    let mut speech_start = 0usize;
    let mut silence_start: Option<usize> = None;

    for (idx, &p) in probs.iter().enumerate() {
        if !speaking {
            if p >= threshold {
                speaking = true;
                speech_start = idx;
                silence_start = None;
            }
        } else if p < neg_threshold {
            let sil = *silence_start.get_or_insert(idx);
            if idx - sil >= min_silence_frames {
                if sil > speech_start && (sil - speech_start) >= min_speech_frames {
                    raw.push(SpeechChunk {
                        start: (speech_start * VAD_WINDOW).saturating_sub(pad_samples),
                        end: (sil * VAD_WINDOW + pad_samples).min(total_samples),
                    });
                }
                speaking = false;
                silence_start = None;
            }
        } else {
            silence_start = None;
        }
    }
    if speaking {
        let end_frame = silence_start.unwrap_or(probs.len());
        if end_frame > speech_start && (end_frame - speech_start) >= min_speech_frames {
            raw.push(SpeechChunk {
                start: (speech_start * VAD_WINDOW).saturating_sub(pad_samples),
                end: (end_frame * VAD_WINDOW + pad_samples).min(total_samples),
            });
        }
    }

    // If VAD found no speech at all (very quiet recording), fall back to evenly split chunks so
    // GigaAM still gets a chance to decode quiet whispers.
    if raw.is_empty() {
        return split_long_span(0, total_samples, probs);
    }

    // Merge adjacent segments into chunks up to `MAX_CHUNK_SAMPLES`, splitting any single
    // continuous monologue longer than `MAX_CHUNK_SAMPLES` at its lowest-probability pause.
    let mut out: Vec<SpeechChunk> = Vec::new();
    for seg in raw {
        if seg.end.saturating_sub(seg.start) > MAX_CHUNK_SAMPLES {
            out.extend(split_long_span(seg.start, seg.end, probs));
            continue;
        }
        if let Some(last) = out.last_mut()
            && seg.end.saturating_sub(last.start) <= MAX_CHUNK_SAMPLES
        {
            last.end = seg.end;
        } else {
            out.push(seg);
        }
    }
    out
}

/// Splits a span longer than `MAX_CHUNK_SAMPLES` by picking the lowest speech-probability frame
/// in `[cur + MIN_SPLIT_SAMPLES, cur + MAX_CHUNK_SAMPLES]`.
fn split_long_span(start: usize, end: usize, probs: &[f32]) -> Vec<SpeechChunk> {
    let mut chunks = Vec::new();
    let mut cur = start;
    while end.saturating_sub(cur) > MAX_CHUNK_SAMPLES {
        let lo_frame = (cur + MIN_SPLIT_SAMPLES) / VAD_WINDOW;
        let hi_frame = ((cur + MAX_CHUNK_SAMPLES) / VAD_WINDOW).min(probs.len());
        let split_frame = if lo_frame < hi_frame {
            (lo_frame..hi_frame)
                .min_by(|&a, &b| probs[a].total_cmp(&probs[b]))
                .unwrap_or(hi_frame)
        } else {
            (cur + MAX_CHUNK_SAMPLES) / VAD_WINDOW
        };
        let split_at = (split_frame * VAD_WINDOW).clamp(cur + SAMPLE_RATE, end);
        chunks.push(SpeechChunk {
            start: cur,
            end: split_at,
        });
        cur = split_at;
    }
    if cur < end {
        chunks.push(SpeechChunk { start: cur, end });
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_long_monologue_at_softest_pause() {
        // 50 seconds = 1563 frames of continuous speech with a brief dip around 20 s (frame 625).
        let total_samples = SAMPLE_RATE * 50;
        let frames = total_samples / VAD_WINDOW;
        let mut probs = vec![0.92f32; frames];
        probs[625] = 0.08;
        probs[1200] = 0.05;

        let chunks = chunk_from_probabilities(&probs, total_samples);
        assert!(chunks.len() >= 2 && chunks.len() <= 3, "{chunks:?}");
        assert!(chunks.iter().all(|c| c.end - c.start <= MAX_CHUNK_SAMPLES));
        // First split should land right on frame 625 (20.0 s).
        assert_eq!(chunks[0].end, 625 * VAD_WINDOW);
    }

    #[test]
    fn merges_short_pauses_within_window_and_splits_across_long_speech() {
        // Two 15-second utterances separated by 2 seconds of silence -> 2 separate chunks (15 + 15 + 2 > 24).
        let total_samples = SAMPLE_RATE * 32;
        let frames = total_samples / VAD_WINDOW;
        let mut probs = vec![0.02f32; frames];
        for p in &mut probs[10..470] {
            *p = 0.95;
        }
        for p in &mut probs[530..990] {
            *p = 0.95;
        }
        let chunks = chunk_from_probabilities(&probs, total_samples);
        assert_eq!(chunks.len(), 2, "{chunks:?}");
        assert!(chunks[0].end < chunks[1].start);
    }
}
