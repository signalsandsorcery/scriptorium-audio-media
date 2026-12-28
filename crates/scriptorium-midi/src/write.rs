//! A song to bytes.

use alloc::vec::Vec;
use core::fmt;

use crate::{Event, Format, MAX_STEP, MAX_TICK, Song, Time, Track, What};

/// Why a song cannot be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteError {
    /// More than 65 535 tracks, or [`Format::Single`] without exactly one.
    TrackCount,
    /// A [`Time`] outside what its documentation allows.
    Time,
    /// This event of this track is earlier than the one before it, or later than [`MAX_TICK`]. The end of the track counts
    /// as the event after the last.
    Order {
        /// The track, counted from 0.
        track: usize,
        /// The event, counted from 0.
        event: usize,
    },
    /// This event of this track has a value outside what [`What`] allows.
    Value {
        /// The track, counted from 0.
        track: usize,
        /// The event, counted from 0.
        event: usize,
    },
    /// This track is longer than 4 GB.
    TooLarge {
        /// The track, counted from 0.
        track: usize,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrackCount => write!(f, "a number of tracks that this type cannot have"),
            Self::Time => write!(f, "an impossible length of a tick"),
            Self::Order { track, event } => {
                write!(f, "event {event} of track {track} is out of order")
            }
            Self::Value { track, event } => {
                write!(f, "event {event} of track {track} has an impossible value")
            }
            Self::TooLarge { track } => write!(f, "track {track} is too large"),
        }
    }
}

impl core::error::Error for WriteError {}

/// Write a song as a standard MIDI file. [`read`](crate::read()) gives the same song back, with one exception: a track
/// whose end is earlier than its last event comes back ending at that event.
///
/// Where nothing happens for longer than the format can say in one step (268 435 455 ticks), an empty text event is put
/// in between, which [`read`](crate::read()) counts as skipped.
pub fn write(song: &Song) -> Result<Vec<u8>, WriteError> {
    let count = u16::try_from(song.tracks.len()).map_err(|_| WriteError::TrackCount)?;
    let format = match song.format {
        Format::Single if count != 1 => return Err(WriteError::TrackCount),
        Format::Single => 0u16,
        Format::Tracks => 1,
        Format::Independent => 2,
    };
    let time = match song.time {
        Time::PerQuarter(ticks @ 1..=0x7FFF) => ticks.to_be_bytes(),
        Time::Film {
            frames: frames @ (24 | 25 | 29 | 30),
            ticks: ticks @ 1..,
        } => [frames.wrapping_neg(), ticks],
        _ => return Err(WriteError::Time),
    };
    let mut out = b"MThd\0\0\0\x06".to_vec();
    out.extend(format.to_be_bytes());
    out.extend(count.to_be_bytes());
    out.extend(time);
    for (number, track) in song.tracks.iter().enumerate() {
        out.extend(b"MTrk\0\0\0\0");
        let start = out.len();
        write_track(&mut out, track, number)?;
        let length =
            u32::try_from(out.len() - start).map_err(|_| WriteError::TooLarge { track: number })?;
        out[start - 4..start].copy_from_slice(&length.to_be_bytes());
    }
    Ok(out)
}

fn write_track(out: &mut Vec<u8>, track: &Track, number: usize) -> Result<(), WriteError> {
    let mut now = 0;
    let mut running = None;
    for (i, Event { tick, what }) in track.events.iter().enumerate() {
        let order = WriteError::Order {
            track: number,
            event: i,
        };
        step(out, &mut now, *tick, &mut running).ok_or(order)?;
        let value = WriteError::Value {
            track: number,
            event: i,
        };
        put(out, what, &mut running).ok_or(value)?;
    }
    let order = WriteError::Order {
        track: number,
        event: track.events.len(),
    };
    let end = track.end.max(now);
    step(out, &mut now, end, &mut running).ok_or(order)?;
    out.extend([0xFF, 0x2F, 0]);
    Ok(())
}

/// Go on to `tick`. `None` if that is back in time or too far.
fn step(out: &mut Vec<u8>, now: &mut u64, tick: u64, running: &mut Option<u8>) -> Option<()> {
    if tick > MAX_TICK {
        return None;
    }
    let mut left = tick.checked_sub(*now)?;
    while left > MAX_STEP {
        put_number(out, MAX_STEP as u32);
        out.extend([0xFF, 0x01, 0]);
        *running = None;
        left -= MAX_STEP;
    }
    put_number(out, left as u32);
    *now = tick;
    Some(())
}

/// Write an event without its time. `None` if a value is outside its range.
fn put(out: &mut Vec<u8>, what: &What, running: &mut Option<u8>) -> Option<()> {
    let (kind, channel, first, second) = match *what {
        What::NoteOff {
            channel,
            key,
            velocity,
        } => (0x80, channel, key, Some(velocity)),
        // With velocity 0 it would be read as the end of a note.
        What::NoteOn { velocity: 0, .. } => return None,
        What::NoteOn {
            channel,
            key,
            velocity,
        } => (0x90, channel, key, Some(velocity)),
        What::KeyPressure {
            channel,
            key,
            value,
        } => (0xA0, channel, key, Some(value)),
        What::Control {
            channel,
            controller,
            value,
        } => (0xB0, channel, controller, Some(value)),
        What::Program { channel, program } => (0xC0, channel, program, None),
        What::ChannelPressure { channel, value } => (0xD0, channel, value, None),
        What::Bend { channel, value } => {
            let wheel = u16::try_from(value.checked_add(8192)?).ok()?;
            // The high part is checked below with the other values.
            let high = u8::try_from(wheel >> 7).ok()?;
            (0xE0, channel, (wheel & 0x7F) as u8, Some(high))
        }
        What::Tempo(tempo) => {
            let [0, bytes @ ..] = tempo.to_be_bytes() else {
                return None;
            };
            return (tempo > 0).then(|| put_meta(out, 0x51, &bytes, running));
        }
        What::Meter {
            numerator,
            denominator,
            clocks,
            thirty_seconds,
        } => {
            if numerator == 0 || !denominator.is_power_of_two() {
                return None;
            }
            let power = denominator.trailing_zeros() as u8;
            let bytes = [numerator, power, clocks, thirty_seconds];
            put_meta(out, 0x58, &bytes, running);
            return Some(());
        }
        What::TrackName(ref name) => {
            if name.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x03, name, running);
            return Some(());
        }
        What::SequenceNumber(seq) => {
            put_meta(out, 0x00, &seq.to_be_bytes(), running);
            return Some(());
        }
        What::Text(ref text) => {
            if text.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x01, text, running);
            return Some(());
        }
        What::Copyright(ref text) => {
            if text.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x02, text, running);
            return Some(());
        }
        What::InstrumentName(ref name) => {
            if name.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x04, name, running);
            return Some(());
        }
        What::Lyric(ref text) => {
            if text.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x05, text, running);
            return Some(());
        }
        What::Marker(ref text) => {
            if text.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x06, text, running);
            return Some(());
        }
        What::CuePoint(ref text) => {
            if text.len() as u64 > MAX_STEP {
                return None;
            }
            put_meta(out, 0x07, text, running);
            return Some(());
        }
        What::ChannelPrefix(ch) => {
            if ch > 15 {
                return None;
            }
            put_meta(out, 0x20, &[ch], running);
            return Some(());
        }
        What::Port(port) => {
            if port > 127 {
                return None;
            }
            put_meta(out, 0x21, &[port], running);
            return Some(());
        }
        What::SmpteOffset(s) => {
            let rate_bits = match s.fps {
                24 => 0u8,
                25 => 1,
                29 => 2,
                30 => 3,
                _ => return None,
            };
            let max_frame = if s.fps == 29 { 29 } else { s.fps - 1 };
            if s.hours > 23
                || s.minutes > 59
                || s.seconds > 59
                || s.frames > max_frame
                || s.subframes > 99
            {
                return None;
            }
            let bytes = [
                (rate_bits << 5) | s.hours,
                s.minutes,
                s.seconds,
                s.frames,
                s.subframes,
            ];
            put_meta(out, 0x54, &bytes, running);
            return Some(());
        }
        What::KeySignature(ks) => {
            if !(-7..=7).contains(&ks.sharps_flats) {
                return None;
            }
            put_meta(
                out,
                0x59,
                &[ks.sharps_flats as u8, u8::from(ks.minor)],
                running,
            );
            return Some(());
        }
        What::SysEx(ref data) => {
            if data.len() as u64 > MAX_STEP {
                return None;
            }
            *running = None;
            out.push(0xF0);
            put_number(out, data.len() as u32);
            out.extend(data);
            return Some(());
        }
        What::EscapeSysEx(ref data) => {
            if data.len() as u64 > MAX_STEP {
                return None;
            }
            *running = None;
            out.push(0xF7);
            put_number(out, data.len() as u32);
            out.extend(data);
            return Some(());
        }
    };
    if channel > 15 || first > 127 || second.is_some_and(|value| value > 127) {
        return None;
    }
    let status = kind | channel;
    if *running != Some(status) {
        out.push(status);
        *running = Some(status);
    }
    out.push(first);
    out.extend(second);
    Some(())
}

fn put_meta(out: &mut Vec<u8>, kind: u8, data: &[u8], running: &mut Option<u8>) {
    *running = None;
    out.extend([0xFF, kind]);
    put_number(out, data.len() as u32);
    out.extend(data);
}

/// Seven bits in a byte, the highest first. All but the last have the high bit set.
fn put_number(out: &mut Vec<u8>, number: u32) {
    for shift in [21, 14, 7] {
        if number >> shift > 0 {
            out.push((number >> shift) as u8 | 0x80);
        }
    }
    out.push(number as u8 & 0x7F);
}
