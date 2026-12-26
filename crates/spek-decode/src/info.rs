use std::fmt;

use ffmpeg_next::Codec;
use ffmpeg_next::codec::{Id, Parameters};
use ffmpeg_next::ffi::{
    AV_CODEC_PROP_LOSSLESS, AV_PROFILE_DTS_HD_MA, AV_PROFILE_DTS_HD_MA_X_IMAX,
    avcodec_descriptor_get,
};

use crate::DecodeError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    /// A short name, such as "FLAC" or "MP3".
    pub codec: String,
    pub sample_rate: u32,
    /// Bits per second, for lossy codecs.
    pub bit_rate: Option<u64>,
    /// Bits per sample, for lossless codecs.
    pub bit_depth: Option<u32>,
    /// Which of the file's audio streams this is, counting from 0.
    pub stream: usize,
    /// Audio streams in the file.
    pub streams: usize,
    pub channels: usize,
    /// Samples per channel.
    pub samples: u64,
}

impl StreamInfo {
    /// Everything but the length.
    pub(crate) fn new(
        codec: &Codec,
        parameters: &Parameters,
        stream: usize,
        streams: usize,
    ) -> Result<Self, DecodeError> {
        // SAFETY: the pointer is valid while `parameters` is, which nothing here changes.
        let p = unsafe { &*parameters.as_ptr() };
        let sample_rate = u32::try_from(p.sample_rate).ok().filter(|&rate| rate > 0);
        let sample_rate = sample_rate
            .ok_or_else(|| DecodeError::Unreadable("it has no sample rate".to_owned()))?;

        // Containers often claim a bit depth for lossy audio too, where it means nothing.
        let lossless = match parameters.id() {
            // Only the Master Audio profiles of DTS are.
            Id::DTS => (AV_PROFILE_DTS_HD_MA..=AV_PROFILE_DTS_HD_MA_X_IMAX).contains(&p.profile),
            id => is_lossless(id),
        };
        let (raw_bits, coded_bits) = (p.bits_per_raw_sample, p.bits_per_coded_sample);
        let bits = if raw_bits > 0 { raw_bits } else { coded_bits };
        let bit_rate = parameters.bit_rate();
        Ok(Self {
            codec: short_name(parameters.id(), codec),
            sample_rate,
            bit_rate: (!lossless && bit_rate >= 500).then_some(bit_rate as u64),
            bit_depth: (lossless && bits > 0).then_some(bits as u32),
            stream,
            streams,
            channels: p.ch_layout.nb_channels.max(0) as usize,
            samples: 0,
        })
    }

    pub fn seconds(&self) -> f64 {
        self.samples as f64 / f64::from(self.sample_rate)
    }
}

impl fmt::Display for StreamInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.codec)?;
        if let Some(bits) = self.bit_depth {
            write!(f, " · {bits}-bit")?;
        }
        if let Some(rate) = self.bit_rate {
            write!(f, " · {} kbps", (rate + 500) / 1000)?;
        }
        // f64 prints no more decimals than it needs: 48, 44.1, 11.025.
        write!(f, " · {} kHz", f64::from(self.sample_rate) / 1000.0)
    }
}

fn is_lossless(id: Id) -> bool {
    // SAFETY: descriptors are static, and null for codecs that have none.
    let properties = unsafe { avcodec_descriptor_get(id.into()).as_ref() }.map(|d| d.props);
    properties.is_some_and(|properties| properties & AV_CODEC_PROP_LOSSLESS != 0)
}

/// FFmpeg's names are full descriptions, such as "PCM signed 16-bit little-endian".
fn short_name(id: Id, codec: &Codec) -> String {
    let description = match codec.description() {
        "" => codec.name(),
        description => description,
    };
    match id {
        Id::AC3 => "AC-3",
        Id::EAC3 => "E-AC-3",
        Id::DTS => "DTS",
        _ if description.starts_with("PCM") && is_lossless(id) => {
            if description.contains("floating") { "PCM float" } else { "PCM" }
        }
        _ => description.split(" (").next().unwrap_or(description),
    }
    .to_owned()
}
