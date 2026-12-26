use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread;

use crate::Window;
use crate::spectrum::{Spectrum, decibels};

/// Decoded blocks that may wait for analysis before the decoder pauses.
const QUEUED_BLOCKS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Samples per FFT, as a power of two.
    pub fft_bits: u32,
    pub window: Window,
    /// Columns to divide the whole file into.
    pub columns: usize,
}

impl Settings {
    pub const DEFAULT_FFT_BITS: u32 = 11;
    pub const MIN_FFT_BITS: u32 = 8;
    pub const MAX_FFT_BITS: u32 = 14;

    pub fn fft_size(&self) -> usize {
        1 << self.fft_bits
    }

    pub fn bands(&self) -> usize {
        self.fft_size() / 2 + 1
    }
}

/// Supplies one channel of audio, in order.
pub trait SampleSource {
    type Error;

    /// Replaces `block` with the next samples. Returns false at the end.
    fn next_block(&mut self, block: &mut Vec<f32>) -> Result<bool, Self::Error>;
}

/// Turns a stream of samples into columns of average levels.
///
/// Each column averages FFT blocks whose centres are spread evenly across it, at most half a block
/// apart. A window function fades out towards a block's edges, so this much overlap is what makes
/// every sample count. A short column gets a single block, centred on it.
struct Analyser {
    spectrum: Spectrum,
    columns: usize,
    total: u64,
    /// The last FFT block's worth of samples before `position`, then any new ones.
    history: Vec<f32>,
    position: u64,
    /// Where the audio really ended, once that is known.
    end: u64,
    column: usize,
    column_start: u64,
    ffts: u64,
    /// Power summed over the column's blocks so far.
    power: Vec<f32>,
}

impl Analyser {
    /// `total` is the expected number of samples in the file.
    fn new(settings: &Settings, total: u64) -> Self {
        let spectrum = Spectrum::new(settings.fft_size(), settings.window);
        Self {
            columns: settings.columns,
            total,
            history: vec![0.0; spectrum.size()],
            position: 0,
            end: u64::MAX,
            column: 0,
            column_start: 0,
            ffts: 0,
            power: vec![0.0; spectrum.bands()],
            spectrum,
        }
    }

    fn push(&mut self, samples: &[f32], emit: &mut impl FnMut(usize, &[f32])) {
        self.history.extend_from_slice(samples);
        let available = self.position + samples.len() as u64;
        while self.has_pending_column() {
            let Some(block_end) = self.next_block_end() else {
                self.finish_column(emit);
                continue;
            };
            if block_end > available {
                break;
            }
            let offset = (block_end - self.position) as usize;
            let block = &self.history[offset..offset + self.spectrum.size()];
            self.spectrum.add_power(block, &mut self.power);
            self.ffts += 1;
        }
        self.history.drain(..samples.len());
        self.position = available;
    }

    /// Emits the remaining columns that have any audio in them, as if silence followed. Later ones
    /// are left out.
    fn finish(&mut self, emit: &mut impl FnMut(usize, &[f32])) {
        self.end = self.position;
        // One block of silence completes every block with audio in it. There may be a great many
        // silent ones after those, if the file claims to be far longer than it is; they add nothing
        // to the average, so counting them is enough.
        self.push(&vec![0.0; self.spectrum.size()], emit);
        if self.has_pending_column() {
            self.ffts = self.blocks();
            self.finish_column(emit);
        }
    }

    /// Whether another column has any audio in it.
    fn has_pending_column(&self) -> bool {
        self.column < self.columns && self.column_start < self.end
    }

    /// Exact for every column, so nothing drifts however long the file is.
    fn column_end(&self) -> u64 {
        let end = u128::from(self.total) * (self.column as u128 + 1) / self.columns as u128;
        end as u64
    }

    fn column_length(&self) -> u64 {
        self.column_end() - self.column_start
    }

    /// How many FFT blocks the column averages.
    fn blocks(&self) -> u64 {
        self.column_length().div_ceil(self.spectrum.size() as u64 / 2).max(1)
    }

    /// Where the column's next FFT block ends, or `None` once the column is covered.
    fn next_block_end(&self) -> Option<u64> {
        let (block, blocks) = (self.ffts, self.blocks());
        // The product of two large numbers, if the file claims to be very long.
        let center = u128::from(2 * block + 1) * u128::from(self.column_length());
        let center = self.column_start + (center / u128::from(2 * blocks)) as u64;
        (block < blocks).then(|| center + self.spectrum.size() as u64 / 2)
    }

    fn finish_column(&mut self, emit: &mut impl FnMut(usize, &[f32])) {
        for power in &mut self.power {
            *power = decibels(*power / self.ffts as f32);
        }
        emit(self.column, &self.power);
        self.power.fill(0.0);
        self.ffts = 0;
        self.column_start = self.column_end();
        self.column += 1;
    }
}

/// Analyses a whole source, decoding on a second thread. Calls `emit` with each column in order.
///
/// `total` is how many samples to spread the columns over. If the source ends sooner, the columns
/// after its end are never emitted; if it goes on for longer, the rest isn't drawn.
///
/// Setting `cancel` stops both threads after the block in hand. That isn't an error: the result is
/// `Ok`, with columns missing.
pub fn analyse<S>(
    source: &mut S,
    settings: &Settings,
    total: u64,
    cancel: &AtomicBool,
    mut emit: impl FnMut(usize, &[f32]),
) -> Result<(), S::Error>
where
    S: SampleSource + Send,
    S::Error: Send,
{
    let cancelled = || cancel.load(Ordering::Relaxed);
    let (sender, receiver) = sync_channel(QUEUED_BLOCKS);
    thread::scope(|scope| {
        let decoder = scope.spawn(move || {
            let mut block = Vec::new();
            while !cancelled() && source.next_block(&mut block)? {
                if sender.send(std::mem::take(&mut block)).is_err() {
                    break;
                }
            }
            Ok(())
        });

        let mut analyser = Analyser::new(settings, total);
        for block in receiver {
            if cancelled() {
                break;
            }
            analyser.push(&block, &mut emit);
        }
        if !cancelled() {
            analyser.finish(&mut emit);
        }
        decoder.join().expect("decoder thread panicked")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Blocks {
        samples: Vec<f32>,
        position: usize,
        block: usize,
    }

    impl SampleSource for Blocks {
        type Error = std::convert::Infallible;

        fn next_block(&mut self, block: &mut Vec<f32>) -> Result<bool, Self::Error> {
            let end = (self.position + self.block).min(self.samples.len());
            block.clear();
            block.extend_from_slice(&self.samples[self.position..end]);
            self.position = end;
            Ok(!block.is_empty())
        }
    }

    fn settings(fft_bits: u32, columns: usize) -> Settings {
        Settings { fft_bits, window: Window::Hann, columns }
    }

    fn run(samples: &[f32], block: usize, settings: &Settings) -> Vec<Vec<f32>> {
        let mut source = Blocks { samples: samples.to_vec(), position: 0, block };
        let mut columns = Vec::new();
        analyse(
            &mut source,
            settings,
            samples.len() as u64,
            &AtomicBool::new(false),
            |i, levels| {
                assert_eq!(i, columns.len());
                columns.push(levels.to_vec());
            },
        )
        .unwrap();
        columns
    }

    fn noise(len: usize) -> Vec<f32> {
        let mut state = 1u32;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                state as f32 / u32::MAX as f32 - 0.5
            })
            .collect()
    }

    #[test]
    fn every_column_is_emitted() {
        for (len, columns) in [(4410, 7), (4410, 1000), (100_000, 3), (50, 200), (2048, 1)] {
            assert_eq!(run(&noise(len), 1152, &settings(8, columns)).len(), columns);
        }
    }

    #[test]
    fn block_size_does_not_change_the_result() {
        let samples = noise(30_000);
        for columns in [9, 400] {
            let whole = run(&samples, samples.len(), &settings(9, columns));
            for block in [1, 77, 512, 4096] {
                assert_eq!(run(&samples, block, &settings(9, columns)), whole);
            }
        }
    }

    /// A click anywhere must show, whatever fraction of an FFT block is left over in its column.
    #[test]
    fn no_sample_is_skipped() {
        let quiet = vec![0.0; 20_000];
        for columns in [15, 35, 50, 78, 79, 350] {
            for at in (0..quiet.len()).step_by(64) {
                let mut samples = quiet.clone();
                samples[at] = 1.0;
                let shown = run(&samples, 1152, &settings(8, columns));
                let loudest = shown.iter().flatten().copied().fold(f32::NEG_INFINITY, f32::max);
                // A click in the middle of a block is at -36 dB. Averaging with ten silent blocks
                // takes off 10 dB, and falling between two blocks up to 6 more.
                assert!(loudest > -54.0, "{loudest} dB for a click at {at}, {columns} columns");
            }
        }
    }

    #[test]
    fn sounds_are_drawn_where_they_happen_at_every_fft_size() {
        let (len, columns) = (441_000, 1600);
        for fft_bits in [8, 11, 14] {
            for at in [100_000, 222_222, 400_001] {
                let mut samples = vec![0.0; len];
                samples[at] = 1.0;
                let shown = run(&samples, 1152, &settings(fft_bits, columns));
                let loudness = |levels: &Vec<f32>| levels[10];
                let loudest = shown.iter().map(loudness).fold(f32::NEG_INFINITY, f32::max);
                // A long block sees the click from several columns; their middle is what counts.
                let near = |levels: &Vec<f32>| loudness(levels) > loudest - 3.0;
                let first = shown.iter().position(near).unwrap();
                let last = shown.iter().rposition(near).unwrap();
                let expected = at * columns / len;
                assert!(first.midpoint(last).abs_diff(expected) <= 1, "2^{fft_bits}, {at}");
            }
        }
    }

    #[test]
    fn a_silent_block_does_not_silence_its_column() {
        let mut samples = noise(256 * 14);
        samples[256 * 6..256 * 7].fill(0.0);
        let levels = &run(&samples, 1152, &settings(8, 1))[0];
        let full = &run(&noise(256 * 14), 1152, &settings(8, 1))[0];
        for (level, full) in levels.iter().zip(full).skip(1) {
            assert!((level - full).abs() < 3.0, "{level} instead of {full}");
        }
    }

    #[test]
    fn a_file_that_ends_early_leaves_the_rest_empty() {
        let mut source = Blocks { samples: noise(5000), position: 0, block: 1000 };
        let mut last = 0;
        analyse(&mut source, &settings(8, 100), 10_000, &AtomicBool::new(false), |i, _| last = i)
            .unwrap();
        assert_eq!(last, 49);
    }

    #[test]
    fn a_file_that_ends_early_is_drawn_as_if_silence_followed() {
        let mut samples = noise(5000);
        samples.resize(20_000, 0.0);
        let whole = run(&samples, 1000, &settings(8, 3));
        let mut source = Blocks { samples: noise(5000), position: 0, block: 1000 };
        let mut columns = Vec::new();
        analyse(&mut source, &settings(8, 3), 20_000, &AtomicBool::new(false), |_, levels| {
            columns.push(levels.to_vec());
        })
        .unwrap();
        assert_eq!(columns, whole[..1]);
    }

    /// Damaged files can claim any length. That must cost no time and overflow nothing.
    #[test]
    fn a_file_that_claims_to_be_enormous_finishes_at_once() {
        let samples = noise(5000);
        for total in [1 << 42, 1 << 62, u64::MAX] {
            let mut source = Blocks { samples: samples.clone(), position: 0, block: 1000 };
            let mut emitted = 0;
            let start = std::time::Instant::now();
            analyse(&mut source, &settings(11, 1000), total, &AtomicBool::new(false), |_, _| {
                emitted += 1;
            })
            .unwrap();
            assert_eq!(emitted, 1, "{total}");
            assert!(start.elapsed().as_secs() < 5, "{total}: {:?}", start.elapsed());
        }
    }

    /// Levels are averages, so how many FFT blocks a column needs mustn't show.
    #[test]
    fn a_full_scale_tone_is_zero_decibels_at_every_width() {
        let step = std::f32::consts::TAU / 16.0;
        let tone: Vec<_> = (0..20_000).map(|i| (step * (i % 16) as f32).sin()).collect();
        for columns in [3, 11, 401] {
            let level = run(&tone, 1152, &settings(8, columns))[columns / 2][256 / 16];
            assert!(level.abs() < 0.05, "{level} dB, {columns} columns");
        }
    }

    #[test]
    fn a_decoding_error_is_passed_on() {
        struct Broken;
        impl SampleSource for Broken {
            type Error = &'static str;

            fn next_block(&mut self, _block: &mut Vec<f32>) -> Result<bool, Self::Error> {
                Err("broken")
            }
        }
        let cancel = AtomicBool::new(false);
        assert_eq!(analyse(&mut Broken, &settings(8, 9), 5000, &cancel, |_, _| {}), Err("broken"));
    }

    /// The original Spek drew sounds late, by about 1% of the time since the start.
    #[test]
    fn long_files_do_not_drift() {
        const RATE: usize = 8000;
        let mut samples = vec![0.0; RATE * 600];
        for second in (50..600).step_by(50) {
            samples[second * RATE..][..RATE].copy_from_slice(&noise(RATE));
        }
        let columns = run(&samples, 1152, &settings(11, 600));
        for (second, levels) in columns.iter().enumerate() {
            // The columns either side of a burst hear a trace of it, 25 dB down.
            let loud = levels.iter().sum::<f32>() / levels.len() as f32 > -48.0;
            assert_eq!(loud, second > 0 && second % 50 == 0, "at {second} s");
        }
    }

    #[test]
    fn cancelling_stops_early() {
        let samples = noise(2_000_000);
        let mut source = Blocks { samples, position: 0, block: 1000 };
        let cancel = AtomicBool::new(false);
        let mut emitted = 0;
        analyse(&mut source, &settings(8, 1000), 2_000_000, &cancel, |_, _| {
            emitted += 1;
            cancel.store(true, Ordering::Relaxed);
        })
        .unwrap();
        assert!(emitted < 10, "{emitted}");
        assert!(source.position < 200_000, "{}", source.position);
    }
}
