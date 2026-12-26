//! What the window shows and how commands change it. Knows nothing about AppKit.

use std::path::{Path, PathBuf};

use spek_core::{Palette, Range, Settings, Window};
use spek_decode::{DecodeError, Flaw, StreamInfo};

use crate::ruler;
use crate::session::{Failure, Outcome, Request, Session};

const QUIETEST: f32 = -140.0;
const LOUDEST: f32 = 0.0;
/// The two ends of the range stay this far apart, or there would be hardly a picture left.
const NARROWEST: f32 = 20.0;

/// How a file is analysed and coloured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub fft_bits: u32,
    pub window: Window,
    pub palette: Palette,
    pub range: Range,
}

impl Default for View {
    fn default() -> Self {
        Self {
            fft_bits: Settings::DEFAULT_FFT_BITS,
            window: Window::default(),
            palette: Palette::default(),
            range: Range::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Palette,
    FftSize,
    Window,
    Channel,
    Stream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Picks one option by position.
    Pick(Choice, usize),
    /// Moves to the next (1) or previous (-1) option.
    Step(Choice, i32),
    /// Moves the loudest level shown, in dB.
    Loudest(i32),
    /// Moves the quietest level shown, in dB.
    Quietest(i32),
    ResetRange,
}

/// What a command requires afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Nothing,
    Recolor,
    Reanalyse,
}

/// Everything that commands can change.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Selection {
    view: View,
    stream: usize,
    channel: usize,
}

impl Selection {
    /// The part that needs a new analysis when it changes. Anything added to a selection has to be
    /// sorted into this or left out by name.
    fn analysed(self) -> impl PartialEq {
        let Self { view, stream, channel } = self;
        let View { fft_bits, window, palette: _, range: _ } = view;
        (fft_bits, window, stream, channel)
    }
}

/// What to say instead of showing a picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// The name of an SF Symbol.
    pub symbol: &'static str,
    pub title: &'static str,
    pub detail: String,
}

/// What an analysis has reported since the last look.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct News {
    /// The file's details, and so its menus, are different.
    pub details: bool,
    /// The file's first picture is complete, or it can't have one.
    pub opened: bool,
    /// Nothing more will come.
    pub finished: bool,
    /// Something to mention without replacing the picture.
    pub notice: Option<String>,
}

/// An analysis with the settings it was started with.
struct Analysis {
    session: Session,
    selection: Selection,
}

impl Analysis {
    fn is_complete(&self) -> bool {
        matches!(self.session.progress().outcome, Some(Outcome::Complete(_)))
    }
}

#[derive(Default)]
pub struct Model {
    path: Option<PathBuf>,
    selection: Selection,
    info: Option<StreamInfo>,
    /// Why there is no picture of the open file.
    failure: Option<Failure>,
    /// What's wrong with the audio in the last complete analysis.
    flaw: Option<Flaw>,
    /// Whether [`News::opened`] has been given for a picture of this file.
    opened: bool,
    current: Option<Analysis>,
    /// The last complete analysis, to go back to if the current one fails.
    fallback: Option<Analysis>,
}

impl Model {
    pub fn open(&mut self, path: PathBuf) {
        *self = Self {
            path: Some(path),
            selection: Selection { view: self.selection.view, stream: 0, channel: 0 },
            ..Self::default()
        };
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn name(&self) -> String {
        let name = self.path().and_then(Path::file_name);
        name.unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn view(&self) -> View {
        self.selection.view
    }

    pub fn set_view(&mut self, view: View) {
        self.selection.view = view;
    }

    /// Details of the open file, once known.
    pub fn info(&self) -> Option<&StreamInfo> {
        self.info.as_ref()
    }

    pub fn session(&self) -> Option<&Session> {
        self.current.as_ref().map(|analysis| &analysis.session)
    }

    pub fn is_busy(&self) -> bool {
        self.session().is_some_and(|session| !session.is_finished())
    }

    /// Whether the open file has a complete picture, though a newer one may be on its way.
    pub fn has_picture(&self) -> bool {
        self.fallback.is_some() || self.current.as_ref().is_some_and(Analysis::is_complete)
    }

    /// Starts analysing the open file from scratch, replacing any analysis in progress.
    pub fn analyse(&mut self, columns: usize) {
        if columns == 0 {
            return;
        }
        let Some(path) = self.path.clone() else { return };
        if let Some(complete) = self.current.take_if(|analysis| analysis.is_complete()) {
            self.fallback = Some(complete);
        }
        let Selection { view, stream, channel } = self.selection;
        let settings = Settings { fft_bits: view.fft_bits, window: view.window, columns };
        self.current = Some(Analysis {
            session: Session::start(Request { path, stream, channel, settings }),
            selection: self.selection,
        });
    }

    /// Takes in what the analysis has found so far.
    pub fn collect(&mut self) -> News {
        let Some(analysis) = &self.current else {
            return News { finished: true, ..News::default() };
        };
        let progress = analysis.session.progress();
        let (info, outcome) = (progress.info.clone(), progress.outcome.clone());
        drop(progress);

        let mut news = News { finished: outcome.is_some(), ..News::default() };
        // Until the details arrive, the ones from the last analysis still apply.
        if info.is_some() && info != self.info {
            self.info = info;
            news.details = true;
        }
        match outcome {
            None => return news,
            Some(Outcome::Complete(flaw)) => {
                (self.fallback, self.failure) = (None, None);
                if self.flaw != flaw {
                    self.flaw = flaw;
                    news.notice = flaw.map(|flaw| flaw.to_string());
                }
            }
            Some(Outcome::Failed(failure)) => {
                news.details = true;
                let Some(fallback) = self.fallback.take() else {
                    news.opened = true;
                    self.failure = Some(failure);
                    return news;
                };
                // The file may have gone, or the stream just chosen can't be decoded. What was
                // shown before is still worth showing.
                news.notice = Some(describe_failure(&failure).0.to_owned());
                self.go_back(fallback);
            }
        }
        // Either way there is a picture now.
        news.opened = !std::mem::replace(&mut self.opened, true);
        news
    }

    /// Returns to an earlier analysis, keeping the colours chosen since.
    fn go_back(&mut self, fallback: Analysis) {
        let View { palette, range, .. } = self.selection.view;
        self.selection = fallback.selection;
        (self.selection.view.palette, self.selection.view.range) = (palette, range);
        self.info = fallback.session.progress().info.clone();
        if let Some(Outcome::Complete(flaw)) = fallback.session.progress().outcome {
            self.flaw = flaw;
        }
        self.current = Some(fallback);
    }

    /// How many channels the chosen stream has, or 0 until its details arrive.
    fn channels(&self) -> usize {
        let info = self.info.as_ref().filter(|info| info.stream == self.selection.stream);
        info.map_or(0, |info| info.channels)
    }

    fn streams(&self) -> usize {
        self.info.as_ref().map_or(0, |info| info.streams)
    }

    /// The options for a choice. Channels and streams depend on the file.
    pub fn options(&self, choice: Choice) -> Vec<String> {
        let numbered = |name: &str, count| (1..=count).map(|i| format!("{name} {i}")).collect();
        match choice {
            Choice::Palette => Palette::ALL.map(|p| p.name().to_owned()).to_vec(),
            Choice::FftSize => (Settings::MIN_FFT_BITS..=Settings::MAX_FFT_BITS)
                .map(|bits| {
                    let hint = match bits {
                        Settings::MIN_FFT_BITS => " – sharpest timing",
                        Settings::DEFAULT_FFT_BITS => " – balanced",
                        Settings::MAX_FFT_BITS => " – finest pitch",
                        _ => "",
                    };
                    format!("{}{hint}", 1 << bits)
                })
                .collect(),
            Choice::Window => Window::ALL.map(|w| w.name().to_owned()).to_vec(),
            Choice::Channel => match self.channels() {
                2 => vec!["Left".to_owned(), "Right".to_owned()],
                count => numbered("Channel", count),
            },
            Choice::Stream => numbered("Stream", self.streams()),
        }
    }

    pub fn selected(&self, choice: Choice) -> usize {
        let position = |found: Option<usize>| found.unwrap_or(0);
        let Selection { view, stream, channel } = self.selection;
        match choice {
            Choice::Palette => position(Palette::ALL.iter().position(|&p| p == view.palette)),
            Choice::FftSize => (view.fft_bits - Settings::MIN_FFT_BITS) as usize,
            Choice::Window => position(Window::ALL.iter().position(|&w| w == view.window)),
            Choice::Channel => channel,
            Choice::Stream => stream,
        }
    }

    pub fn apply(&mut self, command: Command) -> Effect {
        let after = self.after(command);
        let before = std::mem::replace(&mut self.selection, after);
        if before.analysed() != after.analysed() {
            Effect::Reanalyse
        } else if before != after {
            Effect::Recolor
        } else {
            Effect::Nothing
        }
    }

    pub fn would_change(&self, command: Command) -> bool {
        self.after(command) != self.selection
    }

    /// The selection as a command would leave it.
    fn after(&self, command: Command) -> Selection {
        let mut after = self.selection;
        let range = &mut after.view.range;
        match command {
            Command::Pick(choice, option) => self.pick(&mut after, choice, option),
            Command::Step(choice, step) => {
                let count = self.options(choice).len() as i32;
                if count > 0 {
                    let option = self.selected(choice) as i32 + step;
                    // Sizes stop at the ends; everything else goes round.
                    let option = match choice {
                        Choice::FftSize => option.clamp(0, count - 1),
                        _ => option.rem_euclid(count),
                    };
                    self.pick(&mut after, choice, option as usize);
                }
            }
            Command::Loudest(step) => {
                range.high = (range.high + step as f32).clamp(range.low + NARROWEST, LOUDEST);
            }
            Command::Quietest(step) => {
                range.low = (range.low + step as f32).clamp(QUIETEST, range.high - NARROWEST);
            }
            Command::ResetRange => *range = Range::default(),
        }
        after
    }

    fn pick(&self, selection: &mut Selection, choice: Choice, option: usize) {
        if option >= self.options(choice).len() || option == self.selected(choice) {
            return;
        }
        match choice {
            Choice::Palette => selection.view.palette = Palette::ALL[option],
            Choice::FftSize => selection.view.fft_bits = Settings::MIN_FFT_BITS + option as u32,
            Choice::Window => selection.view.window = Window::ALL[option],
            Choice::Channel => selection.channel = option,
            // Another stream may have fewer channels.
            Choice::Stream => (selection.stream, selection.channel) = (option, 0),
        }
    }

    /// Says where a command's setting now stands.
    pub fn setting(&self, command: Command) -> String {
        let view = self.selection.view;
        let choice = match command {
            Command::Pick(choice, _) | Command::Step(choice, _) => choice,
            Command::Loudest(_) | Command::Quietest(_) | Command::ResetRange => {
                let (low, high) = (view.range.low as i32, view.range.high as i32);
                return format!("Levels {} to {}", ruler::signed(low), ruler::level(high));
            }
        };
        match choice {
            Choice::Palette => format!("{} palette", view.palette.name()),
            Choice::FftSize => {
                let end = match view.fft_bits {
                    Settings::MIN_FFT_BITS => " (smallest)",
                    Settings::MAX_FFT_BITS => " (largest)",
                    _ => "",
                };
                format!("FFT size {}{end}", 1 << view.fft_bits)
            }
            Choice::Window => format!("{} window", view.window.name()),
            Choice::Channel => self.describe_channel(),
            Choice::Stream => self.describe_stream(),
        }
    }

    fn describe_channel(&self) -> String {
        match (self.channels(), self.selection.channel) {
            (0, channel) => format!("Channel {}", channel + 1),
            (2, 0) => "Left channel".to_owned(),
            (2, _) => "Right channel".to_owned(),
            (channels, channel) => format!("Channel {} of {channels}", channel + 1),
        }
    }

    fn describe_stream(&self) -> String {
        format!("Stream {} of {}", self.selection.stream + 1, self.streams())
    }

    /// The stream and channel shown, where the file has more than one.
    fn parts(&self) -> Vec<String> {
        let Some(info) = &self.info else { return Vec::new() };
        let stream = (info.streams > 1).then(|| self.describe_stream());
        let channel = (info.channels > 1).then(|| self.describe_channel());
        stream.into_iter().chain(channel).collect()
    }

    /// What is shown and its format in one line, or an empty string while that's unknown.
    pub fn description(&self) -> String {
        let Some(info) = &self.info else { return String::new() };
        // First, because the end is what a narrow window hides.
        let warning = self.flaw.map(|flaw| flaw.to_string());
        let parts = warning.into_iter().chain(self.parts()).chain([info.to_string()]);
        parts.collect::<Vec<_>>().join(" · ")
    }

    /// The description with the settings that shape the picture, for saved images.
    pub fn full_description(&self) -> String {
        let view = self.selection.view;
        let (size, window) = (1 << view.fft_bits, view.window.name());
        format!("{} · FFT {size}, {window}", self.description())
    }

    /// A name for a saved image, without its extension.
    pub fn image_name(&self) -> String {
        let stem = self.path().and_then(Path::file_stem).unwrap_or_default().to_string_lossy();
        let parts = self.parts().into_iter().map(|part| part.to_lowercase());
        [stem.into_owned()].into_iter().chain(parts).collect::<Vec<_>>().join(" – ")
    }

    pub fn message(&self) -> Option<Message> {
        if self.path.is_none() {
            return Some(Message {
                symbol: "waveform",
                title: "Drop an audio file here",
                detail: String::new(),
            });
        }
        let (title, explanation) = describe_failure(self.failure.as_ref()?);
        let name = self.name();
        let detail = if explanation.is_empty() { name } else { format!("{name} {explanation}") };
        Some(Message { symbol: "exclamationmark.triangle", title, detail })
    }

    /// What the window shows, in words, for VoiceOver.
    pub fn spoken(&self) -> String {
        if let Some(Message { title, detail, .. }) = self.message() {
            return if detail.is_empty() { title.to_owned() } else { format!("{title}. {detail}") };
        }
        let mut parts = vec![format!("Spectrogram of {}", self.name())];
        parts.extend(self.parts().into_iter().map(|part| part.to_lowercase()));
        if let Some(info) = &self.info {
            let highest = f64::from(info.sample_rate) / 2000.0;
            parts.push(ruler::spoken_time(info.seconds()));
            parts.push(format!("0 to {highest} kilohertz"));
        }
        parts.extend(self.flaw.map(|flaw| flaw.to_string().to_lowercase()));
        parts.join(", ")
    }
}

/// A title for a failure, and what to say after the file's name.
fn describe_failure(failure: &Failure) -> (&'static str, &'static str) {
    use DecodeError as E;
    let Failure::Decode(error) = failure else {
        return ("Something went wrong while reading this file", "");
    };
    match error {
        E::NotFound => ("This file has been moved or deleted", ""),
        E::PermissionDenied => ("You don’t have permission to open this file", ""),
        E::Disk(_) => ("The disk this file is on can’t be read", ""),
        E::Unreadable(_) | E::Damaged => {
            ("This file can’t be read", "may be damaged or not an audio file")
        }
        E::NoAudio => ("There’s no audio in this file", ""),
        E::Empty => ("The audio in this file is empty or damaged", ""),
        E::Protected => ("This file is copy-protected", ""),
        E::NoSuchStream { .. } | E::NoSuchChannel { .. } => {
            ("This file has changed since it was opened", "")
        }
        E::NoDecoder => ("Spek doesn’t know this audio format", ""),
        E::UnsupportedPath => ("Spek can’t open a file with this name", ""),
        E::Cancelled => ("Cancelled", ""),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::{Folder, finish, sample, sound};

    fn model(channels: usize) -> Model {
        let mut model = Model::default();
        model.open("/music/song.flac".into());
        model.info = Some(StreamInfo {
            codec: "FLAC".into(),
            sample_rate: 48_000,
            bit_rate: None,
            bit_depth: Some(24),
            stream: 0,
            streams: 1,
            channels,
            samples: 48_000 * 61,
        });
        model
    }

    fn wait(model: &mut Model) -> News {
        finish(model);
        model.collect()
    }

    #[test]
    fn only_analysis_settings_read_the_file_again() {
        let mut model = model(2);
        assert_eq!(model.apply(Command::Step(Choice::Palette, 1)), Effect::Recolor);
        assert_eq!(model.apply(Command::Loudest(-10)), Effect::Recolor);
        assert_eq!(model.apply(Command::Step(Choice::Window, 1)), Effect::Reanalyse);
        assert_eq!(model.apply(Command::Pick(Choice::FftSize, 0)), Effect::Reanalyse);
        assert_eq!(model.apply(Command::Pick(Choice::FftSize, 0)), Effect::Nothing);
        assert_eq!(model.apply(Command::Pick(Choice::Channel, 1)), Effect::Reanalyse);
        assert_eq!(model.apply(Command::Pick(Choice::Channel, 2)), Effect::Nothing);
    }

    #[test]
    fn steps_go_round_except_sizes() {
        let mut model = model(2);
        model.apply(Command::Step(Choice::Palette, -2));
        assert_eq!(model.view().palette, Palette::Greyscale);
        model.apply(Command::Step(Choice::Channel, 3));
        assert_eq!(model.options(Choice::Channel)[model.selected(Choice::Channel)], "Right");
        assert_eq!(model.setting(Command::Step(Choice::Channel, 3)), "Right channel");
        model.apply(Command::Step(Choice::FftSize, 100));
        assert_eq!(model.view().fft_bits, Settings::MAX_FFT_BITS);
        assert!(!model.would_change(Command::Step(Choice::FftSize, 1)));
        assert_eq!(model.setting(Command::Step(Choice::FftSize, 1)), "FFT size 16384 (largest)");
        // Nothing to step through without a file.
        assert!(!Model::default().would_change(Command::Step(Choice::Channel, 1)));
    }

    #[test]
    fn another_stream_starts_at_its_first_channel() {
        let mut model = model(2);
        model.info.as_mut().unwrap().streams = 2;
        assert_eq!(model.apply(Command::Pick(Choice::Stream, 1)), Effect::Reanalyse);
        model.apply(Command::Pick(Choice::Channel, 1));
        model.apply(Command::Pick(Choice::Stream, 0));
        assert_eq!((model.selected(Choice::Stream), model.selected(Choice::Channel)), (0, 0));
    }

    #[test]
    fn range_never_closes_or_leaves_its_limits() {
        let mut model = model(1);
        assert!(!model.would_change(Command::ResetRange));
        model.apply(Command::Loudest(500));
        assert_eq!(model.view().range.high, LOUDEST);
        model.apply(Command::Quietest(-500));
        assert_eq!(model.view().range.low, QUIETEST);
        model.apply(Command::Loudest(-500));
        assert_eq!(model.view().range, Range { low: -140.0, high: -120.0 });
        assert_eq!(model.setting(Command::Loudest(-5)), "Levels −140 to −120 dB");
        model.apply(Command::Loudest(500));
        model.apply(Command::Quietest(500));
        assert_eq!(model.view().range, Range { low: -20.0, high: 0.0 });
        assert_eq!(model.apply(Command::ResetRange), Effect::Recolor);
        assert_eq!(model.view().range, Range::default());
    }

    #[test]
    fn descriptions_mention_only_what_there_is_a_choice_of() {
        let (mono, stereo, mut surround) = (model(1), model(2), model(6));
        assert_eq!(mono.description(), "FLAC · 24-bit · 48 kHz");
        assert_eq!(mono.image_name(), "song");
        assert_eq!(stereo.description(), "Left channel · FLAC · 24-bit · 48 kHz");
        assert_eq!(stereo.image_name(), "song – left channel");
        surround.info.as_mut().unwrap().streams = 2;
        surround.flaw = Some(Flaw::Damaged);
        assert_eq!(
            surround.full_description(),
            "Damaged or incomplete file · Stream 1 of 2 · Channel 1 of 6 · FLAC · 24-bit · 48 kHz · FFT 2048, Hann"
        );
        assert_eq!(
            stereo.spoken(),
            "Spectrogram of song.flac, left channel, 1 minute 1 second, 0 to 24 kilohertz"
        );
        assert_eq!(Model::default().spoken(), "Drop an audio file here");
    }

    #[test]
    fn a_file_that_cannot_be_opened_gets_a_message() {
        let mut model = Model::default();
        model.open("/nowhere/missing.flac".into());
        model.analyse(100);
        let news = wait(&mut model);
        assert_eq!(news, News { details: true, opened: true, finished: true, notice: None });
        assert!(!model.has_picture());
        assert_eq!(model.spoken(), "This file has been moved or deleted. missing.flac");
        // Nor does trying again make the failure a picture to go back to.
        model.analyse(100);
        assert!(!model.has_picture());
    }

    #[test]
    fn a_flawed_file_is_shown_with_one_warning() {
        let folder = Folder::new("flawed");
        let mut model = Model::default();
        model.open(folder.write("half.au", &sound(&[1; 8000], 16_000)));
        model.analyse(100);
        assert_eq!(wait(&mut model).notice.as_deref(), Some("Damaged or incomplete file"));
        assert_eq!(model.description(), "Damaged or incomplete file · PCM · 16-bit · 8 kHz");
        model.analyse(110);
        assert_eq!(wait(&mut model).notice, None);

        // Going back to a picture that nobody saw finish brings back what was wrong with it.
        model.open(folder.path("half.au"));
        model.analyse(100);
        finish(&model);
        fs::remove_file(folder.path("half.au")).unwrap();
        model.analyse(120);
        wait(&mut model);
        assert_eq!(model.flaw, Some(Flaw::Damaged));
        // The next file starts with a clean slate.
        model.open(sample());
        assert_eq!(model.flaw, None);
    }

    #[test]
    fn a_file_that_turns_up_later_is_shown() {
        let folder = Folder::new("late");
        let late = folder.path("late.wav");
        let mut model = Model::default();
        model.open(late.clone());
        model.analyse(100);
        assert!(wait(&mut model).finished && model.message().is_some());

        fs::copy(sample(), late).unwrap();
        model.apply(Command::Step(Choice::Window, 1));
        model.analyse(100);
        assert!(wait(&mut model).opened && model.has_picture());
        assert_eq!(model.message(), None);
    }

    /// While a menu is open or a window is being resized, nothing looks at the news.
    #[test]
    fn a_picture_that_nobody_saw_finish_still_counts_as_opened() {
        let mut model = Model::default();
        model.open(sample());
        model.analyse(100);
        finish(&model);
        model.analyse(110);
        assert!(wait(&mut model).opened);
    }

    #[test]
    fn channels_wait_for_the_details_of_a_new_stream() {
        let mut model = model(6);
        model.info.as_mut().unwrap().streams = 2;
        model.apply(Command::Step(Choice::Stream, 1));
        // Six is how many the old stream had.
        assert!(model.options(Choice::Channel).is_empty());
        assert!(!model.would_change(Command::Step(Choice::Channel, -1)));
        let info = model.info.as_mut().unwrap();
        (info.stream, info.channels) = (1, 2);
        model.apply(Command::Step(Choice::Channel, -1));
        assert_eq!(model.setting(Command::Step(Choice::Channel, -1)), "Right channel");
    }

    #[test]
    fn a_picture_outlives_its_file() {
        let folder = Folder::new("gone");
        let copy = folder.path("copy.wav");
        fs::copy(sample(), &copy).unwrap();
        let mut model = Model::default();
        model.open(copy.clone());
        model.analyse(100);
        assert!(!model.has_picture());
        assert!(wait(&mut model).opened);
        assert!(model.has_picture());

        // Another picture of the same file replaces the first.
        model.analyse(110);
        assert!(!wait(&mut model).opened);
        assert!(model.fallback.is_none());

        fs::remove_file(copy).unwrap();
        model.apply(Command::Step(Choice::Channel, 1));
        model.analyse(120);
        model.apply(Command::Pick(Choice::Palette, 2));
        assert!(model.has_picture());
        let news = wait(&mut model);
        assert_eq!(news.notice.as_deref(), Some("This file has been moved or deleted"));
        // Back to the channel that the picture shows, but in the new colours.
        assert_eq!(model.selected(Choice::Channel), 0);
        assert_eq!(model.view().palette, Palette::Greyscale);
        assert!(model.has_picture() && model.message().is_none());
        assert_eq!(model.session().unwrap().columns, 110);
    }
}
