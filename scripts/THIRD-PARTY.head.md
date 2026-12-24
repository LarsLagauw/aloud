# What Aloud is built on

## Models and speech

- [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) by hexgrad: the voices and the model behind them. Apache-2.0.
- [kokoro-coreml](https://github.com/mattmireles/kokoro-coreml) by Matt Mireles: Kokoro cut up and converted for the Neural Engine. Aloud ships these models, and `src/kokoro.rs` and `src/harmonics.rs` are a Rust port of its Swift pipeline. Apache-2.0.
- [FluidAudio](https://github.com/FluidInference/FluidAudio) by FluidInference: the small model that spells out unknown words, which `src/words.rs` runs. Apache-2.0.
- [misaki](https://github.com/hexgrad/misaki) by hexgrad, through [misaki-rs](https://github.com/MicheleYin/misaki-rs) by Michele Yin: English spelling to sounds. Apache-2.0 and MIT.

The Apache-2.0 licence is in the file `LICENSE`.

## Rust crates

