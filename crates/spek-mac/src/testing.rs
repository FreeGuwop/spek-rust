//! What the tests share.

use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};
use std::{env, fs, process};

use crate::model::Model;

/// A folder for one test's files, removed at the end.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let folder = env::temp_dir().join(format!("spek-mac-{}-{name}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, data).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A tenth of a second of stereo.
pub fn sample() -> PathBuf {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../spek-decode/tests/samples");
    samples.join("2ch-44100Hz-16bps.wav")
}

/// A mono Sun audio file at 8 kHz, whose header may claim another length than it has.
pub fn sound(samples: &[i16], claimed: usize) -> Vec<u8> {
    let mut sound = b".snd\0\0\0\x18".to_vec();
    for number in [claimed as u32 * 2, 3, 8000, 1] {
        sound.extend_from_slice(&number.to_be_bytes());
    }
    sound.extend(samples.iter().flat_map(|sample| sample.to_be_bytes()));
    sound
}

/// Waits for the model's analysis to end.
pub fn finish(model: &Model) {
    let start = Instant::now();
    while model.is_busy() {
        assert!(start.elapsed() < Duration::from_secs(30), "analysis never finished");
        sleep(Duration::from_millis(1));
    }
}
