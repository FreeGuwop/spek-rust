use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Parser, ValueEnum};
use spek_core::{Grid, Palette, Range, Settings, Window, analyse};
use spek_decode::{AudioFile, DecodeError};

/// Draw an audio file's spectrogram
#[derive(Parser)]
#[command(name = "spek", version)]
struct Args {
    /// Audio file to analyse
    file: PathBuf,
    /// PNG to write; without it, only the file's details are printed
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Image width in pixels
    #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..=65_535))]
    width: u32,
    /// Samples per FFT; the image is half this plus one pixels high
    #[arg(long, default_value = "2048", value_parser = fft_sizes())]
    fft_size: u32,
    /// FFT window function
    #[arg(long, value_enum, default_value = "hann")]
    window: WindowArg,
    /// Colours to draw with
    #[arg(long, value_enum, default_value = "heat")]
    palette: PaletteArg,
    /// Quietest level shown, in dB
    #[arg(long, default_value_t = Range::default().low, allow_negative_numbers = true)]
    low: f32,
    /// Loudest level shown, in dB
    #[arg(long, default_value_t = Range::default().high, allow_negative_numbers = true)]
    high: f32,
    /// Audio stream, counting from 1
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    stream: u32,
    /// Channel, counting from 1
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    channel: u32,
}

fn fft_sizes() -> impl TypedValueParser<Value = u32> {
    PossibleValuesParser::new(["256", "512", "1024", "2048", "4096", "8192", "16384"])
        .map(|size| size.parse().expect("every possible value is a number"))
}

#[derive(Clone, Copy, ValueEnum)]
enum WindowArg {
    Hann,
    Hamming,
    BlackmanHarris,
}

#[derive(Clone, Copy, ValueEnum)]
enum PaletteArg {
    Rainbow,
    Heat,
    Greyscale,
}

fn main() -> ExitCode {
    match run(&Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("spek: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> Result<(), Box<dyn Error>> {
    let range = Range { low: args.low, high: args.high };
    let span = range.high - range.low;
    if !span.is_finite() || span <= 0.0 {
        return Err("--low must be a number below --high".into());
    }

    let (stream, channel) = (args.stream as usize - 1, args.channel as usize - 1);
    let cancel = AtomicBool::new(false);
    let mut file = AudioFile::open(&args.file, stream, channel, &cancel)?;
    let info = file.info().clone();
    // Not `println`, which panics if whatever the output goes to has closed.
    let _ = writeln!(io::stdout(), "{info} · Channel {} of {}", args.channel, info.channels);

    let Some(output) = &args.output else { return Ok(()) };
    if is_same_file(output, &args.file) {
        return Err("--output would replace the audio file".into());
    }
    let settings = Settings {
        fft_bits: args.fft_size.ilog2(),
        window: match args.window {
            WindowArg::Hann => Window::Hann,
            WindowArg::Hamming => Window::Hamming,
            WindowArg::BlackmanHarris => Window::BlackmanHarris,
        },
        columns: args.width as usize,
    };
    let palette = match args.palette {
        PaletteArg::Rainbow => Palette::Rainbow,
        PaletteArg::Heat => Palette::Heat,
        PaletteArg::Greyscale => Palette::Greyscale,
    };

    let grid = analyse_all(&mut file, &settings, &cancel)?;
    if let Some(flaw) = file.flaw() {
        eprintln!("spek: warning: {flaw}");
    }
    write_png(output, &grid, palette, range)
        .map_err(|error| format!("can't write {}: {error}", output.display()).into())
}

/// Analyses the file, again from the start if it turns out to be longer than it claims.
fn analyse_all(
    file: &mut AudioFile,
    settings: &Settings,
    cancel: &AtomicBool,
) -> Result<Grid, DecodeError> {
    loop {
        let mut grid = Grid::new(settings.bands(), settings.columns);
        let samples = file.info().samples;
        analyse(file, settings, samples, cancel, |column, levels| {
            grid.set_column(column, levels);
        })?;
        if !file.restart_if_longer()? {
            return Ok(grid);
        }
    }
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Writes the picture under another name first, so that a full disk doesn't cost an older one.
fn write_png(
    path: &Path,
    grid: &Grid,
    palette: Palette,
    range: Range,
) -> Result<(), Box<dyn Error>> {
    let mut unfinished = OsString::from(path);
    unfinished.push(".part");
    let file = File::create(&unfinished)?;
    let written = encode_png(file, grid, palette, range)
        .and_then(|()| fs::rename(&unfinished, path).map_err(Into::into));
    if written.is_err() {
        // The first error is the one worth reporting.
        let _ = fs::remove_file(&unfinished);
    }
    written
}

fn encode_png(
    file: File,
    grid: &Grid,
    palette: Palette,
    range: Range,
) -> Result<(), Box<dyn Error>> {
    let (width, height) = (grid.columns() as u32, grid.bands() as u32);
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&grid.to_rgb(palette, range))?;
    // Dropping the writer would hide a full disk.
    writer.finish()?;
    Ok(())
}
