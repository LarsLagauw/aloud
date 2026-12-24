//! Speaks a sentence into a WAV file: `cargo run --release --example say -- MODELS VOICE "Text" out.wav`
use std::path::Path;
use std::time::Instant;

use aloud::speech::Speaker;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let [_, models, voice, text, out] = args.as_slice() else { return Err("usage: say MODELS VOICE TEXT OUT.wav".into()) };
    let mut speaker = Speaker::load(Path::new(models))?;
    speaker.warm_up(|_, _| {})?;
    speaker.say("Ready.", voice)?;
    let start = Instant::now();
    let speech = speaker.say(text, voice)?;
    let took = start.elapsed().as_secs_f32();
    let seconds = speech.audio.len() as f32 / 24_000.0;
    for word in &speech.words {
        println!("{:6.2}  {}", word.from, &text[word.range.clone()]);
    }
    println!("{seconds:.1} s of speech in {:.0} ms, {:.0} times real time", took * 1000.0, seconds / took);
    aloud::speech::write_wav(Path::new(out), &speech.audio).map_err(|e| e.to_string())
}
