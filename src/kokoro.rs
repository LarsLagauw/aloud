//! Kokoro-82M as a chain of Core ML models on the Neural Engine: sounds in,
//! 24 kHz audio out, with the length of every sound.
//!
//! The models and the way they are cut up come from mattmireles/kokoro-coreml.
//! This is a Rust port of its all-Neural-Engine path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;

use crate::coreml::{Array, Model, Result, Units};
use crate::harmonics::{self, BINS, FRAMES_PER_STEP, HOP, Mix, Noise, WINDOW};

pub const SAMPLE_RATE: usize = 24_000;
/// Samples per length unit of a sound: 40 units a second.
pub const SAMPLES_PER_UNIT: usize = 600;
/// Most sounds in one go: the model takes 128, two of which mark the ends.
pub const MAX_SOUNDS: usize = 126;

const TOKENS: usize = 128;
const STYLE: usize = 256;
const HIDDEN: usize = 640;
const TEXT: usize = 512;
/// The models have fixed sizes, one set per clip length in seconds.
const LENGTHS: [usize; 3] = [3, 7, 10];

/// How a voice sounds: one style per number of sounds in the clip.
pub struct Voice(Vec<f32>);

impl Voice {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if bytes.len() < STYLE * 4 || bytes.len() % (STYLE * 4) != 0 {
            return Err(format!("{} is not a voice", path.display()));
        }
        Ok(Self(bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()))
    }

    fn style(&self, sounds: usize) -> &[f32] {
        let row = sounds.clamp(1, self.0.len() / STYLE) - 1;
        &self.0[row * STYLE..][..STYLE]
    }
}

pub struct Clip {
    pub audio: Vec<f32>,
    /// Length of each sound in units, with the silence before and after as the
    /// first and last entry.
    pub units: Vec<usize>,
}

pub enum Made {
    Clip(Clip),
    /// The text takes longer to say than the largest model holds.
    TooLong,
}

/// The models for one clip length.
struct Stage {
    units: usize,
    pitch_front: Model,
    pitch_back: Model,
    decoder: Model,
    generator: Model,
    fold: Fold,
}

pub struct Kokoro {
    folder: PathBuf,
    duration_front: Model,
    duration_back: Model,
    stages: HashMap<usize, Stage>,
    mix: Mix,
    noise: Noise,
}

impl Kokoro {
    /// `folder` holds `coreml/` with compiled models and `runtime/`.
    pub fn load(folder: &Path, noise: Noise) -> Result<Self> {
        let coreml = folder.join("coreml");
        let weights = std::fs::read(folder.join("runtime/hnsf_weights.json")).map_err(|e| e.to_string())?;
        Ok(Self {
            duration_front: Model::load(&coreml.join("kokoro_duration_ane_front_t128.mlmodelc"), Units::NeuralEngine)?,
            duration_back: Model::load(&coreml.join("kokoro_duration_back_t128.mlmodelc"), Units::Cpu)?,
            stages: HashMap::new(),
            mix: serde_json::from_slice(&weights).map_err(|e| e.to_string())?,
            noise,
            folder: coreml,
        })
    }

    /// Opens the models for every clip length, smallest first, so the first
    /// words do not wait for them. The very first time on a Mac this takes a
    /// while: macOS translates the models for its Neural Engine and keeps that.
    pub fn warm_up(&mut self, mut ready: impl FnMut(usize, usize)) -> Result<()> {
        for (i, seconds) in LENGTHS.into_iter().enumerate() {
            self.stage(seconds)?;
            ready(i + 1, LENGTHS.len());
        }
        Ok(())
    }

    fn stage(&mut self, seconds: usize) -> Result<()> {
        if self.stages.contains_key(&seconds) {
            return Ok(());
        }
        let units = seconds * SAMPLE_RATE / SAMPLES_PER_UNIT;
        let open = |name: String, on| Model::load(&self.folder.join(name + ".mlmodelc"), on);
        let generator = open(format!("kokoro_generator_fold_poly_{seconds}s"), Units::NeuralEngine)?;
        let shape = generator.input_shape("x_pre").ok_or("the generator has no x_pre input")?;
        let stage = Stage {
            units,
            pitch_front: open(format!("kokoro_f0ntrain_front_t{units}"), Units::Cpu)?,
            pitch_back: open(format!("kokoro_f0ntrain_ane_back_t{units}"), Units::NeuralEngine)?,
            decoder: open(format!("kokoro_decoder_pre_{seconds}s"), Units::NeuralEngine)?,
            generator,
            fold: Fold::new(&shape),
        };
        self.stages.insert(seconds, stage);
        Ok(())
    }

    /// Says `sounds`, which are ids from Kokoro's vocabulary.
    pub fn say(&mut self, sounds: &[i32], voice: &Voice) -> Result<Made> {
        assert!(!sounds.is_empty() && sounds.len() <= MAX_SOUNDS);
        let style = voice.style(sounds.len());
        let count = sounds.len() + 2;

        // How long is each sound?
        let mut ids = [0; TOKENS];
        ids[1..=sounds.len()].copy_from_slice(sounds);
        let ids = Array::ints(&[1, TOKENS], &ids);
        let present: [i32; TOKENS] = std::array::from_fn(|i| (i < count) as i32);
        let present = Array::ints(&[1, TOKENS], &present);
        let whole_style = Array::floats(&[1, STYLE], |a| a.copy_from_slice(style));
        let speed = Array::floats(&[1], |a| a[0] = 1.0);
        let front = self.duration_front.predict(&[("input_ids", &ids), ("attention_mask", &present)])?;
        let durations = self.duration_back.predict(&[
            ("d_en", &front.get("d_en")?),
            ("t_cnn", &front.get("t_cnn")?),
            ("ref_s", &whole_style),
            ("speed", &speed),
            ("attention_mask", &present),
        ])?;
        let units: Vec<usize> = durations.get("pred_dur")?.to_vec()[..count]
            .iter()
            .map(|d| d.round().max(0.0) as usize)
            .collect();
        let total: usize = units.iter().sum();
        let seconds = (total * SAMPLES_PER_UNIT).div_ceil(SAMPLE_RATE);
        let Some(length) = LENGTHS.into_iter().find(|&l| l >= seconds) else {
            return Ok(Made::TooLong);
        };
        self.stage(length)?;
        let stage = &self.stages[&length];

        // Stretch what is known per sound to what is needed per moment.
        let spread = |source: &[f32], channels: usize, by_token: bool, width: usize| {
            Array::floats(&[1, channels, width], |out| {
                for (c, row) in out.chunks_exact_mut(width).enumerate() {
                    let mut at = 0;
                    for (token, &n) in units.iter().enumerate() {
                        let value = if by_token { source[token * channels + c] } else { source[c * TOKENS + token] };
                        row[at..at + n].fill(value);
                        at += n;
                    }
                }
            })
        };
        let mask = |width: usize| Array::floats(&[1, 1, width], |a| a[..total].fill(1.0));

        // Pitch and loudness.
        let speaking_style = Array::floats(&[1, STYLE / 2], |a| a.copy_from_slice(&style[STYLE / 2..]));
        let hidden = spread(&durations.get("d")?.to_vec(), HIDDEN, true, stage.units);
        let pitch_mask = mask(stage.units);
        let front = stage.pitch_front.predict(&[("en", &hidden), ("mask", &pitch_mask)])?;
        let curves = stage.pitch_back.predict(&[
            ("x", &front.get("x")?),
            ("s", &speaking_style),
            ("mask", &pitch_mask),
        ])?;
        let steps = 2 * total;
        let curve = |name| -> Result<Vec<f32>> {
            let mut curve = curves.get(name)?.to_vec();
            curve[steps..].fill(0.0);
            Ok(curve)
        };
        let (pitch, loudness) = (curve("F0_pred")?, curve("N_pred")?);

        // The voiced source is made on this side while the decoder runs.
        let (mix, noise) = (&self.mix, &mut self.noise);
        let (harmonics, decoded) = thread::scope(|scope| {
            let pitch = &pitch;
            let harmonics = scope.spawn(move || harmonics::source(&pitch[..steps], mix, noise));
            let decoded = (|| {
                let text = spread(&durations.get("t_en")?.to_vec(), TEXT, false, stage.units);
                stage.decoder.predict(&[
                    ("asr", &text),
                    ("f0", &Array::floats(&[1, 1, pitch.len()], |a| a.copy_from_slice(pitch))),
                    ("n_input", &Array::floats(&[1, 1, loudness.len()], |a| a.copy_from_slice(&loudness))),
                    ("ref_s", &whole_style),
                    ("mask", &mask(stage.units)),
                ])
            })();
            (harmonics.join().unwrap(), decoded)
        });

        let audio = stage.fold.generate(&stage.generator, &decoded?.get("x_pre")?, steps, &harmonics, &whole_style)?;
        Ok(Made::Clip(Clip { audio, units }))
    }
}

/// The Neural Engine refuses long axes, so the generator takes time cut into
/// rows. Each row is `core` steps wide and overlaps its neighbours by `halo`.
struct Fold {
    rows: usize,
    core: usize,
    halo: usize,
}

impl Fold {
    /// Steps shared with the rows on either side, fixed when the models were made.
    const HALO: usize = 8;
    /// Padding that makes the widest axis a multiple of five.
    const EXTRA: usize = 5;

    fn new(shape: &[usize]) -> Self {
        Self { rows: shape[0], core: shape[3] - 2 * Self::HALO, halo: Self::HALO }
    }

    fn width(&self, rate: usize) -> usize {
        (self.core + 2 * self.halo) * rate + if rate == FRAMES_PER_STEP { Self::EXTRA } else { 0 }
    }

    /// Cuts `channels` signals of `time` values into overlapping rows.
    fn cut(&self, values: &[f32], channels: usize, time: usize, rate: usize) -> Array {
        let width = self.width(rate);
        Array::floats(&[self.rows, channels, 1, width], |out| {
            for r in 0..self.rows {
                let start = (r * self.core) as isize - self.halo as isize;
                let start = start * rate as isize;
                let from = start.max(0) as usize;
                let to = ((start + width as isize).max(0) as usize).min(time);
                if to <= from {
                    continue;
                }
                let into = (from as isize - start) as usize;
                for c in 0..channels {
                    out[(r * channels + c) * width + into..][..to - from]
                        .copy_from_slice(&values[c * time + from..c * time + to]);
                }
            }
        })
    }

    /// Two masks: which values exist, and which of those this row owns, so that
    /// averages over the whole clip count each moment once.
    fn masks(&self, valid: usize, rate: usize) -> (Array, Array) {
        let width = self.width(rate);
        let make = |owned: bool| {
            Array::floats(&[self.rows, 1, 1, width], |out| {
                for (i, value) in out.iter_mut().enumerate() {
                    let (r, j) = (i / width, i % width);
                    let at = ((r * self.core + j / rate) as isize - self.halo as isize) * rate as isize + (j % rate) as isize;
                    let exists = at >= 0 && (at as usize) < valid;
                    let owner = (at.max(0) as usize / (self.core * rate)).min(self.rows - 1);
                    *value = (exists && (!owned || owner == r)) as u8 as f32;
                }
            })
        };
        (make(true), make(false))
    }

    fn generate(&self, model: &Model, decoded: &Array, steps: usize, harmonics: &[f32], style: &Array) -> Result<Vec<f32>> {
        let channels = decoded.shape()[1];
        let stride = decoded.strides()[1];
        let mut valid = vec![0.0; channels * steps];
        for (c, row) in valid.chunks_exact_mut(steps).enumerate() {
            decoded.read(c * stride, row);
        }
        let frames = steps * FRAMES_PER_STEP + 1;
        let (owned_1, exists_1) = self.masks(steps * 10, 10);
        let (owned_2, exists_2) = self.masks(frames, FRAMES_PER_STEP);
        let spectrum = model.predict(&[
            ("x_pre", &self.cut(&valid, channels, steps, 1)),
            ("har", &self.cut(harmonics, 2 * BINS, frames, FRAMES_PER_STEP)),
            ("ref_s", style),
            ("sm1", &owned_1),
            ("zm1", &exists_1),
            ("sm2", &owned_2),
            ("zm2", &exists_2),
        ])?;
        let spectrum = self.join(&spectrum.get("logits")?, frames);
        Ok(to_audio(&spectrum, frames))
    }

    /// Puts the rows back into `(2 * BINS, frames)`.
    fn join(&self, rows: &Array, frames: usize) -> Vec<f32> {
        let strides = rows.strides();
        let span = self.core * FRAMES_PER_STEP;
        let mut out = vec![0.0; 2 * BINS * frames];
        for (c, channel) in out.chunks_exact_mut(frames).enumerate() {
            for r in 0..self.rows {
                let from = r * span;
                let to = if r + 1 == self.rows { frames } else { (from + span).min(frames) };
                if from >= to {
                    break;
                }
                rows.read(r * strides[0] + c * strides[1] + self.halo * FRAMES_PER_STEP, &mut channel[from..to]);
            }
        }
        out
    }
}

/// The generator's last step, an inverse Fourier transform with overlap-add.
fn to_audio(spectrum: &[f32], frames: usize) -> Vec<f32> {
    use std::f64::consts::PI;
    let mut basis = [[0.0f32; 2 * BINS]; WINDOW];
    let window: [f64; WINDOW] = std::array::from_fn(|n| 0.5 - 0.5 * (2.0 * PI * n as f64 / WINDOW as f64).cos());
    let overlap = window.iter().map(|w| w * w).sum::<f64>() / HOP as f64;
    for n in 0..WINDOW {
        for k in 0..BINS {
            let scale = if k == 0 || k == BINS - 1 { 1.0 } else { 2.0 } / WINDOW as f64;
            let w = window[n] * scale / overlap;
            let angle = 2.0 * PI * (k * n) as f64 / WINDOW as f64;
            basis[n][k] = (angle.cos() * w) as f32;
            basis[n][BINS + k] = (-angle.sin() * w) as f32;
        }
    }

    // Four threads, each with its own stretch; the seams are added afterwards.
    let part = frames.div_ceil(4);
    let parts: Vec<Vec<f32>> = thread::scope(|scope| {
        let basis = &basis;
        let threads: Vec<_> = (0..frames)
            .step_by(part)
            .map(|from| {
                scope.spawn(move || {
                    let to = (from + part).min(frames);
                    let mut out = vec![0.0; (to - from - 1) * HOP + WINDOW];
                    for t in from..to {
                        let mut bins = [0.0f32; 2 * BINS];
                        for k in 0..BINS {
                            let magnitude = spectrum[k * frames + t].exp();
                            let (sin, cos) = spectrum[(BINS + k) * frames + t].sin().sin_cos();
                            bins[k] = magnitude * cos;
                            bins[BINS + k] = magnitude * sin;
                        }
                        let out = &mut out[(t - from) * HOP..][..WINDOW];
                        for (sample, row) in out.iter_mut().zip(basis) {
                            *sample += row.iter().zip(&bins).map(|(a, b)| a * b).sum::<f32>();
                        }
                    }
                    out
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut out = vec![0.0; (frames - 1) * HOP + WINDOW];
    for (i, samples) in parts.iter().enumerate() {
        out[i * part * HOP..].iter_mut().zip(samples).for_each(|(o, s)| *o += s);
    }
    out.truncate(out.len() - WINDOW / 2);
    out.drain(..WINDOW / 2);
    out
}
