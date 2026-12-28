//! A whole sound file into memory, a piece at a time.

use crate::{DecodeError, Header, SliceSource, decode_frames, parse_header};
use alloc::{vec, vec::Vec};
use core::fmt;
use core::ops::RangeInclusive;

/// What a program takes.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// The sample rates, in Hz.
    pub rates: RangeInclusive<f64>,
    /// The longest sound, in seconds.
    pub seconds: f64,
    /// The most channels to keep, at least one: the first ones of a file that has more.
    pub channels: usize,
}

/// Why a file was not taken. As text it is a sentence for a person.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Refused {
    /// Not a file that this crate reads, or a damaged one.
    File(DecodeError),
    /// A FLAC file. The crate `scriptorium-flac` reads those, and so does this crate's module `flac`, behind the feature of
    /// that name.
    Flac,
    /// A file without sound.
    Empty,
    /// Another sample rate than [`Limits::rates`].
    Rate {
        /// The file's rate, in Hz.
        hertz: f64,
        /// What the program takes.
        rates: RangeInclusive<f64>,
    },
    /// Longer than [`Limits::seconds`].
    TooLong {
        /// The sound's length.
        seconds: f64,
        /// What the program takes.
        most: f64,
    },
    /// The system has no room for the sound.
    NoRoom {
        /// What it would need.
        bytes: u64,
    },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::File(why) => why.fmt(f),
            Refused::Flac => f.write_str("a FLAC file, and only WAV and AIFF are read here"),
            Refused::Empty => f.write_str("there is no sound in it"),
            Refused::Rate { hertz, rates } => {
                write!(
                    f,
                    "{hertz} Hz; {} to {} Hz can be read",
                    rates.start(),
                    rates.end()
                )
            }
            Refused::TooLong { most, .. } if *most >= 120.0 => {
                write!(f, "longer than {} minutes", most / 60.0)
            }
            Refused::TooLong { most, .. } => write!(f, "longer than {most} seconds"),
            Refused::NoRoom { bytes } => write!(
                f,
                "there is no room in memory for its {} MB",
                bytes / 1_000_000
            ),
        }
    }
}

impl core::error::Error for Refused {}

/// A sound in memory.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    /// Its sample rate, in Hz.
    pub sample_rate: f64,
    /// The samples, a list for each channel.
    pub channels: Vec<Vec<f32>>,
    /// NaN and infinite samples, which became 0.
    pub non_finite: u64,
}

/// Reads a WAV or AIFF file that is in memory, a piece at a time, so that a program can draw in between.
///
/// ```
/// use scriptorium_codec::{Limits, Loader, SampleFormat, encode_wav};
///
/// let file = encode_wav(&[vec![0.5f32; 30_000]], 48_000, SampleFormat::I16).unwrap();
/// let limits = Limits { rates: 8_000.0..=192_000.0, seconds: 20.0 * 60.0, channels: 2 };
/// let mut loader = Loader::open(file, &limits).unwrap();
/// while loader.step(12_000) {
///     println!("{} of {} frames", loader.done(), loader.frames());
/// }
/// let sound = loader.finish();
/// assert_eq!((sound.sample_rate, sound.channels[0].len()), (48_000.0, 30_000));
///
/// let refused = Loader::open(b"some text".to_vec(), &limits).err().unwrap();
/// assert_eq!(refused.to_string(), "not a WAV or AIFF file");
/// ```
pub struct Loader {
    bytes: Vec<u8>,
    header: Header,
    sound: Loaded,
}

impl Loader {
    /// Reads the header. The limits are held against what the file has, not against what its header says it has, and before
    /// memory is asked for.
    pub fn open(bytes: Vec<u8>, limits: &Limits) -> Result<Loader, Refused> {
        if bytes.starts_with(b"fLaC") {
            return Err(Refused::Flac);
        }
        let header = parse_header(&mut SliceSource(&bytes)).map_err(Refused::File)?;
        let hertz = header.format.sample_rate;
        if !limits.rates.contains(&hertz) {
            return Err(Refused::Rate {
                hertz,
                rates: limits.rates.clone(),
            });
        }
        if header.frames == 0 {
            return Err(Refused::Empty);
        }
        let seconds = header.frames as f64 / hertz;
        if seconds > limits.seconds {
            return Err(Refused::TooLong {
                seconds,
                most: limits.seconds,
            });
        }
        let kept = header.kept_channels(limits.channels);
        let no_room = |_| Refused::NoRoom {
            bytes: header.frames.saturating_mul(4 * kept as u64),
        };
        let frames =
            usize::try_from(header.frames).map_err(|_| Refused::NoRoom { bytes: u64::MAX })?;
        let mut channels = vec![Vec::new(); kept];
        for channel in &mut channels {
            channel.try_reserve_exact(frames).map_err(no_room)?;
        }
        Ok(Loader {
            bytes,
            header,
            sound: Loaded {
                sample_rate: hertz,
                channels,
                non_finite: 0,
            },
        })
    }

    /// The length of the sound, in frames.
    pub fn frames(&self) -> usize {
        self.header.frames as usize
    }

    /// The frames read so far.
    pub fn done(&self) -> usize {
        self.sound.channels[0].len()
    }

    /// Reads at most `frames` more, and does no work beyond them. True as long as something is left.
    pub fn step(&mut self, frames: usize) -> bool {
        let done = self.done();
        let count = frames.min(self.frames() - done);
        let size = self.header.format.frame_bytes();
        let from = self.header.data_offset as usize + done * size;
        // `parse_header` counts only what the file has, so these bytes are there.
        let Some(bytes) = self.bytes.get(from..from + count * size) else {
            return false;
        };
        let mut outs: Vec<&mut [f32]> = Vec::with_capacity(self.sound.channels.len());
        for channel in &mut self.sound.channels {
            channel.resize(done + count, 0.0);
            outs.push(&mut channel[done..]);
        }
        self.sound.non_finite += decode_frames(&self.header.format, bytes, &mut outs);
        done + count < self.frames()
    }

    /// Reads what is left, and gives the sound.
    pub fn finish(mut self) -> Loaded {
        while self.step(usize::MAX) {}
        self.sound
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(feature = "std"))]
    extern crate std;
    #[cfg(not(feature = "std"))]
    use std::string::ToString;

    use super::*;
    use crate::{SampleFormat, decode, encode_wav};

    const LIMITS: Limits = Limits {
        rates: 8_000.0..=192_000.0,
        seconds: 20.0 * 60.0,
        channels: 2,
    };

    fn refused(bytes: Vec<u8>, limits: &Limits) -> Refused {
        Loader::open(bytes, limits).err().unwrap()
    }

    /// Noise, so that no sample is like another.
    fn noise(seed: u32, frames: usize) -> Vec<f32> {
        let mut x = seed;
        let mut next = || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 16) as f32 / 32_768.0 - 1.0
        };
        (0..frames).map(|_| next()).collect()
    }

    /// Writes another length into the header's `data` chunk.
    fn promise(file: &mut [u8], bytes: u32) {
        let at = file.windows(4).position(|w| w == b"data").unwrap() + 4;
        file[at..at + 4].copy_from_slice(&bytes.to_le_bytes());
    }

    #[test]
    fn in_pieces_of_any_size_it_is_the_file() {
        let sides = [noise(1, 10_007), noise(2, 10_007), noise(3, 10_007)];
        for format in [SampleFormat::I16, SampleFormat::I24, SampleFormat::F32] {
            for channels in 1..=3 {
                let file = encode_wav(&sides[..channels], 44_100, format).unwrap();
                let whole = decode(&file, 2).unwrap();
                for piece in [1_000, 10_007, 4_093, usize::MAX] {
                    let mut loader = Loader::open(file.clone(), &LIMITS).unwrap();
                    assert_eq!((loader.done(), loader.frames()), (0, 10_007));
                    let mut before = 0;
                    loop {
                        let more = loader.step(piece);
                        // No more than the piece, and nothing left out.
                        assert_eq!(loader.done(), piece.saturating_add(before).min(10_007));
                        before = loader.done();
                        assert_eq!(more, before < 10_007);
                        if !more {
                            break;
                        }
                    }
                    assert!(!loader.step(piece), "at the end it stays at the end");
                    let sound = loader.finish();
                    assert_eq!(sound.sample_rate, 44_100.0);
                    assert_eq!(sound.channels.len(), channels.min(2));
                    for (n, channel) in sound.channels.iter().enumerate() {
                        assert_eq!(channel, whole.channel(n));
                    }
                }
            }
        }
    }

    #[test]
    fn finish_reads_what_is_left_and_no_frames_is_no_work() {
        let side = noise(4, 5_000);
        let file = encode_wav(core::slice::from_ref(&side), 48_000, SampleFormat::F32).unwrap();
        let mut loader = Loader::open(file, &LIMITS).unwrap();
        assert!(loader.step(0));
        assert_eq!(loader.done(), 0);
        assert!(loader.step(1_234));
        assert_eq!(loader.finish().channels, [side]);
    }

    #[test]
    fn a_header_that_promises_too_much_costs_nothing() {
        let mut file = encode_wav(&[noise(5, 900)], 48_000, SampleFormat::I16).unwrap();
        for bytes in [u32::MAX, u32::MAX - 15, 0x7fff_ff00] {
            promise(&mut file, bytes);
            // Promised are hours. It is there for a hundredth of a second, and that is what counts for both.
            let limits = Limits {
                seconds: 1.0,
                ..LIMITS
            };
            let loader = Loader::open(file.clone(), &limits).unwrap();
            assert_eq!(loader.frames(), 900);
            assert!(loader.sound.channels[0].capacity() < 2_000);
            assert_eq!(loader.finish().channels[0].len(), 900);
        }
        // One that ends in the middle is read as far as it goes.
        let cut = file[..file.len() / 2].to_vec();
        let whole = Loader::open(file, &LIMITS).unwrap().finish();
        let half = Loader::open(cut, &LIMITS).unwrap().finish();
        let there = half.channels[0].len();
        assert!((400..500).contains(&there));
        assert_eq!(half.channels[0], whole.channels[0][..there]);
    }

    #[test]
    fn each_refusal_has_a_type_and_a_sentence() {
        let wav = |frames, rate| encode_wav(&[vec![0.0; frames]], rate, SampleFormat::I16).unwrap();
        let short = Limits {
            seconds: 1.5,
            ..LIMITS
        };
        let said = [
            (
                refused(b"not a sound at all, but text".to_vec(), &LIMITS),
                Refused::File(DecodeError::NotAudio),
                "not a WAV or AIFF file",
            ),
            (
                refused(b"fLaC and what follows".to_vec(), &LIMITS),
                Refused::Flac,
                "a FLAC file, and only WAV and AIFF are read here",
            ),
            (
                refused(wav(0, 48_000), &LIMITS),
                Refused::Empty,
                "there is no sound in it",
            ),
            (
                refused(wav(9, 4_000), &LIMITS),
                Refused::Rate {
                    hertz: 4_000.0,
                    rates: LIMITS.rates,
                },
                "4000 Hz; 8000 to 192000 Hz can be read",
            ),
            (
                refused(wav(8_000 * 1_200 + 80, 8_000), &LIMITS),
                Refused::TooLong {
                    seconds: 1_200.01,
                    most: 1_200.0,
                },
                "longer than 20 minutes",
            ),
            (
                refused(wav(16_000, 8_000), &short),
                Refused::TooLong {
                    seconds: 2.0,
                    most: 1.5,
                },
                "longer than 1.5 seconds",
            ),
        ];
        for (got, wanted, sentence) in said {
            assert_eq!(got, wanted);
            assert_eq!(got.to_string(), sentence);
        }
        assert_eq!(
            Refused::NoRoom { bytes: 460_800_000 }.to_string(),
            "there is no room in memory for its 460 MB"
        );
        // The longest that is taken, and not one frame more.
        assert!(Loader::open(wav(12_000, 8_000), &short).is_ok());
        assert!(Loader::open(wav(12_001, 8_000), &short).is_err());
    }

    #[test]
    fn what_is_no_number_becomes_silence_and_is_counted() {
        let side = [0.5, f32::NAN, -0.5, f32::INFINITY];
        let mut file =
            encode_wav(&[vec![0.5f32, 0.0, -0.5, 0.0]], 48_000, SampleFormat::F32).unwrap();
        let from = file.len() - 16;
        for (n, x) in side.iter().enumerate() {
            file[from + 4 * n..from + 4 * n + 4].copy_from_slice(&x.to_le_bytes());
        }
        let mut loader = Loader::open(file, &LIMITS).unwrap();
        while loader.step(1) {}
        let sound = loader.finish();
        assert_eq!(
            (sound.non_finite, &sound.channels[0][..]),
            (2, &[0.5, 0.0, -0.5, 0.0][..])
        );
    }
}
