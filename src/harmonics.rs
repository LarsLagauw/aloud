//! The pitched half of Kokoro's voice: nine harmonics of the pitch curve plus a
//! little noise, as the magnitudes and phases of a tiny Fourier transform.
//!
//! This part has to run outside Core ML: it adds up phase over the whole clip,
//! and anything less than double precision drifts audibly.

use std::f32::consts::PI;

/// Audio samples per step of the pitch curve (80 steps a second at 24 kHz).
pub const SAMPLES_PER_STEP: usize = 300;
pub const HOP: usize = 5;
pub const WINDOW: usize = 20;
pub const BINS: usize = WINDOW / 2 + 1;
/// Transform frames per step of the pitch curve.
pub const FRAMES_PER_STEP: usize = SAMPLES_PER_STEP / HOP;

const HARMONICS: usize = 9;
const SINE_AMP: f32 = 0.1;
const VOICED_NOISE: f32 = 0.003;
const VOICED_ABOVE_HZ: f32 = 10.0;

#[derive(serde::Deserialize)]
pub struct Mix {
    linear_weights: [f32; HARMONICS],
    linear_bias: f32,
}

/// `(2 * BINS, frames)` values, channel by channel: magnitudes, then phases,
/// with `pitch.len() * FRAMES_PER_STEP + 1` frames.
pub fn source(pitch: &[f32], mix: &Mix, noise: &mut Noise) -> Vec<f32> {
    // One silent step after the end, so the last frames see what follows.
    let mut pitch = pitch.to_vec();
    let frames = pitch.len() * FRAMES_PER_STEP + 1;
    pitch.push(0.0);
    transform(&wave(&pitch, mix, noise), frames)
}

fn wave(pitch: &[f32], mix: &Mix, noise: &mut Noise) -> Vec<f32> {
    // Cycles of the fundamental at the middle of each step.
    let mut cycles = Vec::with_capacity(pitch.len() + 1);
    let mut total = 0.0f64;
    for &hz in pitch {
        total += hz as f64 / 24_000.0 * SAMPLES_PER_STEP as f64;
        cycles.push(total);
    }
    cycles.push(total);

    // The model mixes nine sines and nine noises with the same weights. Nine
    // independent noises mixed that way are one noise with this strength.
    let noise_mix = mix.linear_weights.iter().map(|w| w * w).sum::<f32>().sqrt();
    let last = (pitch.len() - 1) as f64;
    let mut out = Vec::with_capacity(pitch.len() * SAMPLES_PER_STEP);
    for (step, &hz) in pitch.iter().enumerate() {
        let voiced = hz > VOICED_ABOVE_HZ;
        let amount = noise_mix * if voiced { VOICED_NOISE } else { SINE_AMP / 3.0 };
        for i in 0..SAMPLES_PER_STEP {
            let mut value = mix.linear_bias + amount * noise.next();
            if voiced {
                let t = step * SAMPLES_PER_STEP + i;
                let at = ((t as f64 + 0.5) / SAMPLES_PER_STEP as f64 - 0.5).clamp(0.0, last);
                let k = at as usize;
                let phase = cycles[k] + (cycles[k + 1] - cycles[k]) * (at - k as f64);
                // sin(nx) for n = 1..9 from sin x and cos x alone.
                let (sin, cos) = (((phase - phase.floor()) as f32) * 2.0 * PI).sin_cos();
                let (mut before, mut now) = (0.0, sin);
                let mut sum = 0.0;
                for w in mix.linear_weights {
                    sum += w * now;
                    (before, now) = (now, 2.0 * cos * now - before);
                }
                // The pitch curve dips a hair below zero around silence. The
                // original wraps that to a full turn per sample, which lands
                // half a turn off: the wave flips. The model learned with it.
                let flips = pitch.get(k + 1).is_some_and(|&next| next < 0.0);
                value += if flips { -SINE_AMP * sum } else { SINE_AMP * sum };
            }
            out.push(value.tanh());
        }
    }
    out
}

fn transform(wave: &[f32], frames: usize) -> Vec<f32> {
    let mut cos = [[0.0f32; WINDOW]; BINS];
    let mut sin = [[0.0f32; WINDOW]; BINS];
    for k in 0..BINS {
        for n in 0..WINDOW {
            let hann = 0.5 * (1.0 - (2.0 * PI * n as f32 / WINDOW as f32).cos());
            let angle = 2.0 * PI * ((k * n) % WINDOW) as f32 / WINDOW as f32;
            cos[k][n] = hann * angle.cos();
            sin[k][n] = -hann * angle.sin();
        }
    }
    let half = WINDOW / 2;
    let mut padded = vec![wave[0]; half];
    padded.extend_from_slice(wave);

    let mut out = vec![0.0; 2 * BINS * frames];
    let (magnitudes, phases) = out.split_at_mut(BINS * frames);
    for (k, (magnitudes, phases)) in
        magnitudes.chunks_exact_mut(frames).zip(phases.chunks_exact_mut(frames)).enumerate()
    {
        // At both ends of the spectrum the imaginary part is exactly +0; a
        // computed -0 would flip the phase from pi to -pi.
        let real_only = k == 0 || k == BINS - 1;
        for t in 0..frames {
            let part: &[f32; WINDOW] = padded[t * HOP..t * HOP + WINDOW].try_into().unwrap();
            let dot = |basis: &[f32; WINDOW]| part.iter().zip(basis).map(|(a, b)| a * b).sum::<f32>();
            let re = dot(&cos[k]);
            let im = if real_only { 0.0 } else { dot(&sin[k]) };
            magnitudes[t] = (re * re + im * im + 1e-14).sqrt();
            phases[t] = im.atan2(re);
        }
    }
    out
}

/// Gaussian noise.
pub struct Noise {
    state: u64,
    spare: Option<f32>,
    level: f32,
}

impl Noise {
    pub fn new(seed: u64) -> Self {
        Self { state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, spare: None, level: 1.0 }
    }

    /// No noise at all, to compare against a reference.
    pub fn silent() -> Self {
        Self { level: 0.0, ..Self::new(1) }
    }

    fn uniform(&mut self) -> f32 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        ((self.state >> 40) as f32 + 0.5) / (1u32 << 24) as f32
    }

    fn next(&mut self) -> f32 {
        if self.level == 0.0 {
            return 0.0;
        }
        if let Some(spare) = self.spare.take() {
            return spare;
        }
        let radius = (-2.0 * self.uniform().ln()).sqrt();
        let (sin, cos) = (2.0 * PI * self.uniform()).sin_cos();
        self.spare = Some(radius * sin);
        radius * cos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_gaussian() {
        let mut noise = Noise::new(7);
        let n = 200_000;
        let values: Vec<f32> = (0..n).map(|_| noise.next()).collect();
        let mean = values.iter().sum::<f32>() / n as f32;
        let variance = values.iter().map(|v| v * v).sum::<f32>() / n as f32;
        assert!(mean.abs() < 0.01 && (variance - 1.0).abs() < 0.02, "{mean} {variance}");
    }

    #[test]
    fn a_steady_pitch_peaks_at_its_own_frequency() {
        let mix = Mix { linear_weights: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], linear_bias: 0.0 };
        let wave = wave(&[200.0; 80], &mix, &mut Noise::silent());
        let rises = wave.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((198..=201).contains(&rises), "{rises} cycles in a second");
    }
}
