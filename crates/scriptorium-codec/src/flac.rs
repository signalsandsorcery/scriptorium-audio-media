//! Reads FLAC into planar `f32` samples: 1 to 8 channels of 4 to 24 bits.
//!
//! This module needs the feature `flac`. The decoder is [`scriptorium_flac`]. [`FlacReader`] gives a file piece by piece, [`decode_flac`] all of it.

use scriptorium_flac::Reader;
pub use scriptorium_flac::{FlacError, StreamInfo};

/// Whether a file begins as a FLAC stream does.
pub fn is_flac(bytes: &[u8]) -> bool {
    bytes.starts_with(b"fLaC")
}

/// Reads a FLAC file a fraction of a second at a time. `B` holds its bytes: a slice, or a `Vec` the reader keeps.
///
/// ```
/// use scriptorium_codec::flac::FlacReader;
///
/// # fn main() -> Result<(), scriptorium_codec::flac::FlacError> {
/// # let bytes = scriptorium_flac::encode_stereo(&[16_384, -8_192, 0, 0], 48_000, 16, 16)?;
/// let mut reader = FlacReader::open(bytes, 2)?; // keep at most 2 channels
/// let mut left: Vec<f32> = Vec::new();
/// while let Some(piece) = reader.next_piece()? {
///     left.extend(&piece[0]);
/// }
/// assert_eq!(left, [0.5, 0.0]);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct FlacReader<B> {
    reader: Reader<B>,
    keep: usize,
}

impl<B: AsRef<[u8]>> FlacReader<B> {
    /// Reads the header. At most `keep` channels are given out, at least one.
    pub fn open(bytes: B, keep: usize) -> Result<Self, FlacError> {
        let reader = Reader::new(bytes)?;
        let keep = keep.clamp(1, usize::from(reader.info().channels));
        Ok(Self { reader, keep })
    }

    /// What the header says: the sample rate, the file's channels and depth, and its frames (0 if it names none).
    pub fn info(&self) -> &StreamInfo {
        self.reader.info()
    }

    /// The channels given out.
    pub fn channels(&self) -> usize {
        self.keep
    }

    /// The next samples of each channel, at most 65,536. `None` at the end of the file.
    ///
    /// After an error nothing more can be read, and what came before it is good.
    pub fn next_piece(&mut self) -> Result<Option<Vec<Vec<f32>>>, FlacError> {
        // Exact: no sample has more than 24 bits.
        let scale = 1.0 / (1u32 << (self.info().bits_per_sample - 1)) as f32;
        let Some(channels) = self.reader.next_frame()? else {
            return Ok(None);
        };
        let kept = channels.iter().take(self.keep);
        Ok(Some(
            kept.map(|c| c.iter().map(|x| *x as f32 * scale).collect())
                .collect(),
        ))
    }
}

/// A whole decoded FLAC file.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedFlac {
    /// The file's header.
    pub info: StreamInfo,
    /// The channels kept, in `[-1.0, 1.0]`.
    pub channels: Vec<Vec<f32>>,
}

/// Decodes a whole file in memory, keeping at most `keep` channels (at least one).
///
/// More than `max_frames` samples in a channel are refused with [`FlacError::LengthMismatch`]: a few bytes of silence can
/// stand for minutes.
pub fn decode_flac(bytes: &[u8], keep: usize, max_frames: u64) -> Result<DecodedFlac, FlacError> {
    let mut reader = FlacReader::open(bytes, keep)?;
    let mut channels = vec![Vec::new(); reader.channels()];
    while let Some(piece) = reader.next_piece()? {
        if reader.reader.position() > max_frames {
            return Err(FlacError::LengthMismatch);
        }
        for (channel, new) in channels.iter_mut().zip(piece) {
            channel.extend(new);
        }
    }
    Ok(DecodedFlac {
        info: reader.info().clone(),
        channels,
    })
}
