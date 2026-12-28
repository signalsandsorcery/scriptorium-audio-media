//! Notes with a length, from note events and back.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use crate::{Event, MAX_TICK, Track, What};

/// A note with a length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Note {
    /// Where it starts.
    pub tick: u64,
    /// How long it is held, in ticks. 0 is allowed.
    pub length: u64,
    /// The channel, 0 to 15.
    pub channel: u8,
    /// The key, 0 to 127.
    pub key: u8,
    /// How fast the key goes down, 1 to 127.
    pub velocity: u8,
    /// How fast it comes up, 0 to 127. 64 if nobody knows.
    pub release: u8,
}

/// The notes of a track, and what did not fit together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes {
    /// The notes, in the order they start.
    pub notes: Vec<Note>,
    /// Notes that nothing ends. They are in `notes`, held to the end of the track.
    pub hung: u64,
    /// Note ends with no note to end. They are nowhere else.
    pub stray: u64,
}

impl Track {
    /// Pair the note events into notes.
    ///
    /// The same key can go down twice on a channel before it comes up, and the format does not say which of the two an end
    /// belongs to. Here it ends the one that started first.
    pub fn notes(&self) -> Notes {
        let mut out = Notes::default();
        let mut down: BTreeMap<(u8, u8), VecDeque<usize>> = BTreeMap::new();
        for event in &self.events {
            match event.what {
                What::NoteOn {
                    channel,
                    key,
                    velocity,
                } => {
                    down.entry((channel, key))
                        .or_default()
                        .push_back(out.notes.len());
                    out.notes.push(Note {
                        tick: event.tick,
                        length: 0,
                        channel,
                        key,
                        velocity,
                        release: 64,
                    });
                }
                What::NoteOff {
                    channel,
                    key,
                    velocity,
                } => match down.get_mut(&(channel, key)).and_then(VecDeque::pop_front) {
                    Some(i) => {
                        let note = &mut out.notes[i];
                        note.length = event.tick.saturating_sub(note.tick);
                        note.release = velocity;
                    }
                    None => out.stray += 1,
                },
                _ => {}
            }
        }
        let last = self.events.last().map_or(0, |event| event.tick);
        for i in down.into_values().flatten() {
            let note = &mut out.notes[i];
            note.length = self.end.max(last).saturating_sub(note.tick);
            out.hung += 1;
        }
        out
    }

    /// Put notes among the events, which must be in order. On the same tick the ends of earlier notes come first, then what
    /// was there before, so that a new sound counts for the notes that start with it, and then the new notes.
    ///
    /// [`Track::notes`] gives them back. Only where notes on the same key and channel overlap can they come back with their
    /// ends exchanged, because the format has no word for which end is whose.
    pub fn add_notes(&mut self, notes: &[Note]) {
        let old = core::mem::take(&mut self.events);
        let mut all: Vec<(u8, Event)> = old.into_iter().map(|event| (1, event)).collect();
        for note in notes {
            let &Note { channel, key, .. } = note;
            let velocity = note.velocity;
            let on = What::NoteOn {
                channel,
                key,
                velocity,
            };
            let velocity = note.release;
            let off = What::NoteOff {
                channel,
                key,
                velocity,
            };
            let end = note.tick.saturating_add(note.length);
            // The end of a note of no length must follow its start.
            let rank = if note.length == 0 { 2 } else { 0 };
            all.push((
                2,
                Event {
                    tick: note.tick,
                    what: on,
                },
            ));
            all.push((
                rank,
                Event {
                    tick: end,
                    what: off,
                },
            ));
        }
        // The sort is stable: what is equal stays in its order.
        all.sort_by_key(|(rank, event)| (event.tick, *rank));
        self.events = all.into_iter().map(|(_, event)| event).collect();
        let last = self.events.last().map_or(0, |event| event.tick);
        self.end = self.end.max(last.min(MAX_TICK));
    }
}
