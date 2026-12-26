use ffmpeg_next::format::Sample;
use ffmpeg_next::frame;

use crate::DecodeError;

/// Appends one channel of a frame. Full scale is −1 to 1, which float formats can exceed.
pub fn append_channel(
    frame: &frame::Audio,
    channel: usize,
    block: &mut Vec<f32>,
) -> Result<(), DecodeError> {
    let samples = frame.samples();
    let channels = usize::from(frame.channels());
    if samples == 0 {
        return Ok(());
    }
    if channel >= channels {
        // The channel count changed part-way through; keep time with silence.
        block.resize(block.len() + samples, 0.0);
        return Ok(());
    }

    let (plane, first, step) =
        if frame.is_planar() { (channel, 0, 1) } else { (0, channel, channels) };
    let channel = Channel { data: frame.data(plane), first, step, samples };
    match frame.format() {
        Sample::U8(_) => channel.append(block, |[v]| (f32::from(v) - 128.0) / 128.0),
        Sample::I16(_) => {
            channel.append(block, |v| f32::from(i16::from_ne_bytes(v)) / 2f32.powi(15))
        }
        Sample::I32(_) => channel.append(block, |v| i32::from_ne_bytes(v) as f32 / 2f32.powi(31)),
        Sample::I64(_) => channel.append(block, |v| i64::from_ne_bytes(v) as f32 / 2f32.powi(63)),
        Sample::F32(_) => channel.append(block, f32::from_ne_bytes),
        Sample::F64(_) => channel.append(block, |v| f64::from_ne_bytes(v) as f32),
        _ => return Err(DecodeError::NoDecoder),
    }
    Ok(())
}

/// Where a channel's samples are within a plane of raw bytes.
struct Channel<'a> {
    data: &'a [u8],
    first: usize,
    step: usize,
    samples: usize,
}

impl Channel<'_> {
    fn append<const N: usize>(&self, block: &mut Vec<f32>, convert: impl Fn([u8; N]) -> f32) {
        let (values, _) = self.data.as_chunks::<N>();
        let values = values.iter().skip(self.first).step_by(self.step).take(self.samples);
        block.extend(values.map(|&value| convert(value)));
    }
}
