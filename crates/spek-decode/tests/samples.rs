use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use spek_core::SampleSource;
use spek_decode::{AudioFile, DecodeError, Flaw};

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/samples").join(name)
}

/// A folder for one test's files, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("spek-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path, stream: usize, channel: usize) -> Result<AudioFile, DecodeError> {
    AudioFile::open(path, stream, channel, &AtomicBool::new(false))
}

/// Codec name, kbps, sample rate, bits, channels, expected samples, decoded samples.
type Expected = (&'static str, Option<u64>, u32, Option<u32>, usize, u64, usize);

#[rustfmt::skip]
const SAMPLES: &[(&str, Expected)] = &[
    ("1ch-96000Hz-24bps.ape",  ("Monkey's Audio",   None,      96000, Some(24), 1, 9600, 9600)),
    ("1ch-96000Hz-24bps.flac", ("FLAC",     None,      96000, Some(24), 1, 9600, 9600)),
    ("1ch-96000Hz-24bps.wv",   ("WavPack",  None,      96000, Some(24), 1, 9600, 9600)),
    ("2ch-44100Hz-128cbr.mp3", ("MP3",      Some(128), 44100, None,     2, 4410, 4410)),
    ("2ch-44100Hz-16bps.m4a",  ("ALAC",     None,      44100, Some(16), 2, 4410, 4410)),
    ("2ch-44100Hz-16bps.wav",  ("PCM",      None,      44100, Some(16), 2, 4410, 4410)),
    ("2ch-44100Hz-320cbr.mp3", ("MP3",      Some(320), 44100, None,     2, 4410, 4410)),
    ("2ch-44100Hz-V0.mp3",     ("MP3",      Some(201), 44100, None,     2, 4410, 4410)),
    ("2ch-44100Hz-V2.mp3",     ("MP3",      Some(150), 44100, None,     2, 4410, 4410)),
    ("2ch-44100Hz-q100.m4a",   ("AAC",      Some(160), 44100, None,     2, 5434, 4410)),
    ("2ch-44100Hz-q5.ogg",     ("Vorbis",   Some(160), 44100, None,     2, 4410, 4282)),
    ("2ch-44100Hz-std.mpc",    ("Musepack SV8", None,      44100, None,     2, 5760, 5760)),
    ("2ch-44100Hz-v1.wma",     ("Windows Media Audio 1", Some(128), 44100, None, 2, 6086, 4096)),
    ("2ch-44100Hz-v2.wma",     ("Windows Media Audio 2", Some(128), 44100, None, 2, 6086, 4096)),
    ("2ch-44100Hz.ac3",        ("AC-3", Some(192), 44100, None,    2, 4608, 4608)),
    ("2ch-44100Hz.dts",        ("DTS",      Some(1411), 44100, None,    2, 5120, 5120)),
    ("2ch-48000Hz-16bps.ape",  ("Monkey's Audio",   None,      48000, Some(16), 2, 4800, 4800)),
    ("2ch-48000Hz-16bps.flac", ("FLAC",     None,      48000, Some(16), 2, 4800, 4800)),
    ("2ch-48000Hz-16bps.wv",   ("WavPack",  None,      48000, Some(16), 2, 4800, 4800)),
];

#[test]
fn every_sample_opens_and_decodes() {
    for &(name, (codec, kbps, rate, bits, channels, samples, decoded)) in SAMPLES {
        for channel in 0..channels {
            let mut file = open(&path(name), 0, channel).expect(name);
            let info = file.info().clone();
            assert_eq!(info.codec, codec, "{name}");
            assert_eq!(info.bit_rate.map(|rate| (rate + 500) / 1000), kbps, "{name}");
            assert_eq!(info.sample_rate, rate, "{name}");
            assert_eq!(info.bit_depth, bits, "{name}");
            assert_eq!((info.streams, info.channels), (1, channels), "{name}");
            // Lengths added up from packets are rounded to the container's clock.
            assert!(info.samples.abs_diff(samples) <= 2, "{name}: {}", info.samples);

            let (mut block, mut count, mut peak) = (Vec::new(), 0, 0f32);
            while file.next_block(&mut block).expect(name) {
                peak = block.iter().fold(peak, |peak, v| peak.max(v.abs()));
                count += block.len();
            }
            assert_eq!(count, decoded, "{name}");
            // Every sample is faint noise that peaks at seven of its smallest steps.
            let expected = 7.0 / if name.contains("24bps") { 2f32.powi(23) } else { 2f32.powi(15) };
            assert!((0.7..1.2).contains(&(peak / expected)), "{name}: {peak}");
            assert!(!file.next_block(&mut block).unwrap(), "{name} restarted");
            assert_eq!(file.flaw(), None, "{name}");
            assert!(!file.restart_if_longer().unwrap(), "{name}");
        }
    }
}

/// Every sample from here on.
fn read(file: &mut AudioFile) -> Vec<f32> {
    let (mut block, mut all) = (Vec::new(), Vec::new());
    while file.next_block(&mut block).unwrap() {
        all.append(&mut block);
    }
    all
}

#[test]
fn lossless_codecs_agree() {
    let read = |name: &str| read(&mut open(&path(name), 0, 1).unwrap());
    let flac = read("2ch-48000Hz-16bps.flac");
    assert!(flac.iter().any(|&v| v != 0.0));
    assert_eq!(flac, read("2ch-48000Hz-16bps.ape"));
    assert_eq!(flac, read("2ch-48000Hz-16bps.wv"));
}

#[test]
fn bad_requests_are_reported() {
    let fail = |name, stream, channel| open(&path(name), stream, channel).err().unwrap();
    assert!(matches!(fail("no.file", 0, 0), DecodeError::NotFound));
    let wav = "2ch-44100Hz-16bps.wav";
    assert!(matches!(fail(wav, 1, 0), DecodeError::NoSuchStream { streams: 1 }));
    assert!(matches!(fail(wav, 0, 2), DecodeError::NoSuchChannel { channels: 2 }));
}

/// Writes a stereo WAV that repeats one sample, given as bytes, in each channel.
fn stereo_wav(format: u16, left: &[u8], right: &[u8]) -> Vec<u8> {
    let frames = 1000;
    let width = left.len() as u16;
    let data = [left, right].concat().repeat(frames);
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0");
    wav.extend_from_slice(&format.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&(8000 * 2 * u32::from(width)).to_le_bytes());
    wav.extend_from_slice(&(2 * width).to_le_bytes());
    wav.extend_from_slice(&(8 * width).to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// The original Spek always showed the first channel of formats that interleave their channels.
#[test]
fn each_channel_is_read_in_every_sample_format() {
    let (pcm, float) = (1, 3);
    // Each holds 0.5 on the left and −0.25 on the right.
    let cases = [
        ("u8", pcm, vec![192], vec![96]),
        ("i16", pcm, 0x4000i16.to_le_bytes().to_vec(), (-0x2000i16).to_le_bytes().to_vec()),
        ("i24", pcm, vec![0, 0, 0x40], vec![0, 0, 0xe0]),
        ("i32", pcm, (1i32 << 30).to_le_bytes().to_vec(), (-1i32 << 29).to_le_bytes().to_vec()),
        ("f32", float, 0.5f32.to_le_bytes().to_vec(), (-0.25f32).to_le_bytes().to_vec()),
        ("f64", float, 0.5f64.to_le_bytes().to_vec(), (-0.25f64).to_le_bytes().to_vec()),
    ];
    let folder = Folder::new("formats");
    for (name, format, left, right) in cases {
        let path = folder.write(name, &stereo_wav(format, &left, &right));
        for (channel, expected) in [0.5, -0.25].into_iter().enumerate() {
            let mut file = open(&path, 0, channel).unwrap();
            let samples = read(&mut file);
            assert!(samples.iter().all(|v| (v - expected).abs() < 1e-3), "{name} {channel}");
            assert_eq!(samples.len(), 1000, "{name}");
        }
    }
}

/// A mono WAV at 44.1 kHz.
fn mono_wav(samples: &[i16]) -> Vec<u8> {
    let data: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&44_100u32.to_le_bytes());
    wav.extend_from_slice(&88_200u32.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// Encodes samples with the encoder that comes with macOS.
fn encode(folder: &Folder, samples: &[i16], name: &str, options: &[&str]) -> PathBuf {
    let wav = folder.write("in.wav", &mono_wav(samples));
    let encoded = folder.0.join(name);
    let made = Command::new("/usr/bin/afconvert").args(options).args([&wav, &encoded]).status();
    assert!(made.unwrap().success());
    encoded
}

/// Raw AAC doesn't state its length or bit rate, and FFmpeg's guesses can be many times out.
#[test]
fn guessed_lengths_and_bit_rates_are_measured_instead() {
    let folder = Folder::new("aac");
    let seconds = 30;
    let mut state = 1u32;
    let mut noise = |loud: bool| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        if loud { (state >> 18) as i16 } else { 0 }
    };
    for loud_first in [false, true] {
        let frames = 44_100 * seconds;
        let samples: Vec<_> = (0..frames).map(|i| noise((i < frames / 2) == loud_first)).collect();
        let options = ["-f", "adts", "-d", "aac", "-s", "3"];
        let aac = encode(&folder, &samples, "out.aac", &options);
        let info = open(&aac, 0, 0).unwrap().info().clone();
        let found = info.seconds();
        assert!((found - f64::from(seconds)).abs() < 0.2, "{found} s, loud first: {loud_first}");
        let bits = std::fs::metadata(&aac).unwrap().len() * 8;
        let (expected, rate) = (bits as f64 / found, info.bit_rate.unwrap() as f64);
        assert!((rate / expected - 1.0).abs() < 0.02, "{rate} instead of {expected} bits/s");
    }
}

/// A second each of tones that are easy to tell apart.
fn steps(seconds: usize) -> Vec<i16> {
    let tone = |i: usize| (i as f32 * (0.02 + 0.03 * (i / 44_100) as f32)).sin() * 9000.0;
    (0..seconds * 44_100).map(|i| tone(i) as i16).collect()
}

#[test]
fn healthy_files_have_no_flaw() {
    let folder = Folder::new("healthy");
    for seconds in [1, 3] {
        // Low rates have the most padding for their length.
        for (name, options) in [
            ("aac.m4a", vec!["-f", "m4af", "-d", "aac@22050"]),
            ("he.m4a", vec!["-f", "m4af", "-d", "aach@32000", "-b", "32000"]),
            ("flac.flac", vec!["-f", "flac", "-d", "flac"]),
        ] {
            let mut file = open(&encode(&folder, &steps(seconds), name, &options), 0, 0).unwrap();
            read(&mut file);
            assert_eq!(file.flaw(), None, "{seconds} s of {name}");
        }
    }
}

#[test]
fn audio_after_damage_stays_in_its_place() {
    let folder = Folder::new("gap");
    let samples = steps(20);
    let options = ["-f", "flac", "-d", "flac"];
    let mut data = std::fs::read(encode(&folder, &samples, "whole.flac", &options)).unwrap();
    let length = data.len();
    data.drain(length * 3 / 10..length * 6 / 10);
    let mut file = open(&folder.write("damaged.flac", &data), 0, 0).unwrap();
    let found = read(&mut file);
    assert_eq!(file.flaw(), Some(Flaw::Damaged));
    assert_eq!(found.len(), samples.len());
    for second in [0, 2, 15, 19] {
        for i in second * 44_100..(second + 1) * 44_100 {
            assert_eq!(found[i], f32::from(samples[i]) / 32_768.0, "{second} s");
        }
    }
    assert!(found[10 * 44_100..11 * 44_100].iter().all(|&sample| sample == 0.0));
}

#[test]
fn a_wrong_time_changes_nothing() {
    let folder = Folder::new("time");
    let mut film = film(false, THROUGHOUT, &[&[0x4000]]);
    // The sixth tenth of a second says it belongs half a minute in.
    let time = film.windows(4).position(|bytes| bytes == [0x82, 0x01, 0xf4, 0x80]).unwrap();
    film[time + 1..time + 3].copy_from_slice(&30_000u16.to_be_bytes());
    let mut file = open(&folder.write("a.mkv", &film), 0, 0).unwrap();
    assert_eq!(read(&mut file), [0.5; 8000]);
    assert!(!file.restart_if_longer().unwrap());
    assert_eq!(file.flaw(), None);
}

/// Joined files, and some with a wrong header, go on for longer than they claim.
#[test]
fn audio_past_the_claimed_length_is_found() {
    let folder = Folder::new("longer");
    let flac = std::fs::read(path("2ch-48000Hz-16bps.flac")).unwrap();
    let mut file = open(&folder.write("joined.flac", &flac.repeat(10)), 0, 1).unwrap();
    assert_eq!(file.info().samples, 4800);
    let samples = read(&mut file);
    assert!(samples.len() > 40_000, "{}", samples.len());
    assert!(file.restart_if_longer().unwrap());
    assert_eq!(file.info().samples, samples.len() as u64);
    assert!(read(&mut file) == samples, "the second reading differs");
    assert!(!file.restart_if_longer().unwrap());
    assert_eq!(file.flaw(), None);
}

/// FFmpeg makes do with what there is of a WAV, and says nothing.
#[test]
fn a_truncated_wav_is_noticed() {
    let folder = Folder::new("truncated");
    let wav = mono_wav(&steps(2));
    let flaw = |name, data: &[u8]| {
        let mut file = open(&folder.write(name, data), 0, 0).unwrap();
        read(&mut file);
        file.flaw()
    };
    assert_eq!(flaw("whole.wav", &wav), None);
    assert_eq!(flaw("half.wav", &wav[..wav.len() / 2]), Some(Flaw::Damaged));
    // Some programs count the whole file, not all but its first 8 bytes.
    let mut generous = wav.clone();
    generous[4..8].copy_from_slice(&(wav.len() as u32).to_le_bytes());
    assert_eq!(flaw("generous.wav", &generous), None);
    // Recorders that are cut off leave the length at 0 or as high as it goes.
    for unknown in [0u32, 0x7fff_ffff, u32::MAX] {
        let mut wav = wav.clone();
        wav[4..8].copy_from_slice(&unknown.to_le_bytes());
        wav[40..44].copy_from_slice(&unknown.to_le_bytes());
        assert_eq!(flaw("unknown.wav", &wav), None, "{unknown}");
    }
}

/// One sample that isn't a number would otherwise silence everything near it.
#[test]
fn impossible_samples_are_left_out() {
    let bytes = |value: f32| value.to_le_bytes();
    let folder = Folder::new("impossible");
    for bad in [f32::NAN, f32::INFINITY, -1e25] {
        let wav = folder.write("bad.wav", &stereo_wav(3, &bytes(bad), &bytes(0.5)));
        for (channel, value, flaw) in [(0, 0.0, Some(Flaw::Damaged)), (1, 0.5, None)] {
            let mut file = open(&wav, 0, channel).unwrap();
            assert!(read(&mut file).iter().all(|&sample| sample == value), "{bad}");
            assert_eq!(file.flaw(), flaw, "{bad}, channel {channel}");
        }
    }
}

#[test]
fn unusual_names_open() {
    let folder = Folder::new("names");
    let wav = std::fs::read(path("2ch-44100Hz-16bps.wav")).unwrap();
    for name in ["a:b.wav", "100% %20 ?x=1.wav", "日本語 🎵.wav"] {
        assert!(open(&folder.write(name, &wav), 0, 0).is_ok(), "{name}");
    }
}

#[test]
fn broken_files_are_explained() {
    let folder = Folder::new("broken");
    let error = open(&folder.write("text.mp3", b"not audio at all"), 0, 0).err().unwrap();
    let DecodeError::Unreadable(reason) = &error else { panic!("{error:?}") };
    assert!(!reason.is_empty());

    let empty = open(&folder.write("empty.wav", &mono_wav(&[])), 0, 0);
    assert_eq!(empty.err(), Some(DecodeError::Empty));

    // Purchases with copy protection name their audio "drms".
    let mut m4a = std::fs::read(path("2ch-44100Hz-q100.m4a")).unwrap();
    let sample_entry = m4a.windows(12).position(|w| &w[..4] == b"mp4a" && w[4..] == [0; 8]);
    let name = sample_entry.or(m4a.windows(4).position(|w| w == b"mp4a")).unwrap();
    m4a[name..name + 4].copy_from_slice(b"drms");
    let protected = open(&folder.write("bought.m4a", &m4a), 0, 0);
    assert_eq!(protected.err(), Some(DecodeError::Protected));

    // A good header followed by rubbish mustn't look like silence.
    let mut flac = std::fs::read(path("2ch-48000Hz-16bps.flac")).unwrap();
    let audio = flac.len() / 8;
    for (i, byte) in flac.iter_mut().enumerate().skip(audio) {
        *byte = (i * 31 + 7) as u8;
    }
    let mut file = open(&folder.write("rubbish.flac", &flac), 0, 0).unwrap();
    let mut block = Vec::new();
    let result = loop {
        match file.next_block(&mut block) {
            Ok(true) => {}
            other => break other,
        }
    };
    assert_eq!(result, Err(DecodeError::Damaged));
}

#[test]
fn measuring_a_file_can_be_cancelled() {
    // One length comes from the packets, the other from decoding.
    for name in ["2ch-44100Hz.ac3", "2ch-44100Hz-std.mpc"] {
        let result = AudioFile::open(&path(name), 0, 0, &AtomicBool::new(true));
        assert_eq!(result.err(), Some(DecodeError::Cancelled), "{name}");
    }
}

#[test]
fn problems_with_the_path_are_told_apart() {
    // Relative, or FFmpeg wouldn't take "no" for a protocol.
    assert_eq!(open(Path::new("no:such.wav"), 0, 0).err(), Some(DecodeError::NotFound));

    let folder = Folder::new("locked");
    let locked = folder.write("a.wav", b"RIFF");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(open(&locked, 0, 0).err(), Some(DecodeError::PermissionDenied));
}

/// A Matroska element. Its length is written in eight bytes, which is always allowed.
fn element(id: &[u8], data: &[u8]) -> Vec<u8> {
    let length = (data.len() as u64 | 1 << 56).to_be_bytes();
    [id, &length, data].concat()
}

/// Which tenths of a second have sound.
const THROUGHOUT: std::ops::Range<u16> = 0..10;

/// A second of film: a video track, unless it's sound only, then a track of 16-bit sound at 8 kHz
/// for each list of channels, which hold a steady level.
fn film(has_video: bool, tenths: std::ops::Range<u16>, sounds: &[&[i16]]) -> Vec<u8> {
    let track = |number: u8, kind: u8, codec: &str, details: Vec<u8>| {
        let [number, uid] = [&b"\xd7"[..], b"\x73\xc5"].map(|id| element(id, &[number]));
        let kind = element(b"\x83", &[kind]);
        element(b"\xae", &[number, uid, kind, element(b"\x86", codec.as_bytes()), details].concat())
    };
    let size = [element(b"\xb0", &[16]), element(b"\xba", &[16])].concat();
    let mut tracks = Vec::new();
    let mut cluster = element(b"\xe7", &[0]);
    if has_video {
        tracks.extend(track(1, 1, "V_VP8", element(b"\xe0", &size)));
        cluster.extend(element(b"\xa3", &[0x81, 0, 0, 0x80, 1, 2, 3, 4]));
    }
    for (number, channels) in (2..).zip(sounds) {
        let rate = element(b"\xb5", &8000f64.to_be_bytes());
        let count = element(b"\x9f", &[channels.len() as u8]);
        let audio = element(b"\xe1", &[rate, count, element(b"\x62\x64", &[16])].concat());
        tracks.extend(track(number, 2, "A_PCM/INT/LIT", audio));
        let frame: Vec<u8> = channels.iter().flat_map(|level| level.to_le_bytes()).collect();
        for tenth in tenths.clone() {
            let [high, low] = (tenth * 100).to_be_bytes();
            let block = [&[0x80 | number, high, low, 0x80][..], &frame.repeat(800)].concat();
            cluster.extend(element(b"\xa3", &block));
        }
    }
    let duration = element(b"\x44\x89", &1000f64.to_be_bytes());
    let scale = element(b"\x2a\xd7\xb1", &1_000_000u32.to_be_bytes());
    let info = element(b"\x15\x49\xa9\x66", &[scale, duration].concat());
    let tracks = element(b"\x16\x54\xae\x6b", &tracks);
    let cluster = element(b"\x1f\x43\xb6\x75", &cluster);
    let header = element(b"\x1a\x45\xdf\xa3", &element(b"\x42\x82", b"matroska"));
    [header, element(b"\x18\x53\x80\x67", &[info, tracks, cluster].concat())].concat()
}

#[test]
fn every_sound_track_of_a_film_can_be_read() {
    let folder = Folder::new("film");
    let mkv = folder.write("a.mkv", &film(true, THROUGHOUT, &[&[0x4000, -0x2000], &[0x1000]]));
    for (stream, channel, expected) in [(0, 0, 0.5), (0, 1, -0.25), (1, 0, 0.125)] {
        let mut file = open(&mkv, stream, channel).unwrap();
        let info = file.info();
        assert_eq!((info.streams, info.channels, info.samples), (2, 2 - stream, 8000));
        let samples = read(&mut file);
        assert!(samples.iter().all(|&v| v == expected), "stream {stream}, channel {channel}");
        assert_eq!(samples.len(), 8000);
    }
    assert_eq!(open(&mkv, 2, 0).err(), Some(DecodeError::NoSuchStream { streams: 2 }));

    let silent = folder.write("silent.mkv", &film(true, THROUGHOUT, &[]));
    assert_eq!(open(&silent, 0, 0).err(), Some(DecodeError::NoAudio));
}

#[test]
fn an_incomplete_file_is_noticed() {
    let folder = Folder::new("incomplete");
    let film = film(false, THROUGHOUT, &[&[0x4000]]);
    for (length, flaw) in [(film.len(), None), (film.len() / 2, Some(Flaw::Damaged))] {
        let mut file = open(&folder.write("a.mkv", &film[..length]), 0, 0).unwrap();
        read(&mut file);
        assert_eq!((file.info().samples, file.flaw()), (8000, flaw));
    }
}

/// Many films go on for longer than their sound, or start before it.
#[test]
fn sound_keeps_its_place_in_a_film() {
    let folder = Folder::new("place");
    for (tenths, silent, loud) in [(5..10, 4000, 4000), (0..4, 0, 3200)] {
        let film = film(true, tenths, &[&[0x4000]]);
        let mut file = open(&folder.write("a.mkv", &film), 0, 0).unwrap();
        let samples = read(&mut file);
        assert_eq!(samples, [vec![0.0; silent], vec![0.5; loud]].concat());
        assert_eq!((file.info().samples, file.flaw()), (8000, None));
    }
}

/// Broadcasts can go from stereo to mono and back.
#[test]
fn a_channel_that_goes_away_is_silent_for_as_long() {
    let folder = Folder::new("change");
    let convert = |channels| {
        let aac = folder.0.join("out.aac");
        let made = Command::new("/usr/bin/afconvert")
            .args(["-f", "adts", "-d", "aac", "-c", channels])
            .args([&path("2ch-44100Hz-16bps.wav"), &aac])
            .status();
        assert!(made.unwrap().success());
        std::fs::read(aac).unwrap()
    };
    let (stereo, mono) = (convert("2"), convert("1"));
    let both = folder.write("both.aac", &[&stereo[..], &mono, &stereo].concat());
    let mut file = open(&both, 0, 1).unwrap();
    assert_eq!(read(&mut file).len() as u64, file.info().samples);
    assert_eq!(file.flaw(), Some(Flaw::MixedFormats));
}
