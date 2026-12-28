//! Bytes to a song.

use alloc::vec::Vec;
use core::fmt;

use crate::{Event, Format, MAX_TICK, Song, Time, Track, What};

/// What was in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// The song.
    pub song: Song,
    /// What was there and is not in the song.
    pub skipped: Skipped,
    /// What was wrong with the file without touching its notes.
    pub faults: Faults,
}

/// Faults that real files have and that leave no doubt about the notes. The file is read, and [`write`](crate::write())
/// makes a sound one of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// Tracks that stop without saying that they end. Each ends at its last event.
    pub missing_ends: u64,
    /// The number of tracks in the header, if it is not the number that is there. Those that are there are read. Also a file
    /// of type 0 that does not have exactly one track: its song is [`Format::Tracks`].
    pub track_count: Option<u16>,
}

/// What was skipped. All zero: the song is all there was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skipped {
    /// Meta events of other kinds: texts, lyrics, markers, key signatures and so on.
    pub metas: u64,
    /// System exclusive events.
    pub exclusives: u64,
    /// Parts of the file that are neither the header nor a track.
    pub chunks: u64,
    /// Bytes where nothing should be: at the end of the header, after the end of a track, or after the last part.
    pub bytes: u64,
}

/// Why a file was refused, and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadError {
    /// The byte of the file, counted from 0.
    pub at: usize,
    /// What is wrong there.
    pub why: Why,
}

/// What can be wrong with a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// It does not start with a MIDI header.
    NotMidi,
    /// It says that something is longer than what is left.
    Truncated,
    /// A type other than 0 and 1.
    Type(u16),
    /// The header does not say what a tick is.
    Time,
    /// A number with more than four bytes.
    LongNumber,
    /// A value without the event it belongs to. An event may leave out its kind if it is the kind of the event before
    /// it, but not at the start of a track and not after a meta or system exclusive event. Some programs write the
    /// kind too seldom, and their files are refused here.
    NoStatus,
    /// A kind of event that cannot be in a file.
    Status(u8),
    /// A value above 127 in an event.
    Value(u8),
    /// A tempo, a meter or an end of track with the wrong length.
    Length,
    /// A tempo of 0, or a meter that is none.
    Meaning,
    /// The song goes on beyond [`MAX_TICK`].
    TooLong,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.why {
            Why::NotMidi => write!(f, "not a MIDI file"),
            Why::Truncated => write!(f, "the file ends too early"),
            Why::Type(n) => write!(f, "a MIDI file of type {n}"),
            Why::Time => write!(f, "the header does not say what a tick is"),
            Why::LongNumber => write!(f, "a number with more than four bytes"),
            Why::NoStatus => write!(
                f,
                "an event that does not say what kind it is, at the start of a track or after a meta or system \
                 exclusive event, where the format wants it said (some programs write such files)"
            ),
            Why::Status(n) => write!(f, "an event of the unknown kind {n:#04x}"),
            Why::Value(n) => write!(f, "the value {n} in an event"),
            Why::Length => write!(f, "an event of the wrong length"),
            Why::Meaning => write!(f, "an impossible tempo or meter"),
            Why::TooLong => write!(f, "the song is too long"),
        }?;
        write!(f, " (at byte {})", self.at)
    }
}

impl core::error::Error for ReadError {}

/// Read a standard MIDI file of type 0 or 1.
pub fn read(bytes: &[u8]) -> Result<File, ReadError> {
    let mut file = Bytes { bytes, at: 0 };
    if !bytes.starts_with(b"MThd") {
        return Err(file.wrong(Why::NotMidi));
    }
    file.at = 4;
    let mut header = file.part()?;
    let at = header.at;
    let format = match header.u16()? {
        0 => Format::Single,
        1 => Format::Tracks,
        n => return Err(header.wrong_at(at, Why::Type(n))),
    };
    let said = header.u16()?;
    let time = time(&mut header)?;
    let mut skipped = Skipped {
        bytes: header.left() as u64,
        ..Skipped::default()
    };

    let mut faults = Faults::default();

    let mut tracks = Vec::new();
    while file.left() > 0 {
        let start = file.at;
        let is_track = file.bytes[start..].starts_with(b"MTrk");
        let whole = tracks.len() >= usize::from(said);
        match file.take(4).and_then(|_| file.part()) {
            Ok(mut track) if is_track => {
                tracks.push(read_track(&mut track, &mut skipped, &mut faults)?);
            }
            Ok(_) => skipped.chunks += 1,
            // Every track is there. What follows is no part of a MIDI file.
            Err(_) if whole && !is_track => {
                skipped.bytes += (bytes.len() - start) as u64;
                break;
            }
            Err(error) => return Err(error),
        }
    }
    let single = format == Format::Single && tracks.len() == 1;
    if tracks.len() != usize::from(said) || (format == Format::Single && !single) {
        faults.track_count = Some(said);
    }
    let format = if single {
        Format::Single
    } else {
        Format::Tracks
    };
    let song = Song {
        format,
        time,
        tracks,
    };
    Ok(File {
        song,
        skipped,
        faults,
    })
}

fn time(header: &mut Bytes<'_>) -> Result<Time, ReadError> {
    let at = header.at;
    match header.u16()?.to_be_bytes() {
        [0, 0] => Err(header.wrong_at(at, Why::Time)),
        [high, low] if high < 0x80 => Ok(Time::PerQuarter(u16::from_be_bytes([high, low]))),
        // The frames are written as a negative number.
        [high, ticks] => match high.wrapping_neg() {
            frames @ (24 | 25 | 29 | 30) if ticks > 0 => Ok(Time::Film { frames, ticks }),
            _ => Err(header.wrong_at(at, Why::Time)),
        },
    }
}

fn read_track(
    track: &mut Bytes<'_>,
    skipped: &mut Skipped,
    faults: &mut Faults,
) -> Result<Track, ReadError> {
    let mut events = Vec::new();
    let mut tick = 0u64;
    // The last kind of channel event, which the next may leave out.
    let mut running = None;
    loop {
        let start = track.at;
        if track.left() == 0 {
            faults.missing_ends += 1;
            return Ok(Track { events, end: tick });
        }
        tick += u64::from(track.number()?);
        if tick > MAX_TICK {
            return Err(track.wrong_at(start, Why::TooLong));
        }
        let at = track.at;
        let status = match track.u8()? {
            value if value < 0x80 => {
                track.at = at;
                running.ok_or(track.wrong(Why::NoStatus))?
            }
            status => status,
        };
        let what = match status {
            0x80..=0xEF => {
                running = Some(status);
                Some(channel_event(track, status)?)
            }
            0xFF => {
                running = None;
                let kind = track.u8()?;
                let at = track.at;
                let length = track.number()?;
                let data = track.take(length as usize)?;
                match (kind, data) {
                    (0x2F, []) => {
                        skipped.bytes += track.left() as u64;
                        return Ok(Track { events, end: tick });
                    }
                    (0x03, name) => Some(What::TrackName(name.to_vec())),
                    (0x51, &[a, b, c]) => match u32::from_be_bytes([0, a, b, c]) {
                        0 => return Err(track.wrong_at(at + 1, Why::Meaning)),
                        tempo => Some(What::Tempo(tempo)),
                    },
                    (0x58, &[numerator, power, clocks, thirty_seconds]) => {
                        if numerator == 0 || power > 7 {
                            return Err(track.wrong_at(at + 1, Why::Meaning));
                        }
                        Some(What::Meter {
                            numerator,
                            denominator: 1 << power,
                            clocks,
                            thirty_seconds,
                        })
                    }
                    (0x2F | 0x51 | 0x58, _) => return Err(track.wrong_at(at, Why::Length)),
                    _ => {
                        skipped.metas += 1;
                        None
                    }
                }
            }
            0xF0 | 0xF7 => {
                running = None;
                let length = track.number()?;
                track.take(length as usize)?;
                skipped.exclusives += 1;
                None
            }
            other => return Err(track.wrong_at(at, Why::Status(other))),
        };
        if let Some(what) = what {
            events.push(Event { tick, what });
        }
    }
}

fn channel_event(track: &mut Bytes<'_>, status: u8) -> Result<What, ReadError> {
    let channel = status & 0x0F;
    let first = track.value()?;
    Ok(match status & 0xF0 {
        0xC0 => What::Program {
            channel,
            program: first,
        },
        0xD0 => What::ChannelPressure {
            channel,
            value: first,
        },
        kind => {
            let second = track.value()?;
            match kind {
                0x90 if second > 0 => What::NoteOn {
                    channel,
                    key: first,
                    velocity: second,
                },
                0x80 | 0x90 => What::NoteOff {
                    channel,
                    key: first,
                    velocity: if kind == 0x80 { second } else { 64 },
                },
                0xA0 => What::KeyPressure {
                    channel,
                    key: first,
                    value: second,
                },
                0xB0 => What::Control {
                    channel,
                    controller: first,
                    value: second,
                },
                // Only 0xE0 is left. The low seven bits come first.
                _ => What::Bend {
                    channel,
                    value: (i16::from(second) << 7 | i16::from(first)) - 8192,
                },
            }
        }
    })
}

/// The file up to the end of a part, and a place in it. Nothing reads beyond the end.
struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    fn wrong(&self, why: Why) -> ReadError {
        self.wrong_at(self.at, why)
    }

    fn wrong_at(&self, at: usize, why: Why) -> ReadError {
        ReadError { at, why }
    }

    fn left(&self) -> usize {
        self.bytes.len() - self.at
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], ReadError> {
        if count > self.left() {
            return Err(self.wrong(Why::Truncated));
        }
        let taken = &self.bytes[self.at..self.at + count];
        self.at += count;
        Ok(taken)
    }

    fn u8(&mut self) -> Result<u8, ReadError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ReadError> {
        Ok(u16::from_be_bytes([self.u8()?, self.u8()?]))
    }

    /// A value of an event, 0 to 127.
    fn value(&mut self) -> Result<u8, ReadError> {
        match self.u8()? {
            value if value < 0x80 => Ok(value),
            value => Err(self.wrong_at(self.at - 1, Why::Value(value))),
        }
    }

    /// A number of one to four bytes, seven bits in each. All but the last have the high bit set.
    fn number(&mut self) -> Result<u32, ReadError> {
        let start = self.at;
        let mut number = 0;
        for _ in 0..4 {
            let byte = self.u8()?;
            number = number << 7 | u32::from(byte & 0x7F);
            if byte < 0x80 {
                return Ok(number);
            }
        }
        Err(self.wrong_at(start, Why::LongNumber))
    }

    /// A length of four bytes, and that many bytes as a part of their own. Its places still count from the start of the file.
    fn part(&mut self) -> Result<Bytes<'a>, ReadError> {
        let length = u32::from_be_bytes([self.u8()?, self.u8()?, self.u8()?, self.u8()?]);
        let start = self.at;
        self.take(length as usize)?;
        Ok(Bytes {
            bytes: &self.bytes[..self.at],
            at: start,
        })
    }
}
