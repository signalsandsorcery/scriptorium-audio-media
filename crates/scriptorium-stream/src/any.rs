//! Format-sniffing streaming frame source over WAV, RF64, BW64, AIFF, AIFF-C, QOA, and FLAC.

use crate::file::FileFrames;
#[cfg(feature = "flac")]
use crate::flac::FlacFrames;
use crate::qoa::QoaFrames;
use crate::source::{Frames, Info, StreamError};
use scriptorium_codec::{DecodeError, Source};

/// Unified streaming [`Frames`] dispatcher over WAV, RF64, BW64, AIFF, AIFF-C, QOA, and
/// (with the `flac` feature) FLAC.
///
/// Inspects the leading 4-byte container magic (`RIFF`/`RF64`/`BW64`/`FORM`, `qoaf`, or `fLaC`)
/// so callers can stream any supported audio format identically through [`crate::stream`].
#[non_exhaustive]
pub enum AnyFrames<B: Source> {
    /// WAV, RF64, BW64, AIFF, or AIFF-C container.
    Pcm(FileFrames<B>),
    /// QOA ("Quite OK Audio") stream.
    Qoa(QoaFrames<B>),
    /// FLAC (`fLaC`) stream.
    #[cfg(feature = "flac")]
    Flac(FlacFrames<B>),
}

impl<B: Source> AnyFrames<B> {
    /// Opens a WAV, RF64, BW64, AIFF, AIFF-C, QOA, or (with `flac`) FLAC source by inspecting
    /// its leading 4 magic bytes.
    ///
    /// `max_channels` is `1..=8`: the first channels are kept. `read_bytes` is forwarded to
    /// [`FileFrames::open`] for PCM containers (`DEFAULT_READ_BYTES` is recommended).
    /// On error (including [`StreamError::NotYet`] on [`crate::Pieces`]), the source is returned.
    pub fn open(
        mut bytes: B,
        max_channels: usize,
        read_bytes: usize,
    ) -> Result<Self, (B, StreamError)> {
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
        match &magic {
            b"RIFF" | b"RF64" | b"BW64" | b"FORM" => {
                FileFrames::open(bytes, max_channels, read_bytes).map(Self::Pcm)
            }
            b"qoaf" => QoaFrames::open(bytes, max_channels).map(Self::Qoa),
            #[cfg(feature = "flac")]
            b"fLaC" => FlacFrames::open(bytes, max_channels).map(Self::Flac),
            _ => Err((bytes, StreamError::Codec(DecodeError::NotAudio))),
        }
    }

    /// Mutable access to the underlying byte source (e.g. to push newly arrived network [`crate::Pieces`]).
    pub fn bytes_mut(&mut self) -> &mut B {
        match self {
            Self::Pcm(f) => f.bytes_mut(),
            Self::Qoa(q) => q.bytes_mut(),
            #[cfg(feature = "flac")]
            Self::Flac(fl) => fl.bytes_mut(),
        }
    }
}

impl<B: Source> Frames for AnyFrames<B> {
    fn info(&self) -> Info {
        match self {
            Self::Pcm(f) => f.info(),
            Self::Qoa(q) => q.info(),
            #[cfg(feature = "flac")]
            Self::Flac(fl) => fl.info(),
        }
    }

    fn preferred(&self) -> usize {
        match self {
            Self::Pcm(f) => f.preferred(),
            Self::Qoa(q) => q.preferred(),
            #[cfg(feature = "flac")]
            Self::Flac(fl) => fl.preferred(),
        }
    }

    fn read(&mut self, frame: u64, outs: &mut [&mut [f32]]) -> Result<(), StreamError> {
        match self {
            Self::Pcm(f) => f.read(frame, outs),
            Self::Qoa(q) => q.read(frame, outs),
            #[cfg(feature = "flac")]
            Self::Flac(fl) => fl.read(frame, outs),
        }
    }
}
