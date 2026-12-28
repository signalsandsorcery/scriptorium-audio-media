//! SMF Type 2 (`Format::Independent`) and optional metadata / SysEx round-tripping tests.

use scriptorium_midi::{
    Event, Faults, Format, KeySignature, Note, ReadError, ReadOptions, Skipped, SmpteOffset, Song,
    Time, Track, What, Why, WriteError, read, read_full, read_with_options, write,
};

#[test]
fn smf_type_2_independent_patterns_roundtrip_and_default_read_stays_compatible() {
    let mut pat_a = Track {
        events: vec![
            Event {
                tick: 0,
                what: What::SequenceNumber(1),
            },
            Event {
                tick: 0,
                what: What::TrackName(b"Pattern A - Verse".to_vec()),
            },
            Event {
                tick: 0,
                what: What::Tempo(500_000),
            },
        ],
        end: 960,
    };
    pat_a.add_notes(&[Note {
        tick: 0,
        length: 480,
        channel: 0,
        key: 60,
        velocity: 100,
        release: 64,
    }]);

    let mut pat_b = Track {
        events: vec![
            Event {
                tick: 0,
                what: What::SequenceNumber(2),
            },
            Event {
                tick: 0,
                what: What::TrackName(b"Pattern B - Chorus".to_vec()),
            },
            Event {
                tick: 0,
                what: What::Tempo(400_000),
            },
        ],
        end: 1920,
    };
    pat_b.add_notes(&[Note {
        tick: 240,
        length: 480,
        channel: 1,
        key: 67,
        velocity: 110,
        release: 64,
    }]);

    let song = Song {
        format: Format::Independent,
        time: Time::PerQuarter(480),
        tracks: vec![pat_a, pat_b],
    };

    let bytes = write(&song).unwrap();
    // Header bytes 8..10 must encode SMF Format 2 (`0x0002`).
    assert_eq!(&bytes[8..10], &[0x00, 0x02]);

    // Default `read` still refuses SMF Type 2 with `Why::Type(2)` at byte 8.
    assert_eq!(
        read(&bytes),
        Err(ReadError {
            at: 8,
            why: Why::Type(2)
        })
    );

    // `read_full` round-trips the entire multi-pattern Type 2 song with zero skipped items!
    let full = read_full(&bytes).unwrap();
    assert_eq!(full.song, song);
    assert_eq!(full.skipped, Skipped::default());
    assert_eq!(full.faults, Faults::default());

    // `read_with_options` with `allow_independent: true, keep_metadata: false` reads Type 2 notes
    // while counting the two `SequenceNumber` meta events as skipped!
    let notes_only = read_with_options(
        &bytes,
        ReadOptions {
            allow_independent: true,
            keep_metadata: false,
        },
    )
    .unwrap();
    assert_eq!(notes_only.song.format, Format::Independent);
    assert_eq!(notes_only.skipped.metas, 2);
    assert_eq!(notes_only.song.tracks[0].notes().notes.len(), 1);
    assert_eq!(notes_only.song.tracks[1].notes().notes.len(), 1);
}

#[test]
fn all_metadata_and_sysex_events_roundtrip_and_reset_running_status() {
    let smpte = SmpteOffset {
        fps: 29,
        hours: 1,
        minutes: 23,
        seconds: 45,
        frames: 29,
        subframes: 50,
    };
    let ks_eb_minor = KeySignature {
        sharps_flats: -6,
        minor: true,
    };
    let ks_d_major = KeySignature {
        sharps_flats: 2,
        minor: false,
    };
    let gm_on_sysex = vec![0x7E, 0x7F, 0x09, 0x01, 0xF7];
    let cont_sysex = vec![0x01, 0x02, 0x03, 0xF7];

    let track = Track {
        events: vec![
            Event {
                tick: 0,
                what: What::SequenceNumber(7),
            },
            Event {
                tick: 0,
                what: What::Copyright(b"(C) 2026 Signals & Sorcery".to_vec()),
            },
            Event {
                tick: 0,
                what: What::TrackName(b"Lead Synth".to_vec()),
            },
            Event {
                tick: 0,
                what: What::InstrumentName(b"Prophet-5".to_vec()),
            },
            Event {
                tick: 0,
                what: What::ChannelPrefix(3),
            },
            Event {
                tick: 0,
                what: What::Port(1),
            },
            Event {
                tick: 0,
                what: What::SmpteOffset(smpte),
            },
            Event {
                tick: 0,
                what: What::KeySignature(ks_eb_minor),
            },
            Event {
                tick: 0,
                what: What::SysEx(gm_on_sysex.clone()),
            },
            // Channel event right after SysEx (must write explicit status byte, not running status)
            Event {
                tick: 10,
                what: What::NoteOn {
                    channel: 3,
                    key: 60,
                    velocity: 100,
                },
            },
            Event {
                tick: 120,
                what: What::Marker(b"Intro".to_vec()),
            },
            // Another NoteOn on same channel right after Marker meta event (status reset verified!)
            Event {
                tick: 120,
                what: What::NoteOn {
                    channel: 3,
                    key: 64,
                    velocity: 95,
                },
            },
            Event {
                tick: 240,
                what: What::Lyric(b"La".to_vec()),
            },
            Event {
                tick: 360,
                what: What::CuePoint(b" explosion ".to_vec()),
            },
            Event {
                tick: 360,
                what: What::Text(b"crescendo".to_vec()),
            },
            Event {
                tick: 480,
                what: What::EscapeSysEx(cont_sysex.clone()),
            },
            Event {
                tick: 480,
                what: What::KeySignature(ks_d_major),
            },
            Event {
                tick: 480,
                what: What::NoteOff {
                    channel: 3,
                    key: 60,
                    velocity: 64,
                },
            },
            Event {
                tick: 480,
                what: What::NoteOff {
                    channel: 3,
                    key: 64,
                    velocity: 64,
                },
            },
        ],
        end: 960,
    };

    let song = Song {
        format: Format::Tracks,
        time: Time::PerQuarter(480),
        tracks: vec![track],
    };

    let bytes = write(&song).unwrap();

    // Verify `read` (default) still reads all notes cleanly and counts the 12 extra metas + 2 sysex!
    let minimal = read(&bytes).unwrap();
    assert_eq!(minimal.skipped.metas, 12);
    assert_eq!(minimal.skipped.exclusives, 2);
    assert_eq!(minimal.song.tracks[0].notes().notes.len(), 2);

    // Verify `read_full` round-trips every single event and accessor identically!
    let full = read_full(&bytes).unwrap();
    assert_eq!(full.song, song);
    assert_eq!(full.skipped, Skipped::default());
    assert_eq!(full.faults, Faults::default());

    let t = &full.song.tracks[0];
    assert_eq!(t.name().as_deref(), Some("Lead Synth"));
    assert_eq!(t.instrument_name().as_deref(), Some("Prophet-5"));
    assert_eq!(t.copyright().as_deref(), Some("(C) 2026 Signals & Sorcery"));
    assert_eq!(t.markers(), vec![(120, "Intro".to_owned())]);
    assert_eq!(t.cue_points(), vec![(360, " explosion ".to_owned())]);
    assert_eq!(t.lyrics(), vec![(240, "La".to_owned())]);
    assert_eq!(
        t.key_signatures(),
        vec![(0, ks_eb_minor), (480, ks_d_major)]
    );
    assert_eq!(t.smpte_offset(), Some((0, smpte)));
    assert_eq!(
        t.sysex_events(),
        vec![(0, gm_on_sysex.as_slice()), (480, cont_sysex.as_slice())]
    );
}

#[test]
fn invalid_metadata_values_are_rejected_by_write_and_read_full() {
    let bad_events = [
        What::ChannelPrefix(16),
        What::Port(128),
        What::KeySignature(KeySignature {
            sharps_flats: -8,
            minor: false,
        }),
        What::KeySignature(KeySignature {
            sharps_flats: 8,
            minor: true,
        }),
        What::SmpteOffset(SmpteOffset {
            fps: 27,
            hours: 0,
            minutes: 0,
            seconds: 0,
            frames: 0,
            subframes: 0,
        }),
        What::SmpteOffset(SmpteOffset {
            fps: 24,
            hours: 24,
            minutes: 0,
            seconds: 0,
            frames: 0,
            subframes: 0,
        }),
        What::SmpteOffset(SmpteOffset {
            fps: 24,
            hours: 0,
            minutes: 0,
            seconds: 0,
            frames: 24,
            subframes: 0,
        }),
        What::SmpteOffset(SmpteOffset {
            fps: 30,
            hours: 0,
            minutes: 0,
            seconds: 0,
            frames: 0,
            subframes: 100,
        }),
    ];

    for what in bad_events {
        let s = Song {
            format: Format::Tracks,
            time: Time::PerQuarter(480),
            tracks: vec![Track {
                events: vec![Event { tick: 0, what }],
                end: 0,
            }],
        };
        assert_eq!(
            write(&s),
            Err(WriteError::Value { track: 0, event: 0 }),
            "{s:?}"
        );
    }

    // Malformed key signature (sharps_flats = 9) in raw SMF bytes is rejected by `read_full`.
    let mut raw = b"MThd\0\0\0\x06\0\x02\0\x01\x01\xE0MTrk\0\0\0\x0A".to_vec();
    raw.extend_from_slice(&[0, 0xFF, 0x59, 2, 9, 0, 0, 0xFF, 0x2F, 0]);
    assert!(matches!(
        read_full(&raw),
        Err(ReadError {
            why: Why::Meaning,
            ..
        })
    ));
}
