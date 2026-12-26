# Spek

An acoustic spectrum analyser for macOS 12 or later on Apple Silicon. It draws the spectrogram of
any audio file FFmpeg can decode.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/dark.jpg">
  <img src="docs/light.jpg" alt="Spek showing the spectrogram of a short tune">
</picture>

This is an independent, slimmed-down Rust version of [Spek](https://github.com/alexkay/spek) by
Alexander Kojevnikov and contributors.

## Build

You need the Xcode Command Line Tools (`xcode-select --install`), Rust and pkg-config
(`brew install rust pkgconf`).

    git clone https://github.com/FreeGuwop/spek-rust.git
    cd spek-rust
    ./scripts/build-ffmpeg.sh       # once; builds a static FFmpeg in deps/
    cargo install-app               # builds Spek.app and puts it in /Applications

`cargo install-app ~/Applications` puts it somewhere else, and `./scripts/bundle.sh` only builds
`target/Spek.app`.

The app is signed for use on the Mac that built it. Other Macs will show a Gatekeeper warning.

## Use

Drop an audio file on the window, or choose File → Open. Move the pointer over the spectrogram to
read the time, frequency and level. A tone at full volume is 0 dB, or up to 2 dB less if it falls
between two frequency bands. Copy (⌘C) and Save as PNG (⌘S) keep the picture as shown.

Every setting is in the toolbar's options menu and the Spectrogram menu, and has a key. Hold Shift
to go the other way. Channel and Audio Stream appear only for files with more than one.

| Key | Setting |
|---|---|
| C | Channel |
| S | Audio stream |
| P | Palette |
| U, L | Upper and lower ends of the level scale |
| W | FFT size: larger separates pitches better but blurs timing |
| F | FFT window |

There is also a command for scripts:

    cargo run --release -p spek-cli -- song.flac --output song.png

## Layout

 * `crates/spek-core`: analysis and palettes, with no user interface or decoder.
 * `crates/spek-decode`: audio decoding, the only crate that uses FFmpeg.
 * `crates/spek-mac`: the app.
 * `crates/spek-cli`: the `spek` command.
 * `xtask`: `cargo install-app`.

`cargo test --workspace` runs the tests. They leave pictures of the window in `target/tmp`.

## Licence

GNU GPL version 3; see [LICENSE](LICENSE) and [CREDITS.md](CREDITS.md).
