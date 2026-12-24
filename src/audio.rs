//! Plays speech that is still being made: samples can be added while it plays,
//! and the exact sample being heard is always known.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_avf_audio::{AVAudioEngine, AVAudioFormat, AVAudioFrameCount, AVAudioSourceNode, AVAudioUnitTimePitch};
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use std::ptr::NonNull;

use aloud::kokoro::SAMPLE_RATE;

#[derive(Default)]
struct Track {
    /// Each clip with the sample it starts at. Clips are only ever added, so
    /// the lock is held just long enough to push one.
    clips: Vec<(usize, Vec<i16>)>,
    len: usize,
    at: usize,
    playing: bool,
}

impl Track {
    fn render(&mut self, out: &mut [f32]) {
        let mut done = 0;
        while done < out.len() && self.at < self.len {
            let index = self.clips.partition_point(|(start, _)| *start <= self.at) - 1;
            let (start, samples) = &self.clips[index];
            let samples = &samples[self.at - start..];
            let count = samples.len().min(out.len() - done);
            for (to, from) in out[done..].iter_mut().zip(&samples[..count]) {
                *to = *from as f32 / 32768.0;
            }
            done += count;
            self.at += count;
        }
    }
}

pub struct Player {
    track: Arc<Mutex<Track>>,
    muted: Arc<AtomicBool>,
    engine: Retained<AVAudioEngine>,
    pace: Retained<AVAudioUnitTimePitch>,
}

impl Player {
    pub fn new() -> Self {
        let track = Arc::new(Mutex::new(Track::default()));
        let muted = Arc::new(AtomicBool::new(false));
        let (source, silent) = (track.clone(), muted.clone());
        let render = RcBlock::new(
            move |_: NonNull<Bool>, _: NonNull<AudioTimeStamp>, frames: AVAudioFrameCount, out: NonNull<AudioBufferList>| -> i32 {
                // Safety: Core Audio gives one mono buffer of `frames` floats,
                // the format this block was registered with.
                let out = unsafe {
                    let buffer = &(*out.as_ptr()).mBuffers[0];
                    std::slice::from_raw_parts_mut(buffer.mData.cast::<f32>(), frames as usize)
                };
                out.fill(0.0);
                // The other side only ever holds the lock for a moment. If it
                // does right now, a few milliseconds of silence beat waiting.
                if let Ok(mut track) = source.try_lock()
                    && track.playing
                {
                    track.render(out);
                    if silent.load(Ordering::Relaxed) {
                        out.fill(0.0);
                    }
                }
                0
            },
        );
        unsafe {
            let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(AVAudioFormat::alloc(), SAMPLE_RATE as f64, 1)
                .expect("mono audio is always available");
            let node = AVAudioSourceNode::initWithFormat_renderBlock(AVAudioSourceNode::alloc(), &format, RcBlock::as_ptr(&render));
            let engine = AVAudioEngine::new();
            let pace = AVAudioUnitTimePitch::new();
            engine.attachNode(&node);
            engine.attachNode(&pace);
            engine.connect_to_format(&node, &pace, Some(&format));
            engine.connect_to_format(&pace, &engine.mainMixerNode(), Some(&format));
            Self { track, muted, engine, pace }
        }
    }

    pub fn mute(&self) {
        self.muted.store(true, Ordering::Relaxed);
    }

    /// Forgets everything and starts over from sample zero.
    pub fn clear(&self) {
        let old = std::mem::take(&mut *self.track.lock().unwrap());
        drop(old);
    }

    /// Adds a clip and a silence after it, in seconds. Returns where it starts.
    pub fn add(&self, samples: &[f32], pause: f32) -> usize {
        let mut clip: Vec<i16> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
        clip.resize(clip.len() + (pause * SAMPLE_RATE as f32) as usize + 1, 0);
        let mut track = self.track.lock().unwrap();
        let start = track.len;
        track.len += clip.len();
        track.clips.push((start, clip));
        start
    }

    /// Samples added since the last `clear`.
    pub fn len(&self) -> usize {
        self.track.lock().unwrap().len
    }

    /// The sample now leaving the speakers.
    pub fn heard(&self) -> usize {
        let track = self.track.lock().unwrap();
        if track.at == track.len {
            return track.at;
        }
        let delay = unsafe { self.engine.outputNode().presentationLatency() + self.pace.latency() };
        track.at.saturating_sub((delay * SAMPLE_RATE as f64) as usize)
    }

    pub fn seek(&self, sample: usize) {
        let mut track = self.track.lock().unwrap();
        track.at = sample.min(track.len);
    }

    pub fn play(&self) -> Result<(), String> {
        self.track.lock().unwrap().playing = true;
        self.keep_running()
    }

    /// Headphones coming or going stop the engine; this starts it again.
    pub fn keep_running(&self) -> Result<(), String> {
        unsafe {
            if self.engine.isRunning() {
                return Ok(());
            }
            self.engine.prepare();
            self.engine.startAndReturnError().map_err(|e| e.localizedDescription().to_string())
        }
    }

    pub fn pause(&self) {
        self.track.lock().unwrap().playing = false;
        unsafe { self.engine.pause() };
    }

    /// Stops and lets go of the speakers.
    pub fn stop(&self) {
        self.track.lock().unwrap().playing = false;
        unsafe { self.engine.stop() };
    }

    pub fn set_pace(&self, pace: f32) {
        unsafe { self.pace.setRate(pace) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_play_one_after_the_other() {
        let mut track = Track { playing: true, ..Default::default() };
        for value in [1000i16, 2000, 3000] {
            let start = track.len;
            track.clips.push((start, vec![value; 5]));
            track.len += 5;
        }
        let mut out = [0.0; 7];
        track.render(&mut out);
        assert_eq!(out.map(|s| (s * 32768.0) as i16), [1000, 1000, 1000, 1000, 1000, 2000, 2000]);
        let mut out = [0.0; 10];
        track.render(&mut out);
        assert_eq!((out[7], out[8], track.at), (3000.0 / 32768.0, 0.0, 15));
    }
}
