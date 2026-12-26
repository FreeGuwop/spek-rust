//! Opens and decodes audio files with FFmpeg. No other crate uses FFmpeg directly.

mod error;
mod info;
mod samples;

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use ffmpeg_next as ffmpeg;

use ffmpeg::codec::{Context, Id, decoder};
use ffmpeg::ffi::{AV_NOPTS_VALUE, AVDiscard, AVDurationEstimationMethod, AVStream};
use ffmpeg::format::context::Input;
use ffmpeg::media::Type;
use ffmpeg::{Packet, Rational, Rescale, Stream, frame, log, rescale};
use spek_core::SampleSource;

pub use error::DecodeError;
pub use info::StreamInfo;

/// The loudest sample that can be real. Anything louder, or not a number at all, is damage, and
/// would drown out everything near it.
const LOUDEST: f32 = 1e6;

/// The most silence to hand out at once. A long gap in one piece could take gigabytes.
const SILENT_BLOCK: u64 = 1 << 16;

/// Why a picture of the audio could mislead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// Some of the audio is missing or makes no sense.
    Damaged,
    /// The sample rate or the number of channels changes part-way, so the axes don't fit all of it.
    MixedFormats,
}

impl fmt::Display for Flaw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Flaw::Damaged => "Damaged or incomplete file",
            Flaw::MixedFormats => "Audio format changes part-way",
        })
    }
}

/// What the length in a file's header describes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Length {
    /// This stream, so it should have that much audio.
    Stream,
    /// The whole file, of which this is the only stream. The audio should last until the end, but
    /// recorders may have left out the silent parts.
    File,
    /// The whole file, in which a film can go on for longer than its audio.
    SharedFile,
}

/// One channel of one audio stream.
pub struct AudioFile {
    path: PathBuf,
    input: Input,
    decoder: decoder::Audio,
    frame: frame::Audio,
    stream_index: usize,
    channel: usize,
    draining: bool,
    /// Samples of silence to hand out before anything else, in place of missing audio.
    silence: u64,
    /// Whether `frame` is waiting to be handed out.
    has_frame: bool,
    info: StreamInfo,
    length: Length,
    /// Whether `length` came from a first reading, by [`AudioFile::restart_if_longer`].
    has_restarted: bool,
    /// The time that counts as the beginning, in the units of `time_base`.
    start: i64,
    time_base: Rational,
    /// Samples decoded so far.
    decoded: u64,
    /// Samples handed out so far, which includes silence in place of missing audio.
    position: u64,
    /// The sample rate and channel count of the first frame.
    format: Option<(u32, u16)>,
    flaw: Option<Flaw>,
}

impl AudioFile {
    /// `stream` counts audio streams only. Both it and `channel` start at 0.
    ///
    /// A file that doesn't say how long it is has to be read through first. Setting `cancel` stops
    /// that with [`DecodeError::Cancelled`].
    pub fn open(
        path: &Path,
        stream: usize,
        channel: usize,
        cancel: &AtomicBool,
    ) -> Result<Self, DecodeError> {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            // Loads the text of FFmpeg's error messages. It can't fail.
            let _ = ffmpeg::init();
            // Every failure that matters is reported as an error.
            log::set_level(log::Level::Quiet);
        });

        let mut file = Self::open_unmeasured(path, stream, channel)?;
        if is_length_guessed(&file.input) {
            let (samples, bytes) = file.add_up_packets(cancel)?;
            // The bit rate was a guess too, from the first few packets, unless each packet has it.
            let is_stated = matches!(file.decoder.id(), Id::AC3 | Id::DTS);
            let mut bit_rate = file.info.bit_rate;
            if bit_rate.is_some() && !is_stated && samples > 0 {
                let bits = u128::from(bytes) * 8 * u128::from(file.info.sample_rate);
                bit_rate = Some((bits / u128::from(samples)) as u64);
            }
            file.restart(samples)?;
            file.info.bit_rate = bit_rate;
        }
        if file.info.samples == 0 {
            let samples = file.count_samples(cancel)?;
            file.restart(samples)?;
        }
        if file.info.samples == 0 {
            return Err(DecodeError::Empty);
        }
        Ok(file)
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// What's wrong with the audio, if anything. Complete only once every block has been read.
    pub fn flaw(&self) -> Option<Flaw> {
        let found = match self.length {
            Length::Stream => self.decoded,
            Length::File => self.position,
            Length::SharedFile => self.info.samples,
        };
        let is_short = found + self.slack() < self.info.samples;
        if is_short { Some(Flaw::Damaged) } else { self.flaw }
    }

    /// Goes back to the start with the true length, if the audio went on well past the length that
    /// the file claims. Joined files do that, and some whose header is wrong. Returns whether it
    /// did. Call this once every block has been read.
    pub fn restart_if_longer(&mut self) -> Result<bool, DecodeError> {
        // Once is enough. Wrong times in a file could make each reading longer than the last.
        let is_longer = !self.has_restarted && self.position > self.info.samples + self.slack();
        if is_longer {
            self.restart(self.position)?;
            self.has_restarted = true;
        }
        Ok(is_longer)
    }

    /// How far the claimed length may be out in a healthy file.
    fn slack(&self) -> u64 {
        let rate = u64::from(self.info.sample_rate);
        // Only lossless formats have a bit depth.
        if self.info.bit_depth.is_some() {
            return rate / 10;
        }
        // Lossy encoders pad their output by up to a few thousand samples, however short it is, and
        // a trimmed MP3 loses its first few frames.
        (self.info.samples / 100).min(rate).max(16_384)
    }

    /// Opens the file afresh with a length that has been measured, since FFmpeg can't rewind every
    /// format.
    fn restart(&mut self, samples: u64) -> Result<(), DecodeError> {
        *self = Self::open_unmeasured(&self.path, self.info.stream, self.channel)?;
        self.info.samples = samples;
        self.length = Length::Stream;
        Ok(())
    }

    /// Opens a file, leaving `info.samples` at 0 if its length isn't known for certain.
    fn open_unmeasured(path: &Path, stream: usize, channel: usize) -> Result<Self, DecodeError> {
        // FFmpeg's own errors don't tell a file that can't be opened from one that makes no sense.
        let is_truncated = is_truncated_wav(&mut File::open(path)?)?;
        // Without a protocol, FFmpeg would take the start of "a:b.wav" for one.
        let url = format!("file:{}", path.to_str().ok_or(DecodeError::UnsupportedPath)?);
        let mut input = ffmpeg::format::input(&url)?;

        let is_audio = |s: &Stream| s.parameters().medium() == Type::Audio;
        let streams = input.streams().filter(is_audio).count();
        if streams == 0 {
            return Err(DecodeError::NoAudio);
        }
        let selected = input.streams().filter(is_audio).nth(stream);
        let selected = selected.ok_or(DecodeError::NoSuchStream { streams })?;
        let stream_index = selected.index();
        let time_base = selected.time_base();
        let parameters = selected.parameters();
        // SAFETY: the pointer is valid while `parameters` is, and this is a plain field.
        if unsafe { (*parameters.as_ptr()).codec_tag } == u32::from_le_bytes(*b"drms") {
            return Err(DecodeError::Protected);
        }

        let codec = decoder::find(parameters.id()).ok_or(DecodeError::NoDecoder)?;
        let mut info = StreamInfo::new(&codec, &parameters, stream, streams)?;
        if channel >= info.channels {
            return Err(DecodeError::NoSuchChannel { channels: info.channels });
        }
        let (samples, length, start) = stated_length(&input, &selected, info.sample_rate);
        info.samples = samples;

        let context = Context::from_parameters(parameters)?;
        let mut decoder = context.decoder();
        // Lets the decoder say when each frame belongs, which shows where audio is missing.
        decoder.set_packet_time_base(time_base);
        let decoder = decoder.audio()?;

        discard_other_streams(&mut input, stream_index);
        Ok(Self {
            path: path.to_owned(),
            input,
            decoder,
            frame: frame::Audio::empty(),
            stream_index,
            channel,
            draining: false,
            silence: 0,
            has_frame: false,
            info,
            length,
            has_restarted: false,
            start,
            time_base,
            decoded: 0,
            position: 0,
            format: None,
            flaw: is_truncated.then_some(Flaw::Damaged),
        })
    }

    /// Finds the length in samples and in bytes from what each packet says of itself, without
    /// decoding. That is quick, and right for the raw streams whose length FFmpeg guesses, but not
    /// for every format.
    fn add_up_packets(&mut self, cancel: &AtomicBool) -> Result<(u64, u64), DecodeError> {
        let (mut length, mut bytes) = (0, 0);
        while let Some(packet) = self.read_packet()? {
            check(cancel)?;
            length += packet.duration().max(0);
            bytes += packet.size() as u64;
        }
        Ok((to_samples(length, self.time_base, self.info.sample_rate), bytes))
    }

    /// Finds the length by decoding everything.
    fn count_samples(&mut self, cancel: &AtomicBool) -> Result<u64, DecodeError> {
        let mut block = Vec::new();
        while self.next_block(&mut block)? {
            check(cancel)?;
        }
        Ok(self.position)
    }

    /// The stream's next packet, or `None` at the end or at damage that can't be read past.
    fn read_packet(&mut self) -> Result<Option<Packet>, DecodeError> {
        loop {
            let mut packet = Packet::empty();
            if packet.read(&mut self.input).is_err() {
                check_disk(&self.input)?;
                return Ok(None);
            }
            if packet.stream() == self.stream_index {
                return Ok(Some(packet));
            }
        }
    }

    /// How much audio is missing before the frame just decoded, going by its time.
    fn gap(&self) -> u64 {
        let StreamInfo { samples, sample_rate, .. } = self.info;
        // While the length is still being measured, there is no telling what a time is worth.
        if samples == 0 {
            return 0;
        }
        let Some(time) = self.frame.pts() else { return 0 };
        let expected = to_samples(time.saturating_sub(self.start), self.time_base, sample_rate);
        // A time past the end, or more than a day away, is a mistake in the file.
        if expected > samples {
            return 0;
        }
        let gap = expected.saturating_sub(self.position);
        let rate = u64::from(sample_rate);
        // Less than a quarter of a second is rounding or an encoder's padding.
        if (rate / 4..rate * 86_400).contains(&gap) { gap } else { 0 }
    }

    /// Puts the frame just decoded into `block`, which has to be empty.
    fn take_frame(&mut self, block: &mut Vec<f32>) -> Result<(), DecodeError> {
        samples::append_channel(&self.frame, self.channel, block)?;
        for sample in &mut *block {
            if !sample.is_finite() || sample.abs() > LOUDEST {
                *sample = 0.0;
                self.flaw = Some(Flaw::Damaged);
            }
        }
        let format = (self.frame.rate(), self.frame.channels());
        if *self.format.get_or_insert(format) != format {
            self.flaw.get_or_insert(Flaw::MixedFormats);
        }
        self.decoded += block.len() as u64;
        self.position += block.len() as u64;
        Ok(())
    }
}

impl SampleSource for AudioFile {
    type Error = DecodeError;

    fn next_block(&mut self, block: &mut Vec<f32>) -> Result<bool, DecodeError> {
        block.clear();
        loop {
            if self.silence > 0 {
                let count = self.silence.min(SILENT_BLOCK);
                block.resize(count as usize, 0.0);
                self.silence -= count;
                self.position += count;
                return Ok(true);
            }
            if std::mem::take(&mut self.has_frame) {
                self.take_frame(block)?;
                if !block.is_empty() {
                    return Ok(true);
                }
            }
            if self.decoder.receive_frame(&mut self.frame).is_ok() {
                self.has_frame = true;
                self.silence = self.gap();
                continue;
            }
            if self.draining {
                // A file that should have had sound but gave none isn't silent, it's broken.
                let broken = self.decoded == 0 && self.info.samples > 0;
                return if broken { Err(DecodeError::Damaged) } else { Ok(false) };
            }
            // Packets that can't be decoded are skipped.
            match self.read_packet()? {
                Some(packet) => drop(self.decoder.send_packet(&packet)),
                None => {
                    self.draining = true;
                    let _ = self.decoder.send_eof();
                }
            }
        }
    }
}

fn check(cancel: &AtomicBool) -> Result<(), DecodeError> {
    if cancel.load(Ordering::Relaxed) { Err(DecodeError::Cancelled) } else { Ok(()) }
}

/// Tells a failing disk from the end of the file. FFmpeg's own result can't, because some of its
/// formats report both in the same way.
fn check_disk(input: &Input) -> Result<(), DecodeError> {
    // SAFETY: the pointers are valid while `input` is, unless null, and this is a plain field.
    let error = unsafe { (*input.as_ptr()).pb.as_ref() }.map_or(0, |reader| reader.error);
    // FFmpeg's numbers for system errors are the system's own, made negative. Its others are much
    // lower than any of those.
    if (-1000..0).contains(&error) {
        return Err(DecodeError::Disk(io::Error::from_raw_os_error(-error).to_string()));
    }
    Ok(())
}

/// Unknown, negative and impossibly long times count as 0.
fn to_samples(time: i64, unit: Rational, sample_rate: u32) -> u64 {
    time.max(0).rescale(unit, (1, sample_rate as i32)).max(0) as u64
}

/// What the file says of its length: the number of samples, or 0 if that isn't known for certain,
/// what the number describes, and the time that counts as the beginning.
fn stated_length(input: &Input, stream: &Stream, sample_rate: u32) -> (u64, Length, i64) {
    let start = start_or_zero(stream.start_time());
    if is_length_guessed(input) {
        return (0, Length::Stream, start);
    }
    let samples = to_samples(stream.duration(), stream.time_base(), sample_rate);
    if samples > 0 {
        return (samples, Length::Stream, start);
    }

    let samples = to_samples(input.duration(), rescale::TIME_BASE, sample_rate);
    let length = if input.streams().count() == 1 { Length::File } else { Length::SharedFile };
    // SAFETY: the pointer is valid while `input` is, and this is a plain field.
    let start = start_or_zero(unsafe { (*input.as_ptr()).start_time });
    (samples, length, start.rescale(rescale::TIME_BASE, stream.time_base()))
}

/// A time of 0 if FFmpeg found none.
fn start_or_zero(time: i64) -> i64 {
    if time == AV_NOPTS_VALUE { 0 } else { time }
}

/// Whether FFmpeg only estimated the length from the bit rate, which can be wrong many times over.
fn is_length_guessed(input: &Input) -> bool {
    // SAFETY: the pointer is valid while `input` is, and this is a plain field.
    let method = unsafe { (*input.as_ptr()).duration_estimation_method };
    method == AVDurationEstimationMethod::AVFMT_DURATION_FROM_BITRATE
}

/// Whether a WAV is smaller than its header says. FFmpeg measures what is there without a word.
fn is_truncated_wav(file: &mut File) -> io::Result<bool> {
    let mut header = [0; 12];
    if let Err(error) = file.read_exact(&mut header) {
        return if error.kind() == io::ErrorKind::UnexpectedEof { Ok(false) } else { Err(error) };
    }
    let [b'R', b'I', b'F', b'F', a, b, c, d, b'W', b'A', b'V', b'E'] = header else {
        return Ok(false);
    };
    let claimed = u64::from(u32::from_le_bytes([a, b, c, d]));
    // Programs that don't know the length in advance write 0, or about 2 or 4 GB.
    let is_known = claimed > 0 && claimed < 0x7fff_0000;
    // The first 8 bytes don't count, but some programs include them.
    Ok(is_known && file.metadata()?.len() < claimed)
}

/// Saves reading a film's pictures only to throw them away.
fn discard_other_streams(input: &mut Input, stream_index: usize) {
    for mut stream in input.streams_mut() {
        if stream.index() != stream_index {
            // SAFETY: the pointer is valid while `stream` is, and FFmpeg expects callers to set
            // this field.
            unsafe {
                let stream: *mut AVStream = stream.as_mut_ptr();
                (*stream).discard = AVDiscard::AVDISCARD_ALL;
            }
        }
    }
}
