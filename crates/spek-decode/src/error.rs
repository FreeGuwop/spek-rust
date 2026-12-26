use std::{fmt, io};

use ffmpeg_next::Error as FfmpegError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    NotFound,
    PermissionDenied,
    /// The disk or network share failed, for the reason given. The file itself may be fine.
    Disk(String),
    /// FFmpeg couldn't make sense of the file, for the reason given.
    Unreadable(String),
    /// The file looked fine, but none of its audio could be decoded.
    Damaged,
    /// The file has no audio stream.
    NoAudio,
    /// It has one, but with nothing in it that can be read.
    Empty,
    /// Bought with copy protection, which only the shop's own player can undo.
    Protected,
    NoSuchStream {
        streams: usize,
    },
    NoSuchChannel {
        channels: usize,
    },
    NoDecoder,
    /// The path isn't valid Unicode.
    UnsupportedPath,
    Cancelled,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::NotFound => write!(f, "No such file"),
            DecodeError::PermissionDenied => write!(f, "Permission denied"),
            DecodeError::Disk(reason) => write!(f, "The disk couldn't be read: {reason}"),
            DecodeError::Unreadable(reason) => write!(f, "Can't read the file: {reason}"),
            DecodeError::Damaged => write!(f, "The file is damaged; nothing in it can be decoded"),
            DecodeError::NoAudio => write!(f, "The file contains no audio"),
            DecodeError::Empty => write!(f, "The audio in the file is empty or damaged"),
            DecodeError::Protected => write!(f, "The file is copy-protected"),
            DecodeError::NoSuchStream { streams } => {
                write!(f, "No such stream; the file has {streams}")
            }
            DecodeError::NoSuchChannel { channels } => {
                write!(f, "No such channel; the stream has {channels}")
            }
            DecodeError::NoDecoder => write!(f, "The file uses an unknown audio format"),
            DecodeError::UnsupportedPath => write!(f, "The file's name isn't valid Unicode"),
            DecodeError::Cancelled => write!(f, "Cancelled"),
        }
    }
}

impl std::error::Error for DecodeError {}

impl From<io::Error> for DecodeError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => DecodeError::NotFound,
            io::ErrorKind::PermissionDenied => DecodeError::PermissionDenied,
            _ => DecodeError::Disk(error.to_string()),
        }
    }
}

/// Only for what FFmpeg makes of a file's contents. Its error numbers can't be trusted beyond that:
/// some of its code returns −1 for bad data, which is also the number for a lack of permission.
impl From<FfmpegError> for DecodeError {
    fn from(error: FfmpegError) -> Self {
        match error {
            FfmpegError::StreamNotFound => DecodeError::NoAudio,
            _ => DecodeError::Unreadable(error.to_string()),
        }
    }
}
