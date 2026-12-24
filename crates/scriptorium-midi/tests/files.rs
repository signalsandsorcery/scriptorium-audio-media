//! Files made by hand, songs made by chance, and files damaged one byte at a time.

use scriptorium_midi::{
    Event, Faults, File, Format, MAX_TICK, Note, ReadError, Skipped, Song, Time, Track, What, Why,
    WriteError, read, write,
};

fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let length = (data.len() as u32).to_be_bytes();
    [&name[..], &length, data].concat()
}

/// A file of this type with these tracks, at 480 ticks a quarter note.
fn file(format: u8, tracks: &[&[u8]]) -> Vec<u8> {
    let mut out = chunk(b"MThd", &[0, format, 0, tracks.len() as u8, 1, 0xE0]);
    for track in tracks {
        out.extend(chunk(b"MTrk", track));
    }
    out
}

fn on(tick: u64, channel: u8, key: u8, velocity: u8) -> Event {
    let what = What::NoteOn {
        channel,
        key,
        velocity,
    };
    Event { tick, what }
}

fn off(tick: u64, channel: u8, key: u8, velocity: u8) -> Event {
    let what = What::NoteOff {
        channel,
        key,
        velocity,
    };
    Event { tick, what }
}

fn song(format: Format, tracks: Vec<Track>) -> Song {
    Song {
        format,
        time: Time::PerQuarter(480),
        tracks,
    }
}

/// One track with every kind of event, running status, and things to skip.
const EVERYTHING: &[u8] = &[
    0, 0xFF, 0x03, 4, b'B', b'a', b's', b's', // its name
    0, 0xFF, 0x51, 3, 0x07, 0xA1, 0x20, // 500 000 microseconds
    0, 0xFF, 0x58, 4, 7, 3, 24, 8, // 7/8
    0, 0xFF, 0x59, 2, 0, 0, // a key signature
    0, 0xC1, 33, // a program
    0, 0xB1, 7, 100, // a controller
    0, 10, 64, // another, with running status
    0, 0x91, 40, 90, // a note
    0x60, 0xE1, 0, 0x40, // the wheel in the middle
    0x60, 0x7F, 0x7F, // and at the top
    0, 0xD1, 5, // pressure of the channel
    0, 0xA1, 40, 6, // and of the key
    0, 0xF0, 3, 1, 2, 0xF7, // a system exclusive event
    0x83, 0x60, 0x91, 40, 0, // 480 later the note ends, as a note-on with velocity 0
    0, 0x81, 41, 12, // the end of a note that never was
    0x81, 0x40, 0xFF, 0x2F, 0, // 192 later the end
];

fn everything() -> Track {
    let channel = 1;
    let at = |tick, what| Event { tick, what };
    let bend = |tick, value| at(tick, What::Bend { channel, value });
    let control = |controller, value| What::Control {
        channel,
        controller,
        value,
    };
    let meter = What::Meter {
        numerator: 7,
        denominator: 8,
        clocks: 24,
        thirty_seconds: 8,
    };
    let key_pressure = What::KeyPressure {
        channel,
        key: 40,
        value: 6,
    };
    Track {
        events: vec![
            at(0, What::TrackName(b"Bass".to_vec())),
            at(0, What::Tempo(500_000)),
            at(0, meter),
            at(
                0,
                What::Program {
                    channel,
                    program: 33,
                },
            ),
            at(0, control(7, 100)),
            at(0, control(10, 64)),
            on(0, 1, 40, 90),
            bend(96, 0),
            bend(192, 8191),
            at(192, What::ChannelPressure { channel, value: 5 }),
            at(192, key_pressure),
            off(672, 1, 40, 64),
            off(672, 1, 41, 12),
        ],
        end: 864,
    }
}

#[test]
fn every_kind_of_event_is_read_from_bytes_made_by_hand() {
    let found = read(&file(0, &[EVERYTHING])).unwrap();
    assert_eq!(found.song, song(Format::Single, vec![everything()]));
    let skipped = Skipped {
        metas: 1,
        exclusives: 1,
        ..Skipped::default()
    };
    assert_eq!(found.skipped, skipped);
    assert_eq!(found.song.tracks[0].name().as_deref(), Some("Bass"));
}

#[test]
fn a_song_becomes_these_very_bytes() {
    let mut track = Track::default();
    track.add_notes(&[Note {
        tick: 128,
        length: 0x4000,
        channel: 2,
        key: 60,
        velocity: 100,
        release: 64,
    }]);
    track.end = 0x4080;
    let want = file(
        1,
        &[&[
            0x81, 0, 0x92, 60, 100, // 128 is two bytes
            0x81, 0x80, 0, 0x82, 60, 64, // 16 384 is three
            0, 0xFF, 0x2F, 0,
        ]],
    );
    assert_eq!(write(&song(Format::Tracks, vec![track])).unwrap(), want);

    // An event of the same kind and channel as the one before leaves its status out.
    let events = vec![
        on(0, 2, 60, 100),
        on(0, 2, 64, 100),
        off(96, 2, 60, 64),
        off(96, 2, 64, 64),
    ];
    let want = file(
        1,
        &[&[
            0, 0x92, 60, 100, 0, 64, 100, // two keys go down
            0x60, 0x82, 60, 64, 0, 64, 64, // and up
            0, 0xFF, 0x2F, 0,
        ]],
    );
    let chord = Track { events, end: 96 };
    assert_eq!(write(&song(Format::Tracks, vec![chord])).unwrap(), want);
}

#[test]
fn what_is_not_known_is_skipped_by_its_length_and_counted() {
    let end: &[u8] = &[0, 0xFF, 0x2F, 0];
    let mut bytes = chunk(b"MThd", &[0, 1, 0, 2, 1, 0xE0, 9, 9, 9]);
    bytes.extend(chunk(b"MTrk", &[end, &[1, 2]].concat()));
    bytes.extend(chunk(b"XFIH", b"MTrk"));
    let strange = [0, 0xFF, 0x7E, 2, 0xFF, 0x2F, 5, 0xF7, 1, 0x90];
    bytes.extend(chunk(b"MTrk", &[&strange, end].concat()));
    bytes.extend(chunk(b"late", &[]));
    bytes.extend([0; 5]);
    let found = read(&bytes).unwrap();
    let skipped = Skipped {
        metas: 1,
        exclusives: 1,
        chunks: 2,
        bytes: 3 + 2 + 5,
    };
    assert_eq!(found.skipped, skipped);
    assert_eq!(found.song.tracks.len(), 2);
    assert_eq!(found.song.tracks[1].end, 5);
}

#[test]
fn a_tick_can_be_a_part_of_a_film_frame() {
    for frames in [24, 25, 29, 30] {
        let time = Time::Film { frames, ticks: 80 };
        let song = Song {
            time,
            ..song(Format::Tracks, vec![])
        };
        let bytes = write(&song).unwrap();
        assert_eq!(bytes[12..], [0u8.wrapping_sub(frames), 80]);
        assert_eq!(read(&bytes).unwrap().song, song);
    }
}

#[test]
fn a_damaged_file_says_where() {
    let track = |data: &[u8]| read(&file(1, &[data]));
    // The first byte of the track's data.
    let first = 22;
    let end: &[u8] = &[0, 0xFF, 0x2F, 0];
    let with_end = |data: &[u8]| track(&[data, end].concat());
    let cases = [
        (read(b""), 0, Why::NotMidi),
        (read(b"RIFF"), 0, Why::NotMidi),
        (read(b"MThd\0\0"), 6, Why::Truncated),
        (read(&chunk(b"MThd", &[0, 1])), 10, Why::Truncated),
        (read(&file(2, &[end])), 8, Why::Type(2)),
        (read(&chunk(b"MThd", &[0, 1, 0, 0, 0, 0])), 12, Why::Time),
        (read(&chunk(b"MThd", &[0, 1, 0, 0, 0xE5, 1])), 12, Why::Time),
        (read(&chunk(b"MThd", &[0, 1, 0, 0, 0xE8, 0])), 12, Why::Time),
        (track(&[0, 0x90, 60]), first + 3, Why::Truncated),
        (track(&[0]), first + 1, Why::Truncated),
        (with_end(&[0, 60, 1]), first + 1, Why::NoStatus),
        // A meta event ends the running status.
        (
            with_end(&[0, 0x90, 60, 1, 0, 0xFF, 1, 0, 0, 60, 0]),
            first + 9,
            Why::NoStatus,
        ),
        // And so does a system exclusive event.
        (
            with_end(&[0, 0x90, 60, 1, 0, 0xF0, 1, 0xF7, 0, 60, 0]),
            first + 9,
            Why::NoStatus,
        ),
        (with_end(&[0, 0x90, 60, 0x80]), first + 3, Why::Value(0x80)),
        (with_end(&[0, 0xF8]), first + 1, Why::Status(0xF8)),
        (
            with_end(&[0xFF, 0xFF, 0xFF, 0xFF, 0]),
            first,
            Why::LongNumber,
        ),
        (with_end(&[0, 0xFF, 0x51, 2, 1, 1]), first + 3, Why::Length),
        (
            with_end(&[0, 0xFF, 0x51, 3, 0, 0, 0]),
            first + 4,
            Why::Meaning,
        ),
        (
            with_end(&[0, 0xFF, 0x58, 4, 0, 2, 24, 8]),
            first + 4,
            Why::Meaning,
        ),
        (
            with_end(&[0, 0xFF, 0x58, 4, 4, 8, 24, 8]),
            first + 4,
            Why::Meaning,
        ),
        (track(&[0, 0xFF, 0x2F, 1, 0]), first + 3, Why::Length),
        (track(&[0, 0xFF, 1, 0x7F, 0]), first + 4, Why::Truncated),
    ];
    for (i, (found, at, why)) in cases.into_iter().enumerate() {
        assert_eq!(found, Err(ReadError { at, why }), "case {i}");
    }
    // A track that is cut is one, however many the header says.
    let mut more = file(1, &[end]);
    let at = more.len() + 8;
    more.extend(b"MTrk\0\0\0\x09\0");
    let why = Why::Truncated;
    assert_eq!(read(&more), Err(ReadError { at, why }));
    assert_eq!(
        read(&more).unwrap_err().to_string(),
        "the file ends too early (at byte 34)"
    );
    // What is no part of a MIDI file may follow only when every track is there. This one says two and has one: the second
    // could have been in what is left.
    let mut short = file(1, &[end]);
    short[11] = 2;
    let at = short.len() + 8;
    short.extend([0xEE; 10]);
    assert_eq!(read(&short), Err(ReadError { at, why }));
    short[11] = 1;
    assert_eq!(read(&short).unwrap().skipped.bytes, 10);
    // The refusal that a file of a real program is most likely to meet says what such a program does.
    let text = with_end(&[0, 0x90, 60, 1, 0, 0xFF, 1, 0, 0, 60, 0])
        .unwrap_err()
        .to_string();
    assert!(
        text.contains("after a meta or system exclusive event") && text.ends_with("(at byte 31)")
    );
}

#[test]
fn a_song_that_goes_on_beyond_the_last_tick_is_refused() {
    // The longest step and an empty text event, again and again: 7 bytes each.
    let step = [0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 1, 0];
    // After this many the song is 1 048 576 ticks before the last tick.
    let most = 1usize << 20;
    let end: &[u8] = &[0, 0xFF, 0x2F, 0];
    let long = |steps: usize| file(1, &[&[step.repeat(steps).as_slice(), end].concat()]);
    let found = read(&long(most)).unwrap();
    assert_eq!(found.song.tracks[0].end, MAX_TICK - (1 << 20));
    assert_eq!(found.skipped.metas, most as u64);
    // One more is too far, and the place is that step.
    let (at, why) = (22 + 7 * most, Why::TooLong);
    assert_eq!(read(&long(most + 1)), Err(ReadError { at, why }));
}

#[test]
fn a_missing_end_or_a_wrong_number_of_tracks_is_told_and_the_notes_are_read() {
    use Format::{Single, Tracks};
    let end: &[u8] = &[0, 0xFF, 0x2F, 0];
    let note: &[u8] = &[5, 0x90, 60, 1, 9, 0x80, 60, 2];
    let whole: &[u8] = &[note, end].concat();
    let track = || Track {
        events: vec![on(5, 0, 60, 1), off(14, 0, 60, 2)],
        end: 14,
    };
    let empty = Track::default;
    // The file, with this number of tracks in its header.
    let said = |format, tracks: &[&[u8]], count| {
        let mut bytes = file(format, tracks);
        bytes[11] = count;
        bytes
    };
    let cases = [
        (
            said(1, &[note, end], 2),
            1,
            None,
            Tracks,
            vec![track(), empty()],
        ),
        (
            said(1, &[&[], note], 2),
            2,
            None,
            Tracks,
            vec![empty(), track()],
        ),
        (said(1, &[whole], 9), 0, Some(9), Tracks, vec![track()]),
        (
            said(1, &[whole, end], 0),
            0,
            Some(0),
            Tracks,
            vec![track(), empty()],
        ),
        (said(0, &[whole], 2), 0, Some(2), Single, vec![track()]),
        // Type 0 with two tracks is a song of type 1.
        (
            said(0, &[whole, end], 2),
            0,
            Some(2),
            Tracks,
            vec![track(), empty()],
        ),
        (said(0, &[], 0), 0, Some(0), Tracks, vec![]),
    ];
    for (i, (bytes, missing_ends, track_count, format, tracks)) in cases.into_iter().enumerate() {
        let found = read(&bytes).unwrap();
        let faults = Faults {
            missing_ends,
            track_count,
        };
        assert_eq!(found.faults, faults, "case {i}");
        assert_eq!(found.skipped, Skipped::default(), "case {i}");
        assert_eq!(found.song, song(format, tracks), "case {i}");
        // Written again, it is sound.
        let again = read(&write(&found.song).unwrap()).unwrap();
        assert_eq!((again.song, again.faults), (found.song, Faults::default()));
    }
}

#[test]
fn a_note_that_nothing_ends_is_held_to_the_end_and_counted() {
    let track = Track {
        events: vec![
            on(10, 0, 60, 1),
            off(15, 0, 61, 0),
            off(16, 1, 60, 0),
            on(20, 0, 62, 2),
            off(30, 0, 62, 3),
        ],
        end: 100,
    };
    let found = track.notes();
    assert_eq!((found.hung, found.stray), (1, 2));
    let lengths: Vec<_> = found.notes.iter().map(|n| (n.key, n.length)).collect();
    assert_eq!(lengths, [(60, 90), (62, 10)]);
}

#[test]
fn of_equal_notes_that_overlap_the_first_to_start_is_the_first_to_end() {
    let note = |tick, length, velocity| Note {
        tick,
        length,
        channel: 9,
        key: 36,
        velocity,
        release: 64,
    };
    let there_and_back = |notes: &[Note]| {
        let mut track = Track::default();
        track.add_notes(notes);
        let bytes = write(&song(Format::Tracks, vec![track])).unwrap();
        let found = read(&bytes).unwrap().song.tracks[0].notes();
        assert_eq!((found.hung, found.stray), (0, 0));
        found.notes
    };
    // One after the other, overlapping, touching, and with no length: as they were.
    let plain = [
        note(0, 10, 1),
        note(5, 10, 2),
        note(15, 5, 3),
        note(20, 0, 4),
    ];
    assert_eq!(there_and_back(&plain), plain);
    // One inside the other: the ends are exchanged.
    let inside = [note(0, 100, 1), note(10, 5, 2)];
    assert_eq!(there_and_back(&inside), [note(0, 15, 1), note(10, 90, 2)]);
}

#[test]
fn new_notes_come_after_what_is_on_their_tick() {
    let program = What::Program {
        channel: 0,
        program: 5,
    };
    let mut track = Track {
        events: vec![Event {
            tick: 10,
            what: program.clone(),
        }],
        end: 0,
    };
    let note = |tick| Note {
        tick,
        length: 10,
        channel: 0,
        key: 60,
        velocity: 1,
        release: 2,
    };
    track.add_notes(&[note(10), note(0)]);
    let changed = Event {
        tick: 10,
        what: program,
    };
    let want = [
        on(0, 0, 60, 1),
        off(10, 0, 60, 2),
        changed,
        on(10, 0, 60, 1),
        off(20, 0, 60, 2),
    ];
    assert_eq!((&track.events[..], track.end), (&want[..], 20));
}

#[test]
fn a_song_that_cannot_be_written_says_which_event() {
    let one = |events: Vec<Event>, end| {
        write(&song(
            Format::Tracks,
            vec![Track::default(), Track { events, end }],
        ))
    };
    let (track, event) = (1, 1);
    let order = Err(WriteError::Order { track, event });
    assert_eq!(one(vec![on(5, 0, 1, 1), on(4, 0, 1, 1)], 9), order);
    assert_eq!(
        one(vec![on(5, 0, 1, 1), on(MAX_TICK + 1, 0, 1, 1)], 9),
        order
    );
    assert_eq!(one(vec![on(5, 0, 1, 1)], u64::MAX), order);
    let channel = 0;
    let meter = |numerator, denominator| What::Meter {
        numerator,
        denominator,
        clocks: 24,
        thirty_seconds: 8,
    };
    for what in [
        on(0, 16, 1, 1).what,
        on(0, 0, 128, 1).what,
        on(0, 0, 1, 128).what,
        on(0, 0, 1, 0).what,
        What::Bend {
            channel,
            value: 8192,
        },
        What::Bend {
            channel,
            value: -8193,
        },
        What::Bend {
            channel,
            value: i16::MAX,
        },
        What::Tempo(0),
        What::Tempo(1 << 24),
        meter(0, 4),
        meter(4, 0),
        meter(4, 6),
    ] {
        let value = Err(WriteError::Value { track, event });
        assert_eq!(one(vec![on(0, 0, 1, 1), Event { tick: 0, what }], 9), value);
    }
    for time in [
        Time::PerQuarter(0),
        Time::PerQuarter(0x8000),
        Time::Film {
            frames: 26,
            ticks: 1,
        },
        Time::Film {
            frames: 24,
            ticks: 0,
        },
    ] {
        let song = Song {
            time,
            ..song(Format::Tracks, vec![])
        };
        assert_eq!(write(&song), Err(WriteError::Time));
    }
    let two = song(Format::Single, vec![Track::default(); 2]);
    assert_eq!(write(&two), Err(WriteError::TrackCount));
    let many = song(Format::Tracks, vec![Track::default(); 65_536]);
    assert_eq!(write(&many), Err(WriteError::TrackCount));
}

#[test]
fn a_very_long_rest_is_written_too() {
    let events = vec![on(0, 0, 60, 1), on(1 << 30, 0, 60, 1)];
    let end = 1 << 31;
    let song = song(Format::Tracks, vec![Track { events, end }]);
    let found = read(&write(&song).unwrap()).unwrap();
    assert_eq!(found.song, song);
    assert_eq!(found.skipped.metas, 4 + 4);
}

/// Chance, the same at every run.
struct Chance(u64);

impl Chance {
    fn below(&mut self, most: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % most
    }

    fn value(&mut self) -> u8 {
        self.below(128) as u8
    }

    fn what(&mut self) -> What {
        let channel = self.below(16) as u8;
        let (key, value) = (self.value(), self.value());
        match self.below(12) {
            0..3 => on(0, channel, key, value.max(1)).what,
            3..5 => off(0, channel, key, value).what,
            5 => What::KeyPressure {
                channel,
                key,
                value,
            },
            6 => What::Control {
                channel,
                controller: key,
                value,
            },
            7 => What::Program {
                channel,
                program: key,
            },
            8 => What::ChannelPressure { channel, value },
            9 => What::Bend {
                channel,
                value: self.below(16_384) as i16 - 8192,
            },
            10 => What::Tempo(1 + self.below(0xFF_FFFF) as u32),
            _ if key < 64 => What::Meter {
                numerator: 1 + value,
                denominator: 1 << self.below(8),
                clocks: key,
                thirty_seconds: value,
            },
            // Often longer than the 127 bytes that a length of one byte can say.
            _ => What::TrackName((0..3 * u16::from(value)).map(|n| n as u8).collect()),
        }
    }

    fn song(&mut self) -> Song {
        let format = [Format::Single, Format::Tracks][self.below(2) as usize];
        let count = if format == Format::Single {
            1
        } else {
            self.below(6)
        };
        let tracks = (0..count).map(|_| {
            let mut tick = 0;
            let events = (0..self.below(80)).map(|_| {
                // Mostly close together, sometimes far apart, often on the same tick.
                let bits = self.below(29);
                tick += self.below(1 << bits);
                Event {
                    tick,
                    what: self.what(),
                }
            });
            let events = events.collect();
            let end = tick + self.below(1000);
            Track { events, end }
        });
        let tracks = tracks.collect();
        let time = if self.below(4) > 0 {
            Time::PerQuarter(1 + self.below(0x7FFF) as u16)
        } else {
            Time::Film {
                frames: [24, 25, 29, 30][self.below(4) as usize],
                ticks: 1 + self.below(255) as u8,
            }
        };
        Song {
            format,
            time,
            tracks,
        }
    }
}

#[test]
fn songs_made_by_chance_come_back_as_they_were() {
    let mut chance = Chance(0x5EED);
    for n in 0..2000 {
        let song = chance.song();
        let bytes = write(&song).unwrap();
        let skipped = Skipped::default();
        let merged = song.merged();
        let faults = Faults::default();
        let same = File {
            song,
            skipped,
            faults,
        };
        assert_eq!(read(&bytes), Ok(same), "song {n}");
        let bytes = write(&merged).unwrap();
        assert_eq!(read(&bytes).unwrap().song, merged, "song {n} in one track");
    }
}

#[test]
fn notes_made_by_chance_come_back_with_the_same_starts_and_ends() {
    let mut chance = Chance(0xCAFE);
    for n in 0..1000 {
        let mut notes: Vec<Note> = (0..chance.below(60))
            .map(|_| Note {
                tick: chance.below(200),
                length: chance.below(40),
                channel: chance.below(2) as u8,
                key: 60 + chance.below(3) as u8,
                velocity: 1 + chance.below(127) as u8,
                release: 64,
            })
            .collect();
        notes.sort_by_key(|note| note.tick);
        let mut track = Track::default();
        track.add_notes(&notes);
        let bytes = write(&song(Format::Tracks, vec![track])).unwrap();
        let found = read(&bytes).unwrap().song.tracks[0].notes();
        assert_eq!((found.hung, found.stray), (0, 0));
        // By key: the starts are the same, and the ends are the same in order of time.
        for channel in 0..2 {
            for key in 60..63 {
                let of = |notes: &[Note]| {
                    let same = |n: &&Note| (n.channel, n.key) == (channel, key);
                    let mut starts: Vec<_> = notes.iter().filter(same).copied().collect();
                    let mut ends: Vec<_> = starts.iter().map(|n| n.tick + n.length).collect();
                    ends.sort_unstable();
                    starts.iter_mut().for_each(|note| note.length = 0);
                    (starts, ends)
                };
                assert_eq!(of(&found.notes), of(&notes), "song {n}, key {key}");
            }
        }
    }
}

#[test]
fn a_file_with_any_single_byte_changed_is_an_error_or_a_song() {
    let mut chance = Chance(0xB17E);
    let mut several = chance.song();
    while several.tracks.len() < 3 {
        several = chance.song();
    }
    let files = [
        file(0, &[EVERYTHING]),
        write(&song(Format::Tracks, vec![everything(); 2])).unwrap(),
        write(&several).unwrap(),
    ];
    let (mut refused, mut read_all_the_same) = (0, 0);
    for good in files {
        assert!(read(&good).is_ok());
        for at in 0..good.len() {
            // Cut between two tracks, what is there is read, and the fault is told.
            if let Ok(found) = read(&good[..at]) {
                assert!(found.faults.track_count.is_some(), "cut at {at}");
            }
            let mut bad = good.clone();
            for other in 1..=255 {
                bad[at] = good[at] ^ other;
                match read(&bad) {
                    Err(error) => {
                        assert!(error.at <= bad.len());
                        refused += 1;
                    }
                    // Another song, but a sound one: it can be written, and its notes can be paired.
                    Ok(found) => {
                        let bytes = write(&found.song).unwrap();
                        assert_eq!(read(&bytes).unwrap().song, found.song);
                        found
                            .song
                            .tracks
                            .iter()
                            .for_each(|track| drop(track.notes()));
                        read_all_the_same += 1;
                    }
                }
            }
        }
    }
    println!("{refused} changes refused, {read_all_the_same} gave another song");
    assert!(refused > 1000 && read_all_the_same > 1000);
}
