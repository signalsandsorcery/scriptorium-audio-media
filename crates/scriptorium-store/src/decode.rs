//! From file bytes to a `Sound`, checking the size before allocating.

use scriptorium_codec::flac::{FlacReader, StreamInfo};
use scriptorium_codec::qoa::{self, QoaHeader};
use scriptorium_codec::{
    DataDecoder, DecodeError, Header, SliceSource, map_flac_error, map_qoa_error, parse_header,
};

use crate::sound::check;
use crate::{FileError, MAX_CHANNELS, Sound};

enum PlanKind {
    Pcm(Header),
    Qoa(QoaHeader),
    Flac(StreamInfo),
}

/// What the header says, before any samples are allocated.
pub(crate) struct Plan {
    kind: PlanKind,
    keep: usize,
    channels: usize,
    rate: f64,
    /// Bytes of sample data. `u64::MAX` if the size overflows.
    pub(crate) needed: u64,
}

fn decoded_bytes_for(frames: u64, channels: usize) -> u64 {
    u64::try_from(channels)
        .ok()
        .and_then(|ch| frames.checked_mul(ch))
        .and_then(|samples| samples.checked_mul(4))
        .unwrap_or(u64::MAX)
}

impl Plan {
    pub(crate) fn new<E>(bytes: &[u8], keep: usize) -> Result<Self, FileError<E>> {
        let keep = keep.clamp(1, MAX_CHANNELS);
        if bytes.starts_with(b"qoaf") {
            let qoa_header =
                qoa::parse_header(bytes).map_err(|e| FileError::Decode(map_qoa_error(bytes, e)))?;
            let native_ch = usize::from(qoa_header.channels);
            if !(1..=MAX_CHANNELS).contains(&native_ch) {
                return Err(FileError::Decode(DecodeError::UnsupportedChannels(
                    u16::from(qoa_header.channels),
                )));
            }
            let rate = f64::from(qoa_header.sample_rate);
            let channels = native_ch.min(keep);
            check(channels, rate).map_err(FileError::Sound)?;
            let needed = decoded_bytes_for(u64::from(qoa_header.total_samples), channels);
            return Ok(Self {
                kind: PlanKind::Qoa(qoa_header),
                keep,
                channels,
                rate,
                needed,
            });
        }
        if bytes.starts_with(b"fLaC") {
            let reader = FlacReader::open(bytes, keep)
                .map_err(|e| FileError::Decode(map_flac_error(bytes.len(), e)))?;
            let info = reader.info().clone();
            let native_ch = usize::from(info.channels);
            if !(1..=MAX_CHANNELS).contains(&native_ch) {
                return Err(FileError::Decode(DecodeError::UnsupportedChannels(
                    u16::from(info.channels),
                )));
            }
            let rate = f64::from(info.sample_rate);
            let channels = reader.channels();
            check(channels, rate).map_err(FileError::Sound)?;
            let needed = decoded_bytes_for(info.total_samples, channels);
            return Ok(Self {
                kind: PlanKind::Flac(info),
                keep,
                channels,
                rate,
                needed,
            });
        }

        let header = parse_header(&mut SliceSource(bytes)).map_err(FileError::Decode)?;
        let channels = header.kept_channels(keep);
        let rate = header.format.sample_rate;
        check(channels, rate).map_err(FileError::Sound)?;
        let needed = header.decoded_bytes(keep).unwrap_or(u64::MAX);
        Ok(Self {
            kind: PlanKind::Pcm(header),
            keep,
            channels,
            rate,
            needed,
        })
    }

    pub(crate) fn run<E>(&self, bytes: &[u8]) -> Result<Sound, FileError<E>> {
        match &self.kind {
            PlanKind::Pcm(header) => {
                let frames = usize::try_from(header.frames).map_err(|_| FileError::OutOfMemory)?;
                let len = frames
                    .checked_mul(self.channels)
                    .ok_or(FileError::OutOfMemory)?;
                let mut samples: Vec<f32> = Vec::new();
                samples
                    .try_reserve_exact(len)
                    .map_err(|_| FileError::OutOfMemory)?;
                samples.resize(len, 0.0);
                fill(header, self.keep, bytes, &mut samples).map_err(FileError::Decode)?;
                Sound::from_planar(samples, self.channels, self.rate).map_err(FileError::Sound)
            }
            PlanKind::Qoa(qoa_header) => {
                let mut per_ch: Vec<Vec<f32>> = vec![Vec::new(); self.channels];
                let mut frame_scratch: Vec<Vec<f32>> = (0..self.channels)
                    .map(|_| Vec::with_capacity(qoa::QOA_FRAME_LEN))
                    .collect();
                let mut pos = 8usize;
                while pos < bytes.len() {
                    let (frame_samples, frame_size) =
                        qoa::decode_frame(&bytes[pos..], qoa_header, &mut frame_scratch)
                            .map_err(|e| FileError::Decode(map_qoa_error(bytes, e)))?;
                    for (dst, src) in per_ch.iter_mut().zip(&frame_scratch) {
                        dst.try_reserve(frame_samples)
                            .map_err(|_| FileError::OutOfMemory)?;
                        dst.extend_from_slice(src);
                    }
                    pos += frame_size;
                }
                let frames = per_ch.first().map_or(0, Vec::len);
                if qoa_header.total_samples > 0 && frames != qoa_header.total_samples as usize {
                    return Err(FileError::Decode(DecodeError::UnexpectedEof {
                        offset: bytes.len() as u64,
                    }));
                }
                let total_len = frames
                    .checked_mul(self.channels)
                    .ok_or(FileError::OutOfMemory)?;
                let mut samples = Vec::new();
                samples
                    .try_reserve_exact(total_len)
                    .map_err(|_| FileError::OutOfMemory)?;
                for ch in per_ch {
                    samples.extend_from_slice(&ch);
                }
                Sound::from_planar(samples, self.channels, self.rate).map_err(FileError::Sound)
            }
            PlanKind::Flac(info) => {
                let mut reader = FlacReader::open(bytes, self.keep)
                    .map_err(|e| FileError::Decode(map_flac_error(bytes.len(), e)))?;
                let mut per_ch: Vec<Vec<f32>> = vec![Vec::new(); self.channels];
                while let Some(piece) = reader
                    .next_piece()
                    .map_err(|e| FileError::Decode(map_flac_error(bytes.len(), e)))?
                {
                    for (dst, src) in per_ch.iter_mut().zip(piece) {
                        dst.try_reserve(src.len())
                            .map_err(|_| FileError::OutOfMemory)?;
                        dst.extend_from_slice(&src);
                    }
                }
                let frames = per_ch.first().map_or(0, Vec::len);
                if info.total_samples > 0 && (frames as u64) != info.total_samples {
                    return Err(FileError::Decode(DecodeError::UnexpectedEof {
                        offset: bytes.len() as u64,
                    }));
                }
                let total_len = frames
                    .checked_mul(self.channels)
                    .ok_or(FileError::OutOfMemory)?;
                let mut samples = Vec::new();
                samples
                    .try_reserve_exact(total_len)
                    .map_err(|_| FileError::OutOfMemory)?;
                for ch in per_ch {
                    samples.extend_from_slice(&ch);
                }
                Sound::from_planar(samples, self.channels, self.rate).map_err(FileError::Sound)
            }
        }
    }
}

/// Decodes the whole sound into `samples`, or fails.
fn fill(
    header: &Header,
    keep: usize,
    bytes: &[u8],
    samples: &mut [f32],
) -> Result<(), DecodeError> {
    let start = usize::try_from(header.data_offset).unwrap_or(usize::MAX);
    let len = usize::try_from(header.data_len).unwrap_or(usize::MAX);
    let data = bytes.get(start..).unwrap_or_default();
    let data = data.get(..len).unwrap_or(data);
    let mut decoder = DataDecoder::new(header, keep)?;
    decoder.push(data, samples)?;
    decoder.finish()?;
    Ok(())
}
