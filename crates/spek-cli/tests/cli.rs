//! Runs the real command on the decoder's sample files.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::AtomicBool;

use spek_core::{Grid, Palette, Range, Settings, Window, analyse};
use spek_decode::AudioFile;

const WAV: &str = "2ch-44100Hz-16bps.wav";

fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../spek-decode/tests/samples").join(name)
}

fn spek(file: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spek")).arg(file).args(args).output().unwrap()
}

fn read_png(path: &Path) -> ((u32, u32), Vec<u8>) {
    let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
    let mut reader = png::Decoder::new(file).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    ((info.width, info.height), pixels)
}

#[test]
fn details_are_printed() {
    let output = spek(&sample(WAV), &["--channel", "2"]);
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text, "PCM · 16-bit · 44.1 kHz · Channel 2 of 2\n");
}

#[test]
fn the_picture_follows_every_option() {
    let png = Path::new(env!("CARGO_TARGET_TMPDIR")).join("options.png");
    let _ = std::fs::remove_file(&png);
    let options = "--channel 2 --width 90 --fft-size 512 --window hamming --palette rainbow \
                   --low -125 --high -95 --output";
    let mut args: Vec<_> = options.split_whitespace().collect();
    args.push(png.to_str().unwrap());
    assert!(spek(&sample(WAV), &args).status.success());

    let (size, pixels) = read_png(&png);
    assert_eq!(size, (90, 257));

    let cancel = AtomicBool::new(false);
    let mut file = AudioFile::open(&sample(WAV), 0, 1, &cancel).unwrap();
    let settings = Settings { fft_bits: 9, window: Window::Hamming, columns: 90 };
    let (samples, mut grid) = (file.info().samples, Grid::new(257, 90));
    analyse(&mut file, &settings, samples, &cancel, |i, levels| grid.set_column(i, levels))
        .unwrap();
    assert!(pixels == grid.to_rgb(Palette::Rainbow, Range { low: -125.0, high: -95.0 }));
    // The sound is faint, so another range would leave the picture black.
    assert!(pixels.iter().any(|&value| value > 200));
}

#[test]
fn problems_are_reported() {
    let cases: [(&str, &[&str], &str); 6] = [
        ("no.file", &[], "spek: No such file\n"),
        (WAV, &["--stream", "2"], "spek: No such stream; the file has 1\n"),
        (WAV, &["--channel", "3"], "spek: No such channel; the stream has 2\n"),
        (WAV, &["--low=-inf"], "spek: --low must be a number below --high\n"),
        (
            WAV,
            &["--output", "/no/such/place.png"],
            "spek: can't write /no/such/place.png: No such file or directory (os error 2)\n",
        ),
        (WAV, &["--low", "-20", "--high", "-20"], "spek: --low must be a number below --high\n"),
    ];
    for (name, args, expected) in cases {
        let output = spek(&sample(name), args);
        assert_eq!(output.status.code(), Some(1), "{name} {args:?}");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), expected);
    }
}

/// Joined files claim the length of their first part only.
#[test]
fn a_joined_file_is_drawn_whole() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let flac = std::fs::read(sample("2ch-48000Hz-16bps.flac")).unwrap();
    let draw = |parts: usize| {
        let file = folder.join(format!("{parts} parts.flac"));
        std::fs::write(&file, flac.repeat(parts)).unwrap();
        let png = file.with_extension("png");
        let output = spek(&file, &["--low=-125", "--high=-95", "--output", png.to_str().unwrap()]);
        assert!(output.status.success());
        read_png(&png).1
    };
    // Apart from the last column, the two were the same when only the claimed part was drawn.
    let (one, ten) = (draw(1), draw(10));
    let different = one.iter().zip(&ten).filter(|(one, ten)| one != ten).count();
    assert!(different > one.len() / 4, "{different} of {}", one.len());
}

#[test]
fn files_are_not_replaced_by_mistake() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let song = folder.join("song.wav");
    std::fs::copy(sample(WAV), &song).unwrap();
    // The same file by another name.
    let alias = folder.join("../tmp/song.wav");
    let output = spek(&song, &["--output", alias.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(std::fs::read(&song).unwrap() == std::fs::read(sample(WAV)).unwrap());

    // An older picture goes only once there is a new one, and nothing else is left behind.
    let png = folder.join("old.png");
    std::fs::write(&png, "old").unwrap();
    assert!(!spek(&folder.join("no.file"), &["--output", png.to_str().unwrap()]).status.success());
    assert_eq!(std::fs::read(&png).unwrap(), b"old");
    assert!(spek(&song, &["--output", png.to_str().unwrap()]).status.success());
    assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));
    assert!(!folder.join("old.png.part").exists());
}

#[test]
fn damage_is_reported() {
    let png = Path::new(env!("CARGO_TARGET_TMPDIR")).join("damaged.png");
    let au = png.with_extension("au");
    let run = |bytes: usize| {
        // A Sun audio file that says it has two seconds.
        let mut sound = b".snd\0\0\0\x18".to_vec();
        for number in [32_000u32, 3, 8000, 1] {
            sound.extend_from_slice(&number.to_be_bytes());
        }
        sound.resize(24 + bytes, 1);
        std::fs::write(&au, sound).unwrap();
        let output = spek(&au, &["--output", png.to_str().unwrap()]);
        (output.status.code(), String::from_utf8(output.stderr).unwrap())
    };
    assert_eq!(run(32_000), (Some(0), String::new()));
    let warning = "spek: warning: Damaged or incomplete file\n";
    assert_eq!(run(16_000), (Some(0), warning.to_owned()));
    let error = "spek: The file is damaged; nothing in it can be decoded\n";
    assert_eq!(run(0), (Some(1), error.to_owned()));
}
