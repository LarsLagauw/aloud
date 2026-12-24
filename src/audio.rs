//! Plays speech that is still being made: samples can be added while it plays,
//! and the exact sample being heard is always known.
//!
//! The audio thread needs its samples within milliseconds, every time. So it
//! never waits for anything here, and nothing here can make it skip a turn.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_avf_audio::{
    AVAudioEngine, AVAudioFormat, AVAudioFrameCount, AVAudioPCMBuffer, AVAudioSourceNode, AVAudioTime, AVAudioUnitTimePitch,
};
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};

use aloud::kokoro::SAMPLE_RATE;

/// One text's worth of clips. The audio thread reads it while it is filled.
#[derive(Default)]
struct Track {
    /// Each clip with the sample it starts at. A slot is written once, then
    /// `count` goes up, and from then on it never changes.
    clips: Box<[OnceLock<(usize, Vec<i16>)>]>,
    count: AtomicUsize,
    len: AtomicUsize,
    at: AtomicUsize,
}

impl Track {
    fn with_room(clips: usize) -> Self {
        Self { clips: (0..clips).map(|_| OnceLock::new()).collect(), ..Default::default() }
    }

    /// Returns where the clip starts.
    fn push(&self, clip: Vec<i16>) -> usize {
        let (index, start) = (self.count.load(Relaxed), self.len.load(Relaxed));
        let len = start + clip.len();
        if self.clips.get(index).is_some_and(|slot| slot.set((start, clip)).is_ok()) {
            self.count.store(index + 1, Release);
            self.len.store(len, Release);
        }
        start
    }

    /// The samples from `at` to the end of the clip they are in.
    fn rest_of_clip(&self, at: usize) -> Option<&[i16]> {
        let clips = &self.clips[..self.count.load(Acquire)];
        let after = clips.partition_point(|clip| clip.get().is_some_and(|(start, _)| *start <= at));
        let (start, samples) = clips.get(after.checked_sub(1)?)?.get()?;
        samples.get(at - start..).filter(|rest| !rest.is_empty())
    }

    /// Fills `out` as far as there are samples, and moves on.
    fn render(&self, out: &mut [f32]) {
        let from = self.at.load(Acquire);
        let mut done = 0;
        while done < out.len()
            && let Some(samples) = self.rest_of_clip(from + done)
        {
            let count = samples.len().min(out.len() - done);
            for (to, from) in out[done..].iter_mut().zip(&samples[..count]) {
                *to = *from as f32 / 32768.0;
            }
            done += count;
        }
        // If someone skipped to another place meanwhile, that place stands.
        let _ = self.at.compare_exchange(from, from + done, AcqRel, Relaxed);
    }
}

/// How a new track gets to the audio thread, and the old one back, so that
/// memory is only ever freed on this side.
#[derive(Default)]
struct Handover {
    new: Option<Arc<Track>>,
    old: Option<Arc<Track>>,
}

pub struct Player {
    track: Arc<Track>,
    handover: Arc<Mutex<Handover>>,
    playing: Arc<AtomicBool>,
    engine: Retained<AVAudioEngine>,
    pace: Retained<AVAudioUnitTimePitch>,
}

impl Player {
    pub fn new() -> Self {
        let track = Arc::new(Track::default());
        let handover = Arc::new(Mutex::new(Handover::default()));
        let playing = Arc::new(AtomicBool::new(false));
        let (inbox, on) = (handover.clone(), playing.clone());
        let current = std::cell::RefCell::new(track.clone());
        let render = RcBlock::new(
            move |_: NonNull<Bool>, _: NonNull<AudioTimeStamp>, frames: AVAudioFrameCount, out: NonNull<AudioBufferList>| -> i32 {
                // Safety: Core Audio gives one mono buffer of `frames` floats,
                // the format this block was registered with.
                let out = unsafe {
                    let buffer = &(*out.as_ptr()).mBuffers[0];
                    std::slice::from_raw_parts_mut(buffer.mData.cast::<f32>(), frames as usize)
                };
                out.fill(0.0);
                // Only one thread renders, so this is never borrowed already.
                let mut current = current.borrow_mut();
                // If a new track is just being put in, it is there next time.
                if let Ok(mut inbox) = inbox.try_lock()
                    && let Some(new) = inbox.new.take()
                {
                    inbox.old = Some(std::mem::replace(&mut *current, new));
                }
                if on.load(Acquire) {
                    current.render(out);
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
            Self { track, handover, playing, engine, pace }
        }
    }

    pub fn mute(&self) {
        unsafe { self.engine.mainMixerNode().setOutputVolume(0.0) };
    }

    /// Records what goes to the speakers, muted or not. For the self-test.
    pub fn record(&self) -> Arc<Mutex<Vec<f32>>> {
        let tape = Arc::new(Mutex::new(Vec::new()));
        let to = tape.clone();
        let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
            // Safety: the buffer is alive during this call, and holds one
            // channel of floats, like every format used here.
            let samples = unsafe {
                let buffer = buffer.as_ref();
                std::slice::from_raw_parts((*buffer.floatChannelData()).as_ptr(), buffer.frameLength() as usize)
            };
            to.lock().unwrap().extend_from_slice(samples);
        });
        unsafe {
            self.pace.installTapOnBus_bufferSize_format_block(0, 2400, None, RcBlock::as_ptr(&tap));
        }
        tape
    }

    /// Forgets everything and starts over from sample zero, with room for this
    /// many clips.
    pub fn clear(&mut self, clips: usize) {
        self.track = Arc::new(Track::with_room(clips));
        let mut handover = self.handover.lock().unwrap();
        let unused = (handover.new.replace(self.track.clone()), handover.old.take());
        drop(handover);
        drop(unused);
    }

    /// Adds a clip and a silence after it, in seconds. Returns where it starts.
    pub fn add(&self, samples: &[f32], pause: f32) -> usize {
        let mut clip: Vec<i16> = samples.iter().map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16).collect();
        clip.resize(clip.len() + (pause * SAMPLE_RATE as f32) as usize + 1, 0);
        self.track.push(clip)
    }

    /// Samples added since the last `clear`.
    pub fn len(&self) -> usize {
        self.track.len.load(Acquire)
    }

    /// Everything added since the last `clear`, in order. For the self-test.
    pub fn samples(&self) -> Vec<f32> {
        let mut all = vec![0.0; self.len()];
        let mut done = 0;
        while let Some(clip) = self.track.rest_of_clip(done) {
            all[done..done + clip.len()].iter_mut().zip(clip).for_each(|(to, from)| *to = *from as f32 / 32768.0);
            done += clip.len();
        }
        all
    }

    /// The sample now leaving the speakers.
    pub fn heard(&self) -> usize {
        let at = self.track.at.load(Acquire);
        if at == self.len() {
            return at;
        }
        let delay = unsafe { self.engine.outputNode().presentationLatency() + self.pace.latency() };
        at.saturating_sub((delay * SAMPLE_RATE as f64) as usize)
    }

    pub fn seek(&self, sample: usize) {
        self.track.at.store(sample.min(self.len()), Release);
    }

    pub fn play(&self) -> Result<(), String> {
        self.playing.store(true, Release);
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
        self.playing.store(false, Release);
        unsafe { self.engine.pause() };
    }

    /// Stops and lets go of the speakers.
    pub fn stop(&self) {
        self.playing.store(false, Release);
        unsafe { self.engine.stop() };
    }

    pub fn set_pace(&self, pace: f32) {
        unsafe {
            self.pace.setRate(pace);
            // At normal speed the sound goes through untouched.
            self.pace.setBypass(pace == 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_play_one_after_the_other() {
        let track = Track::with_room(3);
        for (index, value) in [1000i16, 2000, 3000].into_iter().enumerate() {
            assert_eq!(track.push(vec![value; 5]), index * 5);
        }
        let mut out = [0.0; 7];
        track.render(&mut out);
        assert_eq!(out.map(|s| (s * 32768.0) as i16), [1000, 1000, 1000, 1000, 1000, 2000, 2000]);
        let mut out = [0.0; 10];
        track.render(&mut out);
        assert_eq!((out[7], out[8], track.at.load(Relaxed)), (3000.0 / 32768.0, 0.0, 15));
        // Nothing left, and no room left: neither may go wrong.
        track.render(&mut out);
        track.push(vec![1; 5]);
        assert_eq!((track.at.load(Relaxed), track.len.load(Relaxed)), (15, 15));
    }

    #[test]
    fn a_clip_added_late_is_picked_up_where_playing_stopped() {
        let track = Track::with_room(2);
        track.push(vec![1000; 3]);
        let mut out = [0.0; 5];
        track.render(&mut out);
        track.push(vec![2000; 3]);
        let mut out = [0.0; 5];
        track.render(&mut out);
        assert_eq!(out.map(|s| (s * 32768.0) as i16), [2000, 2000, 2000, 0, 0]);
    }
}
