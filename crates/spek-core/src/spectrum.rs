use std::f32::consts::TAU;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};

/// Converts power to dB. Silence is negative infinity.
pub fn decibels(power: f32) -> f32 {
    10.0 * power.log10()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Window {
    #[default]
    Hann,
    Hamming,
    BlackmanHarris,
}

impl Window {
    pub const ALL: [Window; 3] = [Window::Hann, Window::Hamming, Window::BlackmanHarris];

    pub fn name(self) -> &'static str {
        match self {
            Window::Hann => "Hann",
            Window::Hamming => "Hamming",
            Window::BlackmanHarris => "Blackman–Harris",
        }
    }

    fn coefficients(self, size: usize) -> Vec<f32> {
        let step = TAU / (size - 1) as f32;
        (0..size)
            .map(|i| {
                let cos = |harmonic: usize| (step * (harmonic * i) as f32).cos();
                match self {
                    Window::Hann => 0.5 * (1.0 - cos(1)),
                    Window::Hamming => 0.53836 - 0.46164 * cos(1),
                    Window::BlackmanHarris => {
                        0.35875 - 0.48829 * cos(1) + 0.14128 * cos(2) - 0.01168 * cos(3)
                    }
                }
            })
            .collect()
    }
}

/// Measures the level of each frequency in one block of samples.
pub struct Spectrum {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// Turns a band's power into the power of the sine behind it.
    scale: f32,
    input: Vec<f32>,
    output: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Spectrum {
    pub fn new(size: usize, window: Window) -> Self {
        Self::with_window(window.coefficients(size))
    }

    fn with_window(window: Vec<f32>) -> Self {
        let fft = RealFftPlanner::new().plan_fft_forward(window.len());
        // A window keeps only part of a sound, and half of what is left goes to the negative
        // frequencies that a real FFT leaves out.
        let kept = window.iter().sum::<f32>() / 2.0;
        Self {
            scale: 1.0 / (kept * kept),
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
        }
    }

    pub fn size(&self) -> usize {
        self.window.len()
    }

    /// Frequency bands per block, from 0 Hz up to and including half the sample rate.
    pub fn bands(&self) -> usize {
        self.output.len()
    }

    /// Adds each band's power to `sums`. A sine at full scale is 1, whatever the window, if its
    /// frequency is at the centre of a band. Between two bands it's up to 2 dB less.
    pub fn add_power(&mut self, samples: &[f32], sums: &mut [f32]) {
        for ((input, sample), weight) in self.input.iter_mut().zip(samples).zip(&self.window) {
            *input = sample * weight;
        }
        self.fft
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch)
            .expect("buffers come from the plan");
        // The first and last bands have no negative twin, so nothing is missing from them.
        let last = self.output.len() - 1;
        for (band, (sum, value)) in sums.iter_mut().zip(&self.output).enumerate() {
            let scale = if band == 0 || band == last { self.scale / 4.0 } else { self.scale };
            *sum += value.norm_sqr() * scale;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(samples: &[f32]) -> Vec<f32> {
        levels_through(vec![1.0; samples.len()], samples)
    }

    fn levels_through(window: Vec<f32>, samples: &[f32]) -> Vec<f32> {
        let mut spectrum = Spectrum::with_window(window);
        let mut power = vec![0.0; spectrum.bands()];
        spectrum.add_power(samples, &mut power);
        power.into_iter().map(decibels).collect()
    }

    fn sizes() -> impl Iterator<Item = usize> {
        (4..=15).map(|bits| 1 << bits)
    }

    #[test]
    fn silence_is_negative_infinity() {
        for size in sizes() {
            let levels = levels(&vec![0.0; size]);
            assert_eq!(levels.len(), size / 2 + 1);
            assert!(levels.iter().all(|&level| level == f32::NEG_INFINITY));
        }
    }

    #[test]
    fn constant_input_is_full_scale_at_zero_hertz() {
        for size in sizes() {
            let levels = levels(&vec![1.0; size]);
            assert!(levels[0].abs() < 1e-3);
            assert!(levels[1..].iter().all(|&level| level < -143.0));
        }
    }

    #[test]
    fn top_band_is_measured() {
        for size in sizes() {
            let samples: Vec<_> = (0..size).map(|i| if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
            assert!(levels(&samples)[size / 2].abs() < 1e-3);
        }
    }

    #[test]
    fn sine_lands_in_its_own_band() {
        for size in sizes() {
            for band in (0..).map(|bit| 1 << bit).take_while(|&band| band < size / 2) {
                let step = band as f64 * std::f64::consts::TAU / size as f64;
                let samples: Vec<_> = (0..size).map(|i| (step * i as f64).sin() as f32).collect();
                let levels = levels(&samples);
                assert!(levels[band].abs() < 0.01, "{}", levels[band]);
                let leak = (0..levels.len()).filter(|&i| i != band).map(|i| levels[i]);
                assert!(leak.fold(f32::NEG_INFINITY, f32::max) < -134.0);
            }
        }
    }

    #[test]
    fn a_full_scale_sine_is_zero_decibels_through_every_window() {
        for window in Window::ALL {
            for (size, band) in [(256, 20), (2048, 100), (16384, 5000)] {
                let step = band as f64 * std::f64::consts::TAU / size as f64;
                let samples: Vec<_> = (0..size).map(|i| (step * i as f64).sin() as f32).collect();
                let levels = levels_through(window.coefficients(size), &samples);
                assert!(levels[band].abs() < 0.05, "{window:?}, {size}: {}", levels[band]);
                assert_eq!(levels.iter().copied().fold(f32::NEG_INFINITY, f32::max), levels[band]);
            }
        }
    }

    #[test]
    fn windows_are_symmetric_and_peak_in_the_middle() {
        for window in Window::ALL {
            let w = window.coefficients(2048);
            for i in 0..1024 {
                assert!((w[i] - w[2047 - i]).abs() < 1e-3, "{window:?} at {i}");
            }
            assert!((w[1023] - 1.0).abs() < 1e-3);
        }
        // How far each falls at the edges is what tells them apart.
        let edges = Window::ALL.map(|window| window.coefficients(2048)[0]);
        for (edge, expected) in edges.into_iter().zip([0.0, 0.07672, 0.00006]) {
            assert!((edge - expected).abs() < 1e-6, "{edge} instead of {expected}");
        }
    }
}
