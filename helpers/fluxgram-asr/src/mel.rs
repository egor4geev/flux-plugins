//! Exact GigaAM v3 log-mel spectrogram preprocessor (`n_fft = 320`, `win_length = 320`,
//! `hop_length = 160`, `n_mels = 64`, HTK mel scale, `norm = None`, `center = false`,
//! `log(clamp(mel, 1e-9, 1e9))`).

use std::f64::consts::PI;
use std::sync::Arc;

use ndarray::Array3;
use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

pub const SAMPLE_RATE: usize = 16_000;
pub const N_FFT: usize = 320;
pub const HOP_LENGTH: usize = 160;
pub const N_MELS: usize = 64;
const N_FREQS: usize = N_FFT / 2 + 1; // 161
const CLAMP_MIN: f32 = 1e-9;
const CLAMP_MAX: f32 = 1e9;

/// Reusable GigaAM v3 log-mel feature extractor.
pub struct MelExtractor {
    window: [f32; N_FFT],
    /// `[N_MELS][N_FREQS]` row-major mel filterbank weights.
    fbanks: Vec<[f32; N_FREQS]>,
    fft: Arc<dyn Fft<f32>>,
}

impl MelExtractor {
    pub fn new() -> Self {
        let mut window = [0.0f32; N_FFT];
        for (n, slot) in window.iter_mut().enumerate() {
            // Periodic Hann window matching `torch.hann_window(320, periodic=True)` and
            // `np.hanning(321)[:-1]`.
            *slot = (0.5 * (1.0 - (2.0 * PI * n as f64 / N_FFT as f64).cos())) as f32;
        }
        let fbanks = build_htk_mel_filterbank();
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(N_FFT);
        Self {
            window,
            fbanks,
            fft,
        }
    }

    /// Computes `[1, 64, num_frames]` log-mel features for 16 kHz mono `waveform` (`f32` in
    /// `[-1, 1]`). Short clips (`< 320` samples) are zero-padded to one frame.
    pub fn extract(&self, waveform: &[f32]) -> (Array3<f32>, i64) {
        let padded;
        let samples = if waveform.len() < N_FFT {
            let mut v = vec![0.0f32; N_FFT];
            v[..waveform.len()].copy_from_slice(waveform);
            padded = v;
            padded.as_slice()
        } else {
            waveform
        };

        let num_frames = (samples.len() - N_FFT) / HOP_LENGTH + 1;
        let mut features = Array3::<f32>::zeros((1, N_MELS, num_frames));
        let mut buf = [Complex::new(0.0f32, 0.0f32); N_FFT];
        let mut power = [0.0f32; N_FREQS];

        for frame_idx in 0..num_frames {
            let offset = frame_idx * HOP_LENGTH;
            for i in 0..N_FFT {
                buf[i] = Complex::new(samples[offset + i] * self.window[i], 0.0);
            }
            self.fft.process(&mut buf);
            for (k, slot) in power.iter_mut().enumerate() {
                let c = buf[k];
                *slot = c.re * c.re + c.im * c.im;
            }
            for m in 0..N_MELS {
                let weights = &self.fbanks[m];
                let mut energy = 0.0f32;
                for k in 0..N_FREQS {
                    energy += power[k] * weights[k];
                }
                features[[0, m, frame_idx]] = energy.clamp(CLAMP_MIN, CLAMP_MAX).ln();
            }
        }
        (features, num_frames as i64)
    }
}

fn hz_to_mel_htk(hz: f64) -> f64 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz_htk(mel: f64) -> f64 {
    700.0 * (10.0_f64.powf(mel / 2595.0) - 1.0)
}

/// Builds the exact HTK triangular mel filterbank matching
/// `torchaudio.functional.melscale_fbanks(161, 0.0, 8000.0, 64, 16000, norm=None, mel_scale="htk")`.
fn build_htk_mel_filterbank() -> Vec<[f32; N_FREQS]> {
    let f_min = 0.0f64;
    let f_max = (SAMPLE_RATE / 2) as f64;
    let m_min = hz_to_mel_htk(f_min);
    let m_max = hz_to_mel_htk(f_max);

    let mut f_pts = [0.0f64; N_MELS + 2];
    for (i, slot) in f_pts.iter_mut().enumerate() {
        let mel = m_min + (m_max - m_min) * (i as f64) / ((N_MELS + 1) as f64);
        *slot = mel_to_hz_htk(mel);
    }

    let mut all_freqs = [0.0f64; N_FREQS];
    for (k, slot) in all_freqs.iter_mut().enumerate() {
        *slot = (k as f64) * f_max / ((N_FREQS - 1) as f64);
    }

    let mut fbanks = vec![[0.0f32; N_FREQS]; N_MELS];
    for m in 0..N_MELS {
        let f_left = f_pts[m];
        let f_center = f_pts[m + 1];
        let f_right = f_pts[m + 2];
        let denom_left = (f_center - f_left).max(1e-12);
        let denom_right = (f_right - f_center).max(1e-12);
        for k in 0..N_FREQS {
            let f = all_freqs[k];
            let up = (f - f_left) / denom_left;
            let down = (f_right - f) / denom_right;
            fbanks[m][k] = up.min(down).max(0.0) as f32;
        }
    }
    fbanks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mel_dimensions_and_finite_values() {
        let ext = MelExtractor::new();
        // 1 second of 440 Hz sine wave.
        let wave: Vec<f32> = (0..SAMPLE_RATE)
            .map(|i| {
                (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SAMPLE_RATE as f32).sin() * 0.5
            })
            .collect();
        let (feats, len) = ext.extract(&wave);
        assert_eq!(len, ((SAMPLE_RATE - N_FFT) / HOP_LENGTH + 1) as i64);
        assert_eq!(feats.shape(), &[1, N_MELS, len as usize]);
        assert!(feats.iter().all(|v| v.is_finite()));
        // Peak energy should sit in lower mel bins around 440 Hz, well above silence floor ln(1e-9) ≈ -20.7.
        let low_avg: f32 = (6..14).map(|m| feats[[0, m, 20]]).sum::<f32>() / 8.0;
        let high_avg: f32 = (54..62).map(|m| feats[[0, m, 20]]).sum::<f32>() / 8.0;
        assert!(low_avg > high_avg + 5.0, "low={low_avg} high={high_avg}");
    }

    #[test]
    fn short_audio_pads_cleanly_to_one_frame() {
        let ext = MelExtractor::new();
        let (feats, len) = ext.extract(&[0.0; 10]);
        assert_eq!(len, 1);
        assert_eq!(feats.shape(), &[1, N_MELS, 1]);
    }
}
