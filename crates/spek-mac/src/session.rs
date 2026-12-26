//! Runs one analysis on its own thread, so the interface never waits for a file.

use std::ops::Deref;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use spek_core::{Grid, Settings, analyse};
use spek_decode::{AudioFile, DecodeError, Flaw, StreamInfo};

pub struct Request {
    pub path: PathBuf,
    pub stream: usize,
    pub channel: usize,
    pub settings: Settings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Decode(DecodeError),
    /// A bug in Spek or in a library.
    Crash,
}

/// How an analysis ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// There is a picture, though the flaw may leave part of it empty or wrong.
    Complete(Option<Flaw>),
    Failed(Failure),
}

#[derive(Default)]
pub struct Progress {
    /// Known once the file is open.
    pub info: Option<StreamInfo>,
    /// Comes with `info`, so a file that can't be opened never costs its memory.
    pub grid: Option<Grid>,
    /// Different for every grid there has been.
    pub grid_id: u64,
    /// Columns of `grid` that are ready.
    pub filled: usize,
    /// `None` while there is more to come.
    pub outcome: Option<Outcome>,
}

/// An analysis, running or finished. Dropping it cancels any work left.
pub struct Session {
    /// The number of columns asked for.
    pub columns: usize,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    cancel: AtomicBool,
    progress: Mutex<Progress>,
}

impl Shared {
    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Session {
    pub fn start(request: Request) -> Self {
        let columns = request.settings.columns;
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        thread::spawn(move || {
            // Without this, a panic would leave the window waiting forever.
            let result = catch_unwind(AssertUnwindSafe(|| run(&request, &worker)));
            let mut progress = worker.progress();
            progress.outcome = Some(match result {
                Ok(Ok(flaw)) => Outcome::Complete(flaw),
                Ok(Err(error)) => Outcome::Failed(Failure::Decode(error)),
                Err(_) => Outcome::Failed(Failure::Crash),
            });
        });
        Self { columns, shared }
    }

    /// Holds up the analysis while it's borrowed, so not for long.
    pub fn progress(&self) -> impl Deref<Target = Progress> {
        self.shared.progress()
    }

    pub fn is_finished(&self) -> bool {
        self.progress().outcome.is_some()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}

fn run(request: &Request, shared: &Shared) -> Result<Option<Flaw>, DecodeError> {
    static GRIDS: AtomicU64 = AtomicU64::new(1);
    let mut file = AudioFile::open(&request.path, request.stream, request.channel, &shared.cancel)?;
    loop {
        let info = file.info().clone();
        let samples = info.samples;
        let grid = Grid::new(request.settings.bands(), request.settings.columns);
        {
            let mut progress = shared.progress();
            progress.info = Some(info);
            progress.grid = Some(grid);
            progress.grid_id = GRIDS.fetch_add(1, Ordering::Relaxed);
            progress.filled = 0;
        }
        analyse(&mut file, &request.settings, samples, &shared.cancel, |column, levels| {
            let mut progress = shared.progress();
            if let Some(grid) = &mut progress.grid {
                grid.set_column(column, levels);
            }
            progress.filled = column + 1;
        })?;
        if shared.cancel.load(Ordering::Relaxed) {
            return Err(DecodeError::Cancelled);
        }
        if !file.restart_if_longer()? {
            return Ok(file.flaw());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use spek_core::Window;

    use super::*;
    use crate::testing::{Folder, sample, sound};

    fn start(path: &Path, stream: usize, channel: usize, columns: usize) -> Session {
        let settings = Settings { fft_bits: 11, window: Window::Hann, columns };
        Session::start(Request { path: path.to_owned(), stream, channel, settings })
    }

    fn wait(shared: &Shared) -> MutexGuard<'_, Progress> {
        let start = Instant::now();
        while shared.progress().outcome.is_none() {
            assert!(start.elapsed() < Duration::from_secs(30), "never finished");
            thread::sleep(Duration::from_millis(1));
        }
        shared.progress()
    }

    #[test]
    fn a_session_reads_what_it_was_asked_for() {
        let check = |stream, channel, filled, outcome| {
            let session = start(&sample(), stream, channel, 50);
            let progress = wait(&session.shared);
            assert_eq!(progress.filled, filled);
            assert_eq!(progress.outcome, Some(outcome));
            progress.grid_id
        };
        let failed = |error| Outcome::Failed(Failure::Decode(error));
        let first = check(0, 1, 50, Outcome::Complete(None));
        assert_ne!(check(0, 0, 50, Outcome::Complete(None)), first);
        check(1, 0, 0, failed(DecodeError::NoSuchStream { streams: 1 }));
        check(0, 2, 0, failed(DecodeError::NoSuchChannel { channels: 2 }));
    }

    /// The picture has to cover all of it, not just the part that the header owns up to.
    #[test]
    fn a_file_longer_than_it_claims_is_started_again() {
        let folder = Folder::new("longer");
        let samples = "../spek-decode/tests/samples/2ch-48000Hz-16bps.flac";
        let flac = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(samples)).unwrap();
        let session = start(&folder.write("joined.flac", &flac.repeat(10)), 0, 0, 50);
        let progress = wait(&session.shared);
        assert_eq!(progress.outcome, Some(Outcome::Complete(None)));
        assert_eq!(progress.filled, 50);
        assert!(progress.info.as_ref().unwrap().samples > 40_000);
    }

    /// Resizing a window or stepping through settings would otherwise leave a queue of them.
    #[test]
    fn dropping_a_session_stops_its_work() {
        let folder = Folder::new("dropped");
        let ten_minutes = vec![0; 600 * 8000];
        let path = folder.write("long.au", &sound(&ten_minutes, ten_minutes.len()));
        let session = start(&path, 0, 0, 10_000);
        let shared = Arc::clone(&session.shared);
        drop(session);
        let filled = wait(&shared).filled;
        assert!(filled < 5000, "{filled}");
    }
}
