# Aloud: read selected text aloud on your Mac

**Select text in any Mac app, press a shortcut, and hear it read aloud.** Text to speech with natural voices, completely offline, free and open source.

**Made for Macs with Apple silicon (ARM): M1 or later, macOS 15 or later.** It does not run on Intel Macs, Windows or Linux.

**[Download Aloud for Mac](https://github.com/LarsLagauw/aloud/releases/latest)**

![Aloud's panel, filling in the words of a sentence as they are spoken](docs/panel.png)

[Hear how it sounds](docs/sample.m4a)

- **Works everywhere.** Browsers, PDFs, mail, notes, chat: if you can select it, Aloud can read it.
- **Starts at once.** The first words come about a quarter of a second after you ask, however long the text is.
- **Stays on your Mac.** There is no account and no server. Aloud contains no code that connects to the internet.
- **Easy on your Mac.** The [Kokoro](https://huggingface.co/hexgrad/Kokoro-82M) voice model runs on the Neural Engine that every Apple silicon Mac has, so your processor and graphics stay free. When it is not reading, it uses no processor time.
- **Follow along.** A small glass panel fills in each word as it is spoken. Pause, skip a sentence, or go back.
- **28 voices**, American and British, at 0.8 to 2 times the normal speed.

It is handy for long articles, for hearing mistakes in your own writing, and when reading is tiring or difficult, for example with dyslexia.

Aloud reads English. Other languages come out wrong.

## Install

You need a Mac with Apple silicon (M1 or later) and macOS 15 or later. To check, open the Apple menu and choose **About This Mac**: it should say Apple M1, M2 or another M chip, not Intel.

1. Download `Aloud-mac-arm64.zip` from the [latest release](https://github.com/LarsLagauw/aloud/releases/latest) and unzip it.
2. Move **Aloud** to your Applications folder and open it.
3. macOS will say it cannot check the app, because it is not notarized by Apple. Go to **System Settings → Privacy & Security**, scroll down and click **Open Anyway**.

The first time, your Mac needs a minute or two to prepare the voice for its Neural Engine. After that, Aloud is ready a few seconds after it opens.

## Use

- **Select text and press ⌃⌥⌘;** (Control, Option, Command and semicolon). Press it again to pause, and again to go on.
- **Or right-click the selection** and choose **Services → Read Aloud**. This needs no permission.
- The icon in the menu bar has the voices, the speed, a different shortcut, reading the clipboard, and opening at login.

The first time you use the shortcut, macOS asks for permission under **Accessibility**. Aloud needs that to see which text you have selected. Some apps don't share their selection; there, Aloud copies it and then puts back what was on your clipboard. macOS may ask again after an update.

## Build it yourself

You need [Rust](https://rustup.rs) and Apple's command line tools (`xcode-select --install`). Xcode is not needed.

```bash
git clone https://github.com/LarsLagauw/aloud.git
cd aloud
./build.sh
```

This downloads the models (443 MB, each file checked against a known checksum) and creates `dist/Aloud.app`.

## How it works

Aloud is written in Rust for Apple silicon (`aarch64-apple-darwin`) and talks to macOS directly.

| File | What it does |
| --- | --- |
| `src/script.rs` | Turns selected text into sentences: joins broken lines, drops markup, shortens links |
| `src/words.rs` | Turns words into sounds, and knows that *I read it yesterday* is not *I will read it* |
| `src/kokoro.rs` | Runs Kokoro as a chain of Core ML models on the Neural Engine |
| `src/harmonics.rs` | Makes the voice's harmonics, which need more precision than the Neural Engine has |
| `src/speech.rs` | Puts it together: a sentence in, audio and the time of every word out |
| `src/audio.rs` | Plays speech while the rest is still being made |
| `src/selection.rs` | Finds the selected text |
| `src/panel.rs`, `src/app.rs` | The panel, the menus and everything you can do with them |

On an M3 Pro, a sentence of 7 seconds takes about 0.4 seconds to make. In our tests on that Mac, this was two to five times as fast as Kokoro on the GPU with MLX, with 0.45 GB of memory instead of 3 GB.

The speech part is a library, so you can use it in your own Rust project. [`examples/say.rs`](examples/say.rs) writes a sentence to a WAV file:

```bash
cargo run --release --example say -- dist/models af_heart "Hello there." hello.wav
```

To check a change without making noise, run `cargo test` and then `dist/Aloud.app/Contents/MacOS/Aloud --self-test /tmp`. The self-test reads a text through the real app, muted, checks that every sample of the voice reaches the speakers, and saves pictures of the panel.

## Thanks

Aloud stands on [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) by hexgrad and on [kokoro-coreml](https://github.com/mattmireles/kokoro-coreml) by Matt Mireles, who worked out how to fit it on the Neural Engine. [THIRD-PARTY.md](THIRD-PARTY.md) lists everything else.

Licensed under [Apache-2.0](LICENSE).
