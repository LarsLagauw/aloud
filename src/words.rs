//! Written English to Kokoro's sounds, word by word.

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

use misaki_rs::fallback::FallbackError;
use misaki_rs::{Fallback, G2P, Language};

use crate::coreml::{Array, Model, Result, Units};

pub struct Word {
    /// Where the word is in the text, in bytes.
    pub range: Range<usize>,
    /// Ids from Kokoro's vocabulary, with a space at the end if one follows.
    pub sounds: Vec<i32>,
    /// A good place to breathe follows.
    pub pause: bool,
}

pub struct Words {
    american: G2P,
    british: G2P,
    ids: HashMap<char, i32>,
}

impl Words {
    pub fn load(folder: &Path) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Vocabulary {
            vocab: HashMap<String, i32>,
        }
        let file = std::fs::read(folder.join("runtime/kokoro-vocab.json")).map_err(|e| e.to_string())?;
        let file: Vocabulary = serde_json::from_slice(&file).map_err(|e| e.to_string())?;
        let ids = file.vocab.iter().filter_map(|(k, v)| Some((k.chars().next()?, *v))).collect();
        let make = |language| -> Result<G2P> {
            let speller = Speller::load(&folder.join("g2p"))?;
            let mut g2p = G2P::with_fallback(language, Some(Box::new(speller)));
            g2p.unk = String::new();
            Ok(g2p)
        };
        Ok(Self { american: make(Language::EnglishUS)?, british: make(Language::EnglishGB)?, ids })
    }

    pub fn read(&self, text: &str, british: bool) -> Vec<Word> {
        let g2p = if british { &self.british } else { &self.american };
        let Ok((_, tokens)) = g2p.g2p(text) else { return Vec::new() };
        let mut words: Vec<Word> = Vec::new();
        let mut at = 0;
        for token in tokens {
            // Tokens come in order, so each is found right after the last one.
            let range = match text[at..].find(token.text.as_str()) {
                Some(found) if !token.text.is_empty() => at + found..at + found + token.text.len(),
                _ => at..at,
            };
            at = range.end;
            let spoken = token.phonemes.unwrap_or_default().replace('ɾ', "T");
            let mut sounds: Vec<i32> = spoken.chars().filter_map(|c| self.ids.get(&c).copied()).collect();
            if !token.whitespace.is_empty() {
                sounds.push(self.ids[&' ']);
            }
            let is_mark = !token.text.chars().any(char::is_alphanumeric);
            match words.last_mut() {
                // Commas and full stops belong to the word before them.
                Some(last) if is_mark && token.text.chars().count() <= 3 => {
                    last.pause |= token.text.contains([',', '.', ';', ':', '!', '?', '—', '–', '…', ')']);
                    last.sounds.extend(sounds);
                }
                _ if sounds.is_empty() => {}
                _ => words.push(Word { range, sounds, pause: false }),
            }
        }
        words
    }
}

/// Spells out words no dictionary has, with a small model that learned from
/// Kokoro's dictionary.
struct Speller {
    letters: HashMap<String, i32>,
    sounds: HashMap<String, String>,
    models: Mutex<Models>,
}

struct Models {
    encoder: Model,
    decoder: Model,
}

// Safety: a Core ML model may move between threads as long as one thread uses
// it at a time, and the mutex around it takes care of that.
unsafe impl Send for Models {}

const START: i32 = 1;
const END: i32 = 2;
const UNKNOWN: i32 = 3;
const LONGEST: usize = 64;

impl Speller {
    fn load(folder: &Path) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Tables {
            grapheme_to_id: HashMap<String, i32>,
            id_to_phoneme: HashMap<String, String>,
        }
        let file = std::fs::read(folder.join("g2p_vocab.json")).map_err(|e| e.to_string())?;
        let tables: Tables = serde_json::from_slice(&file).map_err(|e| e.to_string())?;
        Ok(Self {
            letters: tables.grapheme_to_id,
            sounds: tables.id_to_phoneme,
            models: Mutex::new(Models {
                encoder: Model::load(&folder.join("G2PEncoder.mlmodelc"), Units::Cpu)?,
                decoder: Model::load(&folder.join("G2PDecoder.mlmodelc"), Units::Cpu)?,
            }),
        })
    }

    fn spell(&self, word: &str) -> Result<String> {
        let mut letters = vec![START];
        letters.extend(word.chars().take(LONGEST).map(|c| *self.letters.get(c.encode_utf8(&mut [0; 4]) as &str).unwrap_or(&UNKNOWN)));
        letters.push(END);
        let models = self.models.lock().map_err(|e| e.to_string())?;
        let read = models.encoder.predict(&[("input_ids", &Array::ints(&[1, letters.len()], &letters))])?;
        let read = read.get("encoder_hidden_states")?;
        let mut made = vec![START];
        while made.len() <= LONGEST {
            let n = made.len();
            let positions: Vec<i32> = (0..n as i32).map(|i| i + 2).collect();
            let output = models.decoder.predict(&[
                ("decoder_input_ids", &Array::ints(&[1, n], &made)),
                ("encoder_hidden_states", &read),
                ("position_ids", &Array::ints(&[1, n], &positions)),
                ("causal_mask", &Array::floats(&[1, n, n], |mask| {
                    mask.iter_mut().enumerate().filter(|(i, _)| i % n > i / n).for_each(|(_, v)| *v = -1e4);
                })),
            ])?;
            let scores = output.get("logits")?.to_vec();
            let scores = &scores[scores.len() - scores.len() / n..];
            let best = scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(END, |(i, _)| i as i32);
            if best == END {
                break;
            }
            made.push(best);
        }
        Ok(made.iter().filter(|&&id| id > UNKNOWN).filter_map(|id| self.sounds.get(&id.to_string())).cloned().collect())
    }
}

impl Fallback for Speller {
    fn phonemize(&self, word: &str) -> std::result::Result<String, FallbackError> {
        // It would make up a sound for the colon in 9:30.
        let is_word = word.chars().any(char::is_alphabetic);
        match is_word.then(|| self.spell(&word.to_lowercase())) {
            Some(Ok(sounds)) if !sounds.is_empty() => Ok(sounds),
            _ => Err(FallbackError::NoPhonemes { word: word.into() }),
        }
    }
}
