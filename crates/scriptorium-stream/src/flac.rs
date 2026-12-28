//! Samples from a FLAC (`fLaC`) stream over any [`scriptorium_codec::Source`].

use crate::source::{Fault, Frames, Info, StreamError};
use scriptorium_codec::{DecodeError, Source, map_flac_error};
use scriptorium_flac::{FlacError, SEEKPOINT_PLACEHOLDER, SeekPoint, StreamInfo, decode_frame_at};

const MAX_METADATA_BLOCKS: usize = 64;
const MAX_SEEK_POINTS: usize = 131_072;
const MAX_FRAME_READ_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
struct KnownFrame {
    sample_offset: u64,
    byte_offset: u64,
    frame_number: Option<u64>,
}

/// Streams a FLAC (`fLaC`) file over any [`scriptorium_codec::Source`], decoding blocks on demand.
///
/// Uses the file's `SEEKTABLE` metadata block (type `3`, RFC 9639 §8.5) together with a bounded
/// dynamically discovered frame-anchor index so random-access seeks jump directly to the nearest
/// known frame boundary instead of decoding from frame 0.
pub struct FlacFrames<B: Source> {
    bytes: B,
    stream_info: StreamInfo,
    info: Info,
    audio_offset: u64,
    scale: f32,
    index: Vec<KnownFrame>,
    raw: Vec<u8>,
    decoded: Vec<Vec<f32>>,
    cached_start: u64,
    cached_len: usize,
    cached_next_byte: u64,
    cached_next_frame_number: Option<u64>,
}

impl<B: Source> FlacFrames<B> {
    /// Reads FLAC metadata blocks (`STREAMINFO` and optional `SEEKTABLE`), skipping unrelated
    /// metadata blocks (such as `PADDING`, `VORBIS_COMMENT`, or `PICTURE`) by byte offset.
    ///
    /// `max_channels` is `1..=8`: the first channels are kept.
    /// On error (including [`StreamError::NotYet`] on [`crate::Pieces`]), the source is returned.
    pub fn open(mut bytes: B, max_channels: usize) -> Result<Self, (B, StreamError)> {
        if !(1..=8).contains(&max_channels) {
            return Err((bytes, StreamError::Invalid("max_channels must be 1 to 8")));
        }
        let (stream_info, seek_points, audio_offset) = match read_flac_metadata(&mut bytes) {
            Ok(parsed) => parsed,
            Err(e) => return Err((bytes, e)),
        };

        if !(1..=8).contains(&stream_info.channels) {
            return Err((
                bytes,
                StreamError::Codec(DecodeError::UnsupportedChannels(u16::from(
                    stream_info.channels,
                ))),
            ));
        }
        if !(4..=32).contains(&stream_info.bits_per_sample) {
            return Err((
                bytes,
                StreamError::Invalid("FLAC sample depth must be 4 to 32 bits"),
            ));
        }
        let sample_rate = f64::from(stream_info.sample_rate);
        if !(1.0..=1_536_000.0).contains(&sample_rate) {
            return Err((bytes, StreamError::Codec(DecodeError::BadSampleRate)));
        }
        if stream_info.total_samples == 0 && audio_offset < bytes.len() {
            return Err((
                bytes,
                StreamError::Invalid("FLAC STREAMINFO total_samples is zero"),
            ));
        }

        let kept = usize::from(stream_info.channels).min(max_channels);
        let info = Info {
            channels: kept,
            sample_rate,
            frames: stream_info.total_samples,
        };
        let fixed_block = (stream_info.min_block_size > 0
            && stream_info.min_block_size == stream_info.max_block_size)
            .then_some(u64::from(stream_info.min_block_size));

        let mut index = Vec::with_capacity(seek_points.len() + 1);
        if info.frames > 0 {
            index.push(KnownFrame {
                sample_offset: 0,
                byte_offset: audio_offset,
                frame_number: Some(0),
            });
            for sp in seek_points {
                if let Some(abs_byte) = audio_offset.checked_add(sp.byte_offset)
                    && abs_byte < bytes.len()
                    && index
                        .last()
                        .is_none_or(|last| sp.sample_number > last.sample_offset)
                {
                    index.push(KnownFrame {
                        sample_offset: sp.sample_number,
                        byte_offset: abs_byte,
                        frame_number: fixed_block.map(|bs| sp.sample_number / bs),
                    });
                }
            }
        }

        let scale = (1.0 / ((1u64 << (stream_info.bits_per_sample - 1)) as f64)) as f32;
        let max_bs = usize::from(stream_info.max_block_size).max(256);
        let init_raw = if stream_info.max_frame_size > 0 {
            (stream_info.max_frame_size as usize).min(MAX_FRAME_READ_BYTES)
        } else {
            4096
        };
        let decoded = (0..kept).map(|_| Vec::with_capacity(max_bs)).collect();

        Ok(Self {
            bytes,
            stream_info,
            info,
            audio_offset,
            scale,
            index,
            raw: vec![0u8; init_raw],
            decoded,
            cached_start: 0,
            cached_len: 0,
            cached_next_byte: audio_offset,
            cached_next_frame_number: Some(0),
        })
    }

    /// Parsed FLAC `STREAMINFO` metadata.
    pub fn stream_info(&self) -> &StreamInfo {
        &self.stream_info
    }

    /// Number of indexed frame seek anchors currently known (`SEEKTABLE` entries plus discovered frames).
    pub fn known_anchors(&self) -> usize {
        self.index.len()
    }

    /// Mutable access to the underlying byte source (e.g. to push newly arrived network [`crate::Pieces`]).
    pub fn bytes_mut(&mut self) -> &mut B {
        &mut self.bytes
    }

    fn record_anchor(&mut self, anchor: KnownFrame) {
        if self.index.len() >= MAX_SEEK_POINTS {
            return;
        }
        let pos = self
            .index
            .partition_point(|e| e.sample_offset < anchor.sample_offset);
        if self
            .index
            .get(pos)
            .is_none_or(|e| e.sample_offset != anchor.sample_offset)
        {
            self.index.insert(pos, anchor);
        }
    }

    /// Reads and decodes one FLAC frame at `byte_offset` starting at `sample_offset`.
    fn decode_one_at(
        &mut self,
        anchor: KnownFrame,
        fault_frame: u64,
        has_prior_output: bool,
    ) -> Result<(usize, u64, u64), StreamError> {
        let avail = self.bytes.len().saturating_sub(anchor.byte_offset);
        if avail < 6 {
            return Err(StreamError::FaultAt {
                frame: fault_frame,
                fault: Fault::CutShort,
            });
        }

        let mut try_len = if self.stream_info.max_frame_size > 0 {
            (self.stream_info.max_frame_size as usize).min(avail as usize)
        } else {
            2048usize.min(avail as usize)
        }
        .clamp(
            6.min(avail as usize),
            MAX_FRAME_READ_BYTES.min(avail as usize),
        );

        let decoded_frame = loop {
            if self.raw.len() < try_len {
                self.raw.resize(try_len, 0);
            }
            if let Err(e) = self
                .bytes
                .read_exact_at(anchor.byte_offset, &mut self.raw[..try_len])
            {
                let se = StreamError::from(e);
                return match se {
                    StreamError::NotYet => Err(StreamError::NotYet),
                    other if has_prior_output => Err(StreamError::FaultAt {
                        frame: fault_frame,
                        fault: Fault::from_error(&other),
                    }),
                    other => Err(other),
                };
            }

            match decode_frame_at(&self.raw[..try_len], &self.stream_info, 0) {
                Ok(df) => break df,
                Err(FlacError::Truncated)
                    if (try_len as u64) < avail && try_len < MAX_FRAME_READ_BYTES =>
                {
                    try_len = (try_len.saturating_mul(2))
                        .min(avail as usize)
                        .min(MAX_FRAME_READ_BYTES);
                }
                Err(FlacError::Truncated) => {
                    return Err(StreamError::FaultAt {
                        frame: fault_frame,
                        fault: Fault::CutShort,
                    });
                }
                Err(_) => {
                    return Err(StreamError::FaultAt {
                        frame: fault_frame,
                        fault: Fault::Decode,
                    });
                }
            }
        };

        if decoded_frame.frame_samples == 0 {
            return Err(StreamError::FaultAt {
                frame: fault_frame,
                fault: Fault::Decode,
            });
        }
        if decoded_frame.by_sample {
            if decoded_frame.number != anchor.sample_offset {
                return Err(StreamError::FaultAt {
                    frame: fault_frame,
                    fault: Fault::Decode,
                });
            }
        } else if let Some(expected_fn) = anchor.frame_number
            && decoded_frame.number != expected_fn
        {
            return Err(StreamError::FaultAt {
                frame: fault_frame,
                fault: Fault::Decode,
            });
        }

        let remaining = self.info.frames.saturating_sub(anchor.sample_offset);
        let valid_samples = (u64::from(decoded_frame.frame_samples).min(remaining)) as usize;
        let scale = self.scale;
        for (dst, src) in self.decoded.iter_mut().zip(&decoded_frame.channels) {
            dst.clear();
            dst.extend(src[..valid_samples].iter().map(|&x| x as f32 * scale));
        }
        let next_byte = anchor.byte_offset + decoded_frame.byte_len as u64;
        let this_fn = anchor.frame_number.unwrap_or(decoded_frame.number);
        Ok((valid_samples, next_byte, this_fn + 1))
    }
}

impl<B: Source> Frames for FlacFrames<B> {
    fn info(&self) -> Info {
        self.info
    }

    fn preferred(&self) -> usize {
        usize::from(self.stream_info.max_block_size).clamp(256, 65_536)
    }

    fn read(&mut self, frame: u64, outs: &mut [&mut [f32]]) -> Result<(), StreamError> {
        let want = outs.iter().map(|o| o.len()).min().unwrap_or(0);
        if frame
            .checked_add(want as u64)
            .is_none_or(|end| end > self.info.frames)
        {
            return Err(StreamError::Invalid("read beyond the end"));
        }
        let used = outs.len().min(self.info.channels);
        let mut done = 0usize;
        while done < want {
            let now = frame + done as u64;
            let in_cache = self.cached_len > 0
                && now >= self.cached_start
                && now < self.cached_start + self.cached_len as u64;
            if !in_cache {
                let idx_pos = self
                    .index
                    .partition_point(|e| e.sample_offset <= now)
                    .saturating_sub(1);
                let indexed = self.index.get(idx_pos).copied().unwrap_or(KnownFrame {
                    sample_offset: 0,
                    byte_offset: self.audio_offset,
                    frame_number: Some(0),
                });
                let seq_next_sample = self.cached_start + self.cached_len as u64;
                let mut cur = if self.cached_len > 0
                    && seq_next_sample <= now
                    && seq_next_sample >= indexed.sample_offset
                {
                    KnownFrame {
                        sample_offset: seq_next_sample,
                        byte_offset: self.cached_next_byte,
                        frame_number: self.cached_next_frame_number,
                    }
                } else {
                    indexed
                };

                loop {
                    self.record_anchor(cur);
                    let (valid_samples, next_byte, next_fn) =
                        self.decode_one_at(cur, now, done > 0)?;
                    self.cached_start = cur.sample_offset;
                    self.cached_len = valid_samples;
                    self.cached_next_byte = next_byte;
                    self.cached_next_frame_number = Some(next_fn);
                    let next_sample = cur.sample_offset + valid_samples as u64;
                    if next_sample < self.info.frames {
                        self.record_anchor(KnownFrame {
                            sample_offset: next_sample,
                            byte_offset: next_byte,
                            frame_number: Some(next_fn),
                        });
                    }
                    if now < next_sample {
                        break;
                    }
                    if next_sample >= self.info.frames {
                        return Err(StreamError::FaultAt {
                            frame: now,
                            fault: Fault::CutShort,
                        });
                    }
                    cur = KnownFrame {
                        sample_offset: next_sample,
                        byte_offset: next_byte,
                        frame_number: Some(next_fn),
                    };
                }
            }

            let skip = (now - self.cached_start) as usize;
            let n = (self.cached_len - skip).min(want - done);
            for (c, out) in outs.iter_mut().take(used).enumerate() {
                out[done..done + n].copy_from_slice(&self.decoded[c][skip..skip + n]);
            }
            done += n;
        }
        Ok(())
    }
}

fn read_flac_metadata<B: Source>(
    bytes: &mut B,
) -> Result<(StreamInfo, Vec<SeekPoint>, u64), StreamError> {
    if bytes.len() < 4 {
        return Err(StreamError::Codec(DecodeError::NotAudio));
    }
    let mut magic = [0u8; 4];
    bytes.read_exact_at(0, &mut magic)?;
    if &magic != b"fLaC" {
        return Err(StreamError::Codec(DecodeError::NotAudio));
    }

    let mut pos = 4u64;
    let mut info: Option<StreamInfo> = None;
    let mut seek_points: Option<Vec<SeekPoint>> = None;
    let mut blocks = 0usize;

    loop {
        blocks += 1;
        if blocks > MAX_METADATA_BLOCKS {
            return Err(StreamError::Codec(map_flac_error(
                bytes.len() as usize,
                FlacError::UnsupportedFormat("too many metadata blocks"),
            )));
        }
        let mut hdr = [0u8; 4];
        bytes.read_exact_at(pos, &mut hdr)?;
        let is_last = (hdr[0] & 0x80) != 0;
        let block_type = hdr[0] & 0x7F;
        if block_type == 127 {
            return Err(StreamError::Codec(map_flac_error(
                bytes.len() as usize,
                FlacError::InvalidInput("invalid metadata block type 127"),
            )));
        }
        if blocks == 1 && block_type != 0 {
            return Err(StreamError::Codec(DecodeError::MissingFormat));
        }
        if block_type == 0 && info.is_some() {
            return Err(StreamError::Codec(DecodeError::DuplicateChunk(*b"fLaC")));
        }

        let len = ((u64::from(hdr[1])) << 16) | ((u64::from(hdr[2])) << 8) | u64::from(hdr[3]);
        let body_start = pos + 4;
        let body_end = body_start
            .checked_add(len)
            .filter(|&end| end <= bytes.len())
            .ok_or(StreamError::Codec(DecodeError::UnexpectedEof {
                offset: body_start,
            }))?;

        if block_type == 0 {
            if len != 34 {
                return Err(StreamError::Codec(map_flac_error(
                    bytes.len() as usize,
                    FlacError::UnsupportedFormat("STREAMINFO must be 34 bytes"),
                )));
            }
            let mut b = [0u8; 34];
            bytes.read_exact_at(body_start, &mut b)?;
            let min_block_size = u16::from_be_bytes([b[0], b[1]]);
            let max_block_size = u16::from_be_bytes([b[2], b[3]]);
            let min_frame_size = ((b[4] as u32) << 16) | ((b[5] as u32) << 8) | (b[6] as u32);
            let max_frame_size = ((b[7] as u32) << 16) | ((b[8] as u32) << 8) | (b[9] as u32);
            let packed =
                u64::from_be_bytes([b[10], b[11], b[12], b[13], b[14], b[15], b[16], b[17]]);
            let sample_rate = (packed >> 44) as u32;
            let channels = (((packed >> 41) & 0x7) as u8) + 1;
            let bits_per_sample = (((packed >> 36) & 0x1F) as u8) + 1;
            let total_samples = packed & ((1u64 << 36) - 1);
            let mut md5 = [0u8; 16];
            md5.copy_from_slice(&b[18..34]);
            info = Some(StreamInfo {
                min_block_size,
                max_block_size,
                min_frame_size,
                max_frame_size,
                sample_rate,
                channels,
                bits_per_sample,
                total_samples,
                md5,
            });
        } else if block_type == 3 {
            if seek_points.is_some() {
                return Err(StreamError::Codec(map_flac_error(
                    bytes.len() as usize,
                    FlacError::InvalidInput("duplicate SEEKTABLE metadata block"),
                )));
            }
            if !len.is_multiple_of(18) {
                return Err(StreamError::Codec(map_flac_error(
                    bytes.len() as usize,
                    FlacError::InvalidInput("SEEKTABLE length must be a multiple of 18"),
                )));
            }
            let count = (len / 18) as usize;
            if count > MAX_SEEK_POINTS {
                return Err(StreamError::Invalid("FLAC SEEKTABLE has too many entries"));
            }
            let mut pts = Vec::new();
            let mut prev_sample: Option<u64> = None;
            let mut prev_byte: Option<u64> = None;
            let mut entry = [0u8; 18];
            for i in 0..count {
                bytes.read_exact_at(body_start + (i as u64) * 18, &mut entry)?;
                let sample_number = u64::from_be_bytes([
                    entry[0], entry[1], entry[2], entry[3], entry[4], entry[5], entry[6], entry[7],
                ]);
                if sample_number == SEEKPOINT_PLACEHOLDER {
                    continue;
                }
                let byte_offset = u64::from_be_bytes([
                    entry[8], entry[9], entry[10], entry[11], entry[12], entry[13], entry[14],
                    entry[15],
                ]);
                let frame_samples = u16::from_be_bytes([entry[16], entry[17]]);
                if let Some(prev) = prev_sample
                    && sample_number <= prev
                {
                    return Err(StreamError::Codec(map_flac_error(
                        bytes.len() as usize,
                        FlacError::InvalidInput("non-monotonic SEEKTABLE sample_number"),
                    )));
                }
                if let Some(prev_b) = prev_byte
                    && byte_offset < prev_b
                {
                    return Err(StreamError::Codec(map_flac_error(
                        bytes.len() as usize,
                        FlacError::InvalidInput("decreasing SEEKTABLE byte_offset"),
                    )));
                }
                prev_sample = Some(sample_number);
                prev_byte = Some(byte_offset);
                pts.push(SeekPoint {
                    sample_number,
                    byte_offset,
                    frame_samples,
                });
            }
            seek_points = Some(pts);
        }

        pos = body_end;
        if is_last {
            break;
        }
    }

    let si = info.ok_or(StreamError::Codec(DecodeError::MissingFormat))?;
    let pts = seek_points.unwrap_or_default();
    if si.total_samples > 0 && pts.iter().any(|p| p.sample_number >= si.total_samples) {
        return Err(StreamError::Codec(map_flac_error(
            bytes.len() as usize,
            FlacError::InvalidInput("SEEKTABLE sample_number exceeds total_samples"),
        )));
    }
    Ok((si, pts, pos))
}
