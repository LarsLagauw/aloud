//! A sentence in, audio out, with the moment each word is said.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::coreml::Result;
use crate::harmonics::Noise;
use crate::kokoro::{Kokoro, MAX_SOUNDS, Made, SAMPLE_RATE, SAMPLES_PER_UNIT, Voice};
use crate::words::{Word, Words};

pub struct Speech {
    pub audio: Vec<f32>,
    pub words: Vec<Spoken>,
}

pub struct Spoken {
    /// Where the word is in the text, in bytes.
    pub range: Range<usize>,
    /// When it starts, in seconds.
    pub from: f32,
}

pub struct Speaker {
    kokoro: Kokoro,
    words: Words,
    voices: HashMap<String, Voice>,
    folder: PathBuf,
}

impl Speaker {
    pub fn load(folder: &Path) -> Result<Self> {
        Ok(Self {
            kokoro: Kokoro::load(folder, Noise::new(1))?,
            words: Words::load(folder)?,
            voices: HashMap::new(),
            folder: folder.to_path_buf(),
        })
    }

    pub fn warm_up(&mut self, ready: impl FnMut(usize, usize)) -> Result<()> {
        self.kokoro.warm_up(ready)
    }

    /// Voices are named after their accent and sex: `af_heart` is American and
    /// female, `bm_george` British and male.
    pub fn say(&mut self, text: &str, voice: &str) -> Result<Speech> {
        if !self.voices.contains_key(voice) {
            let file = self.folder.join("voices").join(format!("{voice}.bin"));
            self.voices.insert(voice.into(), Voice::load(&file)?);
        }
        let words = self.words.read(text, voice.starts_with('b'));
        let mut speech = Speech { audio: Vec::new(), words: Vec::new() };
        for part in parts(&words) {
            self.say_part(&words[part], voice, &mut speech)?;
        }
        Ok(speech)
    }

    fn say_part(&mut self, words: &[Word], voice: &str, speech: &mut Speech) -> Result<()> {
        let mut sounds: Vec<i32> = words.iter().flat_map(|w| &w.sounds).copied().collect();
        sounds.truncate(MAX_SOUNDS);
        if sounds.is_empty() {
            return Ok(());
        }
        let clip = match self.kokoro.say(&sounds, &self.voices[voice])? {
            Made::Clip(clip) => clip,
            Made::TooLong if words.len() > 1 => {
                let (first, second) = words.split_at(words.len() / 2);
                self.say_part(first, voice, speech)?;
                return self.say_part(second, voice, speech);
            }
            Made::TooLong => return Ok(()),
        };

        // Every clip starts and ends with silence; keep just enough of it.
        let loud = |sample: &f32| sample.abs() > 0.008;
        let Some(first) = clip.audio.iter().position(loud) else { return Ok(()) };
        let last = clip.audio.iter().rposition(loud).unwrap();
        let from = first.saturating_sub(SAMPLE_RATE / 50);
        let to = (last + SAMPLE_RATE / 25).min(clip.audio.len());
        if !speech.audio.is_empty() {
            speech.audio.extend(std::iter::repeat_n(0.0, SAMPLE_RATE / 10));
        }
        let start = speech.audio.len() as f32 - from as f32;
        speech.audio.extend_from_slice(&clip.audio[from..to]);
        fade_ends(&mut speech.audio, to - from);

        let mut units = clip.units[0];
        let mut lengths = clip.units[1..].iter();
        for word in words {
            let at = (start + (units * SAMPLES_PER_UNIT) as f32) / SAMPLE_RATE as f32;
            speech.words.push(Spoken { range: word.range.clone(), from: at.max(0.0) });
            units += lengths.by_ref().take(word.sounds.len()).sum::<usize>();
        }
        Ok(())
    }
}

/// Five milliseconds in and out on the last `len` samples, so nothing clicks.
fn fade_ends(audio: &mut [f32], len: usize) {
    let start = audio.len() - len;
    let clip = &mut audio[start..];
    let ramp = (SAMPLE_RATE / 200).min(len / 2);
    for i in 0..ramp {
        let level = i as f32 / ramp as f32;
        clip[i] *= level;
        clip[len - 1 - i] *= level;
    }
}

/// Cuts a sentence into parts the model can hold, at a comma when there is one
/// in the second half, and evenly enough that no part is a stray word.
fn parts(words: &[Word]) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = 0;
    while start < words.len() {
        let total: usize = words[start..].iter().map(|w| w.sounds.len()).sum();
        if total <= MAX_SOUNDS {
            parts.push(start..words.len());
            break;
        }
        let aim = if total < 2 * MAX_SOUNDS { total.div_ceil(2) } else { MAX_SOUNDS };
        let (mut length, mut at_word, mut at_pause) = (0, start + 1, None);
        for (i, word) in words.iter().enumerate().skip(start) {
            length += word.sounds.len();
            if length > MAX_SOUNDS {
                break;
            }
            if length <= aim {
                at_word = i + 1;
            }
            if word.pause && length > MAX_SOUNDS / 3 {
                at_pause = Some(i + 1);
            }
        }
        let end = at_pause.unwrap_or(at_word);
        parts.push(start..end);
        start = end;
    }
    parts
}

pub fn write_wav(path: &Path, audio: &[f32]) -> std::io::Result<()> {
    let size = audio.len() as u32 * 2;
    let rate = SAMPLE_RATE as u32;
    let mut file = Vec::with_capacity(44 + size as usize);
    file.extend(b"RIFF");
    file.extend((36 + size).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend(rate.to_le_bytes());
    file.extend((rate * 2).to_le_bytes());
    file.extend(b"\x02\0\x10\0data");
    file.extend(size.to_le_bytes());
    file.extend(audio.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()));
    std::fs::write(path, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(sounds: usize, pause: bool) -> Word {
        Word { range: 0..0, sounds: vec![1; sounds], pause }
    }

    #[test]
    fn long_sentences_are_cut_at_commas() {
        let words: Vec<Word> = (0..40).map(|i| word(5, i == 14)).collect();
        assert_eq!(parts(&words), [0..15, 15..40]);
    }

    #[test]
    fn parts_cover_everything_and_fit() {
        let words: Vec<Word> = (0..200).map(|i| word(1 + i % 9, i % 17 == 0)).collect();
        let parts = parts(&words);
        assert_eq!(parts.iter().map(|p| p.len()).sum::<usize>(), words.len());
        for part in parts {
            assert!(words[part].iter().map(|w| w.sounds.len()).sum::<usize>() <= MAX_SOUNDS);
        }
    }
}
