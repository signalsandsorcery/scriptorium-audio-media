//! Samples from a QOA ("Quite OK Audio") stream with $O(1)$ random-access seeking.

use crate::source::{Fault, Frames, Info, StreamError};
use scriptorium_codec::qoa::{self, QOA_FRAME_LEN, QoaError, QoaHeader};
use scriptorium_codec::{DecodeError, Source, map_qoa_error};

/// Streams QOA ("Quite OK Audio") over any [`scriptorium_codec::Source`].
///
/// Every QOA frame (`5,120` samples per channel, `256` slices of `20` samples) stores its
/// complete 4-tap LMS predictor history and weights in the 8-byte + `16 * channels`-byte frame
/// header, enabling $O(1)$ frame-accurate random-access seeking via [`qoa::frame_byte_offset`]
/// with bounded scratch memory and zero full-file decoding.
pub struct QoaFrames<B: Source> {
    bytes: B,
    header: QoaHeader,
    info: Info,
    raw: Vec<u8>,
    decoded: Vec<Vec<f32>>,
    cached_frame: Option<u32>,
    cached_len: usize,
}

impl<B: Source> QoaFrames<B> {
    /// Reads the 16-byte QOA file + first-frame header.
    ///
    /// `max_channels` is `1..=8`: the first channels are kept.
    /// On error (including [`StreamError::NotYet`] on [`crate::Pieces`]), the source is returned.
    pub fn open(mut bytes: B, max_channels: usize) -> Result<Self, (B, StreamError)> {
        if !(1..=8).contains(&max_channels) {
            return Err((bytes, StreamError::Invalid("max_channels must be 1 to 8")));
        }
        if bytes.len() < 4 {
            return Err((bytes, StreamError::Codec(DecodeError::NotAudio)));
        }
        let mut magic = [0u8; 4];
        if let Err(e) = bytes.read_exact_at(0, &mut magic) {
            return Err((bytes, e.into()));
        }
        if &magic != b"qoaf" {
            return Err((bytes, StreamError::Codec(DecodeError::NotAudio)));
        }
        let len = bytes.len();
        if len < 16 {
            return Err((
                bytes,
                StreamError::Codec(DecodeError::UnexpectedEof { offset: len }),
            ));
        }
        let mut head = [0u8; 16];
        if let Err(e) = bytes.read_exact_at(0, &mut head) {
            return Err((bytes, e.into()));
        }
        let header = match qoa::parse_header(&head) {
            Ok(h) => h,
            Err(e) => return Err((bytes, StreamError::Codec(map_qoa_error(&head, e)))),
        };
        let sample_rate = f64::from(header.sample_rate);
        if !(1.0..=1_536_000.0).contains(&sample_rate) {
            return Err((bytes, StreamError::Codec(DecodeError::BadSampleRate)));
        }
        if header.total_samples == 0 {
            return Err((
                bytes,
                StreamError::Invalid("QOA stream has zero or unknown total_samples"),
            ));
        }
        let kept = usize::from(header.channels).min(max_channels);
        let info = Info {
            channels: kept,
            sample_rate,
            frames: u64::from(header.total_samples),
        };
        let max_bytes = qoa::max_frame_bytes(header.channels);
        let decoded = (0..kept)
            .map(|_| Vec::with_capacity(QOA_FRAME_LEN))
            .collect();
        Ok(Self {
            bytes,
            header,
            info,
            raw: vec![0u8; max_bytes],
            decoded,
            cached_frame: None,
            cached_len: 0,
        })
    }

    /// The parsed QOA stream header.
    pub fn header(&self) -> &QoaHeader {
        &self.header
    }

    /// Mutable access to the underlying byte source (e.g. to push newly arrived network [`crate::Pieces`]).
    pub fn bytes_mut(&mut self) -> &mut B {
        &mut self.bytes
    }
}

impl<B: Source> Frames for QoaFrames<B> {
    fn info(&self) -> Info {
        self.info
    }

    fn preferred(&self) -> usize {
        QOA_FRAME_LEN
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
            let frame_idx = (now / QOA_FRAME_LEN as u64) as u32;
            let frame_first = u64::from(frame_idx) * QOA_FRAME_LEN as u64;
            if self.cached_frame != Some(frame_idx) {
                self.cached_frame = None;
                self.cached_len = 0;
                let sample_index =
                    frame_idx
                        .checked_mul(QOA_FRAME_LEN as u32)
                        .ok_or(StreamError::FaultAt {
                            frame: now,
                            fault: Fault::Decode,
                        })?;
                let offset =
                    qoa::frame_byte_offset(self.header.channels, sample_index).map_err(|_| {
                        StreamError::FaultAt {
                            frame: now,
                            fault: Fault::Decode,
                        }
                    })? as u64;
                let avail = self.bytes.len().saturating_sub(offset);
                if avail < 8 {
                    return Err(StreamError::FaultAt {
                        frame: now,
                        fault: Fault::CutShort,
                    });
                }
                let to_read = (self.raw.len() as u64).min(avail) as usize;
                if let Err(e) = self.bytes.read_exact_at(offset, &mut self.raw[..to_read]) {
                    let se = StreamError::from(e);
                    return match se {
                        StreamError::NotYet => Err(StreamError::NotYet),
                        other if done > 0 => Err(StreamError::FaultAt {
                            frame: now,
                            fault: Fault::from_error(&other),
                        }),
                        other => Err(other),
                    };
                }
                let (frame_samples, _) =
                    qoa::decode_frame(&self.raw[..to_read], &self.header, &mut self.decoded)
                        .map_err(|qe| StreamError::FaultAt {
                            frame: now,
                            fault: match qe {
                                QoaError::Truncated => Fault::CutShort,
                                _ => Fault::Decode,
                            },
                        })?;
                self.cached_frame = Some(frame_idx);
                self.cached_len = frame_samples;
            }

            let skip = (now - frame_first) as usize;
            if skip >= self.cached_len {
                return Err(StreamError::FaultAt {
                    frame: now,
                    fault: Fault::CutShort,
                });
            }
            let n = (self.cached_len - skip).min(want - done);
            for (c, out) in outs.iter_mut().take(used).enumerate() {
                out[done..done + n].copy_from_slice(&self.decoded[c][skip..skip + n]);
            }
            done += n;
        }
        Ok(())
    }
}
