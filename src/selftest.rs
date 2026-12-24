//! `Aloud --self-test FOLDER` drives the real app without a sound: it reads a
//! text, compares what went to the speakers with the voice sample by sample,
//! pauses, skips, and goes back, and leaves pictures of the panel.

use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crate::app::{State, on_main_wait};

const TEXT: &str = "Aloud reads what you select. Dr. Smith's plan costs $3.5 million, which is a lot of money for a plan that nobody has read yet, not even the people who asked for it back in 2024.\n\nThis is a new paragraph. It has two sentences.";

pub fn start(folder: PathBuf) {
    thread::spawn(move || {
        let failed = steps(&folder);
        match &failed {
            Ok(()) => println!("SELF-TEST OK"),
            Err(why) => println!("SELF-TEST FAILED: {why}"),
        }
        std::process::exit(failed.is_err() as i32);
    });
}

/// Every sample made must have reached the speakers, in order, with nothing in
/// between. Returns how many did.
fn compare(recorded: &[f32], made: &[f32]) -> Result<usize, String> {
    let first = |samples: &[f32]| samples.iter().position(|s| s.abs() > 0.001).ok_or("only silence");
    let (recorded, made) = (&recorded[first(recorded)?..], &made[first(made)?..]);
    let count = recorded.len().min(made.len());
    if count < 3 * 24_000 {
        return Err(format!("only {count} samples were recorded"));
    }
    match (0..count).find(|&i| (recorded[i] - made[i]).abs() > 0.0005) {
        Some(at) => Err(format!("the sound breaks after {:.3} s", at as f32 / 24_000.0)),
        None => Ok(count),
    }
}

fn steps(folder: &std::path::Path) -> Result<(), String> {
    let start = Instant::now();
    let get = |work: fn(&mut State) -> Option<(usize, usize, usize)>| on_main_wait(work).flatten();
    let progress = || get(|s| s.progress());
    let until = |what: &str, seconds: u64, test: &dyn Fn() -> bool| {
        let begin = Instant::now();
        while !test() {
            if begin.elapsed() > Duration::from_secs(seconds) {
                return Err(format!("{what} did not happen within {seconds} s"));
            }
            thread::sleep(Duration::from_millis(10));
        }
        println!("{what}: {} ms", begin.elapsed().as_millis());
        Ok(())
    };
    let picture = |name: &str| {
        let data = on_main_wait(|s| s.panel().picture().map(|d| d.to_vec())).flatten().unwrap_or_default();
        std::fs::write(folder.join(name), data).map_err(|e| e.to_string())
    };

    until("models ready", 600, &|| on_main_wait(|s| s.is_ready()) == Some(true))?;
    println!("since launch: {:.1} s", start.elapsed().as_secs_f32());
    let tape = on_main_wait(|s| {
        s.player().mute();
        s.player().set_pace(1.0);
        let tape = s.player().record();
        s.read(TEXT);
        tape
    })
    .ok_or("the app is not there")?;
    until("first sound", 20, &|| progress().is_some_and(|p| p.1 > 0))?;
    until("second sentence", 20, &|| progress().is_some_and(|p| p.0 == 1))?;
    thread::sleep(Duration::from_millis(3500));
    picture("reading.png")?;
    let made = on_main_wait(|s| s.player().samples()).unwrap_or_default();
    let recorded = tape.lock().unwrap().clone();
    println!("sound is whole: {:.1} s compared", compare(&recorded, &made)? as f32 / 24_000.0);

    on_main_wait(|s| s.play_pause());
    thread::sleep(Duration::from_millis(300));
    let paused = progress().ok_or("nothing is being read")?;
    thread::sleep(Duration::from_millis(500));
    if progress() != Some((paused.0, paused.1, progress().unwrap_or_default().2)) {
        return Err("it went on while paused".into());
    }
    picture("paused.png")?;
    on_main_wait(|s| s.play_pause());
    until("going on after a pause", 3, &|| progress().is_some_and(|p| p.1 > paused.1))?;

    on_main_wait(|s| s.step(1));
    until("skipping ahead", 5, &|| progress().is_some_and(|p| p.0 == 2))?;
    on_main_wait(|s| s.step(-1));
    until("going back", 5, &|| progress().is_some_and(|p| p.0 == 1))?;
    if on_main_wait(|s| s.takes_line_up()) != Some(true) {
        return Err("the sentences overlap".into());
    }
    on_main_wait(|s| s.step(1));
    on_main_wait(|s| s.step(1));
    until("reaching the end", 20, &|| progress().is_none())
}
