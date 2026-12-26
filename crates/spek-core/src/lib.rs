//! Spectrogram analysis with no user interface and no decoder: samples in, columns of dB values out.

mod analysis;
mod grid;
mod palette;
mod spectrum;

pub use analysis::{SampleSource, Settings, analyse};
pub use grid::{Grid, Range};
pub use palette::{ColorTable, Palette};
pub use spectrum::Window;
