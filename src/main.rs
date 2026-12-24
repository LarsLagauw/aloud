//! Select text in any app, press a shortcut, and hear it read aloud.

mod app;
mod audio;
mod hotkey;
mod panel;
mod selection;
mod selftest;

fn main() {
    let mtm = objc2::MainThreadMarker::new().expect("main runs on the main thread");
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--self-test") {
        let folder = args.next().unwrap_or_else(|| ".".into());
        selftest::start(folder.into());
    }
    app::run(mtm);
}
