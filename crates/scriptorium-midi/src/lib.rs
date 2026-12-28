//! Standard MIDI files, read and written.
//!
//! [`read`] turns the bytes of a `.mid` file into a [`Song`]: tracks of events, each at a whole number of ticks. [`write()`]
//! turns a song into bytes, and reading those gives the same song. [`Track::notes`] pairs the note events into notes with
//! a length, for a piano roll, and [`Track::add_notes`] goes the other way.
//!
//! ```
//! use scriptorium_midi::{Event, Format, Note, Song, Time, Track, What, read, write};
//!
//! let mut track = Track::default();
//! track.events.push(Event { tick: 0, what: What::Tempo(500_000) }); // 120 beats a minute
//! track.add_notes(&[Note { tick: 0, length: 480, channel: 0, key: 60, velocity: 100, release: 64 }]);
//! let song = Song { format: Format::Tracks, time: Time::PerQuarter(480), tracks: vec![track] };
//!
//! let file = read(&write(&song)?)?;
//! assert_eq!(file.song, song);
//! assert_eq!(file.song.tracks[0].notes().notes[0].key, 60);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # The format
//!
//! It is described in "Standard MIDI Files" 1.0, document RP-001 of the MIDI Association
//! (<https://midi.org/standard-midi-files-specification>): the parts of a file, numbers of one to four bytes, a status
//! that the next event may leave out, and the events for tempo, meter and the end of a track.
//!
//! # What is not kept
//!
//! Key signatures, lyrics, markers, other texts, ports, sequence numbers and system exclusive data are skipped by their
//! length and counted in [`Skipped`], and so is anything the format may gain later. Files of type 2, which hold songs that
//! have nothing to do with each other, are refused.
//!
//! # Damaged files
//!
//! Many files lack the end of a track or name a wrong number of tracks. That leaves no doubt about the notes, so they are
//! read, and [`Faults`] says what was wrong.
//!
//! Any other damage gives a [`ReadError`] with the byte it was found at, never a panic and never half a song. No number in the
//! file reserves memory: an event is stored only when its bytes were there.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/crest.svg",
    html_favicon_url = "https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/favicon.svg"
)]

extern crate alloc;

use alloc::string::String;
use alloc::{vec, vec::Vec};

mod notes;
mod read;
mod write;

pub use notes::{Note, Notes};
pub use read::{
    Faults, File, ReadError, ReadOptions, Skipped, Why, read, read_full, read_with_options,
};
pub use write::{WriteError, write};

/// The last tick a song can reach. At 32 767 ticks a quarter note and 1000 quarter notes a minute this is sixteen years.
pub const MAX_TICK: u64 = 1 << 48;

/// The longest step from one event to the next that the format can name.
const MAX_STEP: u64 = 0x0FFF_FFFF;

/// A song: tracks that play together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Song {
    /// One track, or several.
    pub format: Format,
    /// What a tick is.
    pub time: Time,
    /// The tracks. By custom the tempo and the meter are in the first.
    pub tracks: Vec<Track>,
}

/// The type of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Type 0: exactly one track, with every channel in it.
    Single,
    /// Type 1: tracks that start together.
    Tracks,
    /// Type 2: independent tracks (separate patterns or sequences).
    Independent,
}

/// What a tick is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Time {
    /// This many ticks are a quarter note, 1 to 32 767. How long one takes is said by [`What::Tempo`]; before the first
    /// it is 500 000 microseconds.
    PerQuarter(u16),
    /// Ticks of a film clock. The tempo does not matter.
    Film {
        /// Frames a second: 24, 25, 29 or 30. 29 stands for 29.97, which is 30 000 frames in 1001 seconds.
        frames: u8,
        /// Ticks in a frame, 1 to 255.
        ticks: u8,
    },
}

/// One track.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    /// The events, by tick. Events on the same tick happen in their order here.
    pub events: Vec<Event>,
    /// Where the track ends, which can be later than its last event. If it is earlier, [`write()`] ends the track at the last
    /// event.
    pub end: u64,
}

/// Something that happens at a tick, counted from the start of the song.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// The tick, at most [`MAX_TICK`].
    pub tick: u64,
    /// What happens.
    pub what: What,
}

/// Musical key signature (`0xFF 0x59` meta event).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeySignature {
    /// Number of sharps (`1..=7`), flats (`-7..=-1`), or `0` (C major / A minor).
    pub sharps_flats: i8,
    /// `true` for a minor key, `false` for a major key.
    pub minor: bool,
}

/// SMPTE start-time offset of a track (`0xFF 0x54` meta event).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmpteOffset {
    /// Frame rate (`24`, `25`, `29` for 29.97 drop-frame, or `30`).
    pub fps: u8,
    /// Hours (`0..=23`).
    pub hours: u8,
    /// Minutes (`0..=59`).
    pub minutes: u8,
    /// Seconds (`0..=59`).
    pub seconds: u8,
    /// Frame within the second (`0..fps`, or `0..=29` for `fps == 29`).
    pub frames: u8,
    /// Fractional frame in hundredths (`0..=99`).
    pub subframes: u8,
}

/// What an event does. Channels are 0 to 15. Keys, controllers, programs and values are 0 to 127.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// A key goes down.
    NoteOn {
        /// The channel.
        channel: u8,
        /// The key. 60 is the C in the middle of a piano.
        key: u8,
        /// How fast, 1 to 127.
        velocity: u8,
    },
    /// A key comes up. A note-on with velocity 0 in a file means the same and is read as a release at 64.
    NoteOff {
        /// The channel.
        channel: u8,
        /// The key.
        key: u8,
        /// How fast it comes up.
        velocity: u8,
    },
    /// A key that is down is pressed harder or softer.
    KeyPressure {
        /// The channel.
        channel: u8,
        /// The key.
        key: u8,
        /// How hard.
        value: u8,
    },
    /// A controller moves.
    Control {
        /// The channel.
        channel: u8,
        /// Which controller: 1 is the modulation wheel, 7 the volume, 64 the pedal.
        controller: u8,
        /// Its new value.
        value: u8,
    },
    /// Another sound for the channel.
    Program {
        /// The channel.
        channel: u8,
        /// The sound, counted from 0.
        program: u8,
    },
    /// All keys of the channel are pressed harder or softer.
    ChannelPressure {
        /// The channel.
        channel: u8,
        /// How hard.
        value: u8,
    },
    /// The pitch wheel moves.
    Bend {
        /// The channel.
        channel: u8,
        /// −8192 to 8191. 0 is the middle.
        value: i16,
    },
    /// How long a quarter note is from here on, in microseconds: 1 to 16 777 215. 500 000 is 120 beats a minute.
    Tempo(u32),
    /// The meter from here on.
    Meter {
        /// Beats in a bar, at least 1.
        numerator: u8,
        /// The note that is a beat: 1, 2, 4 and so on up to 128.
        denominator: u8,
        /// How often a metronome clicks, in 24ths of a quarter note. 24 is usual.
        clocks: u8,
        /// Written 32nd notes in a quarter note. 8 is usual.
        thirty_seconds: u8,
    },
    /// The track's name. The format does not say in which alphabet, so these are the bytes of the file.
    TrackName(Vec<u8>),
    /// Sequence number (`0xFF 0x00`), often used to number independent patterns in [`Format::Independent`].
    SequenceNumber(u16),
    /// Free-form text (`0xFF 0x01`).
    Text(Vec<u8>),
    /// Copyright notice (`0xFF 0x02`).
    Copyright(Vec<u8>),
    /// Instrument name (`0xFF 0x04`).
    InstrumentName(Vec<u8>),
    /// Sung lyric syllable or line (`0xFF 0x05`).
    Lyric(Vec<u8>),
    /// Arrangement or rehearsal marker (`0xFF 0x06`).
    Marker(Vec<u8>),
    /// Cue point description (`0xFF 0x07`).
    CuePoint(Vec<u8>),
    /// MIDI channel prefix (`0xFF 0x20`, `0..=15`).
    ChannelPrefix(u8),
    /// MIDI output port (`0xFF 0x21`, `0..=127`).
    Port(u8),
    /// SMPTE start-time offset (`0xFF 0x54`).
    SmpteOffset(SmpteOffset),
    /// Musical key signature (`0xFF 0x59`).
    KeySignature(KeySignature),
    /// System Exclusive message (`0xF0 <len> <data>`).
    SysEx(Vec<u8>),
    /// Escaped or continuation System Exclusive packet (`0xF7 <len> <data>`).
    EscapeSysEx(Vec<u8>),
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<Event>() == 40);

impl Track {
    /// The first name in the track. Bytes that are not UTF-8 are replaced by `�`.
    pub fn name(&self) -> Option<String> {
        self.events.iter().find_map(|event| match &event.what {
            What::TrackName(name) => Some(String::from_utf8_lossy(name).into_owned()),
            _ => None,
        })
    }

    /// The first instrument name in the track, as lossy UTF-8.
    pub fn instrument_name(&self) -> Option<String> {
        self.events.iter().find_map(|event| match &event.what {
            What::InstrumentName(name) => Some(String::from_utf8_lossy(name).into_owned()),
            _ => None,
        })
    }

    /// The first copyright notice in the track, as lossy UTF-8.
    pub fn copyright(&self) -> Option<String> {
        self.events.iter().find_map(|event| match &event.what {
            What::Copyright(text) => Some(String::from_utf8_lossy(text).into_owned()),
            _ => None,
        })
    }

    /// All markers (`(tick, text)`) in the track, as lossy UTF-8.
    pub fn markers(&self) -> Vec<(u64, String)> {
        self.events
            .iter()
            .filter_map(|event| match &event.what {
                What::Marker(text) => {
                    Some((event.tick, String::from_utf8_lossy(text).into_owned()))
                }
                _ => None,
            })
            .collect()
    }

    /// All cue points (`(tick, text)`) in the track, as lossy UTF-8.
    pub fn cue_points(&self) -> Vec<(u64, String)> {
        self.events
            .iter()
            .filter_map(|event| match &event.what {
                What::CuePoint(text) => {
                    Some((event.tick, String::from_utf8_lossy(text).into_owned()))
                }
                _ => None,
            })
            .collect()
    }

    /// All lyric events (`(tick, text)`) in the track, as lossy UTF-8.
    pub fn lyrics(&self) -> Vec<(u64, String)> {
        self.events
            .iter()
            .filter_map(|event| match &event.what {
                What::Lyric(text) => Some((event.tick, String::from_utf8_lossy(text).into_owned())),
                _ => None,
            })
            .collect()
    }

    /// All key signature changes (`(tick, KeySignature)`) in the track.
    pub fn key_signatures(&self) -> Vec<(u64, KeySignature)> {
        self.events
            .iter()
            .filter_map(|event| match event.what {
                What::KeySignature(ks) => Some((event.tick, ks)),
                _ => None,
            })
            .collect()
    }

    /// The first SMPTE offset (`(tick, SmpteOffset)`) in the track, if present.
    pub fn smpte_offset(&self) -> Option<(u64, SmpteOffset)> {
        self.events.iter().find_map(|event| match event.what {
            What::SmpteOffset(s) => Some((event.tick, s)),
            _ => None,
        })
    }

    /// All System Exclusive payloads (`(tick, bytes)`) in the track (`0xF0` and `0xF7` packets).
    pub fn sysex_events(&self) -> Vec<(u64, &[u8])> {
        self.events
            .iter()
            .filter_map(|event| match &event.what {
                What::SysEx(data) | What::EscapeSysEx(data) => Some((event.tick, data.as_slice())),
                _ => None,
            })
            .collect()
    }
}

impl Song {
    /// The same song in one track, for [`Format::Single`]. Events on the same tick keep the order of their tracks. Nothing is
    /// dropped, but which track an event came from is lost.
    pub fn merged(&self) -> Song {
        let mut events: Vec<Event> = self
            .tracks
            .iter()
            .flat_map(|track| track.events.iter().cloned())
            .collect();
        events.sort_by_key(|event| event.tick);
        Song {
            format: Format::Single,
            time: self.time,
            tracks: vec![Track {
                events,
                end: self.tracks.iter().map(|t| t.end).max().unwrap_or(0),
            }],
        }
    }
}
