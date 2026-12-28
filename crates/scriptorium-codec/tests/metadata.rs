//! Hardware sampler (`smpl`, `INST` + `MARK`), cue-point (`cue `, `LIST`/`adtl` `labl`, `MARK`),
//! and Broadcast Wave Format (`bext`) metadata extraction across WAV, RF64/BW64, and AIFF/AIFF-C.

use scriptorium_codec::{
    AudioMetadata, BroadcastInfo, CuePoint, DecodeError, LoopKind, SampleLoop, SamplerInfo,
    SliceSource, parse_metadata,
};

fn le_chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn be_chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = id.to_vec();
    out.extend((body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    if body.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn wav_container(chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    for c in chunks {
        body.extend_from_slice(c);
    }
    le_chunk(b"RIFF", &body)
}

fn form_container(kind: &[u8; 4], chunks: &[Vec<u8>]) -> Vec<u8> {
    let mut body = kind.to_vec();
    for c in chunks {
        body.extend_from_slice(c);
    }
    be_chunk(b"FORM", &body)
}

fn make_smpl(
    unity_note: u32,
    pitch_fraction: u32,
    smpte_format: u32,
    smpte_offset: u32,
    loops: &[(u32, u32, u32, u32, u32, u32)],
) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(0u32.to_le_bytes()); // manufacturer
    b.extend(0u32.to_le_bytes()); // product
    b.extend(20_833u32.to_le_bytes()); // sample period
    b.extend(unity_note.to_le_bytes());
    b.extend(pitch_fraction.to_le_bytes());
    b.extend(smpte_format.to_le_bytes());
    b.extend(smpte_offset.to_le_bytes());
    b.extend((loops.len() as u32).to_le_bytes());
    b.extend(0u32.to_le_bytes()); // sampler data
    for &(id, ty, start, end, frac, count) in loops {
        b.extend(id.to_le_bytes());
        b.extend(ty.to_le_bytes());
        b.extend(start.to_le_bytes());
        b.extend(end.to_le_bytes());
        b.extend(frac.to_le_bytes());
        b.extend(count.to_le_bytes());
    }
    le_chunk(b"smpl", &b)
}

fn make_cue(cues: &[(u32, u32)]) -> Vec<u8> {
    let mut b = (cues.len() as u32).to_le_bytes().to_vec();
    for &(id, offset) in cues {
        b.extend(id.to_le_bytes());
        b.extend(offset.to_le_bytes()); // dwPosition
        b.extend_from_slice(b"data");
        b.extend(0u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(offset.to_le_bytes()); // dwSampleOffset
    }
    le_chunk(b"cue ", &b)
}

fn make_adtl(labels: &[(u32, &[u8])]) -> Vec<u8> {
    let mut body = b"adtl".to_vec();
    for &(id, text) in labels {
        let mut sub = id.to_le_bytes().to_vec();
        sub.extend_from_slice(text);
        sub.push(0); // NUL-terminated
        body.extend(le_chunk(b"labl", &sub));
    }
    le_chunk(b"LIST", &body)
}

fn make_bext(
    desc: &str,
    orig: &str,
    orig_ref: &str,
    date: &str,
    time: &str,
    time_ref: u64,
    version: u16,
) -> Vec<u8> {
    let mut b = vec![0u8; 602];
    b[..desc.len()].copy_from_slice(desc.as_bytes());
    b[256..256 + orig.len()].copy_from_slice(orig.as_bytes());
    b[288..288 + orig_ref.len()].copy_from_slice(orig_ref.as_bytes());
    b[320..320 + date.len()].copy_from_slice(date.as_bytes());
    b[330..330 + time.len()].copy_from_slice(time.as_bytes());
    b[338..346].copy_from_slice(&time_ref.to_le_bytes());
    b[346..348].copy_from_slice(&version.to_le_bytes());
    le_chunk(b"bext", &b)
}

#[test]
fn wav_trailing_smpl_cue_adtl_and_bext_metadata() {
    let fmt = le_chunk(
        b"fmt ",
        &[1, 0, 1, 0, 0x80, 0xBB, 0, 0, 0, 0x77, 1, 0, 2, 0, 16, 0],
    );
    // Odd-sized data chunk so chunk padding before trailing metadata chunks is exercised!
    let data = le_chunk(b"data", &[1, 2, 3]);
    let bext = make_bext(
        "Boss Battle Loop",
        "Scriptorium Studio",
        "US-SAS-26-00001",
        "2026-12-28",
        "20:45:09",
        (3u64 << 33) | 48_000,
        2,
    );
    // Put LIST/adtl BEFORE cue and smpl AFTER data to test order independence and trailing chunks.
    let adtl = make_adtl(&[(1, b"Intro Hit"), (2, b"LoopA"), (99, b"Orphan")]);
    let cue = make_cue(&[(1, 120), (2, 4_800), (3, 96_000)]);
    let smpl = make_smpl(
        60,
        0x8000_0000,
        25,
        0x0102_0304,
        &[
            (10, 0, 4_800, 95_999, 0, 0),
            (11, 1, 10_000, 20_000, 123, 4),
            (12, 2, 30_000, 40_000, 0, 1),
            (13, 99, 50_000, 60_000, 0, 0),
        ],
    );

    let file = wav_container(&[bext, fmt, adtl, data, cue, smpl]);
    let meta = parse_metadata(&mut SliceSource(&file)).unwrap();

    assert_eq!(
        meta.broadcast,
        Some(BroadcastInfo {
            description: "Boss Battle Loop".into(),
            originator: "Scriptorium Studio".into(),
            originator_reference: "US-SAS-26-00001".into(),
            origination_date: "2026-12-28".into(),
            origination_time: "20:45:09".into(),
            time_reference_samples: (3u64 << 33) | 48_000,
            version: 2,
        })
    );
    assert_eq!(
        meta.cues,
        vec![
            CuePoint {
                id: 1,
                frame: 120,
                label: Some("Intro Hit".into()),
            },
            CuePoint {
                id: 2,
                frame: 4_800,
                label: Some("LoopA".into()),
            },
            CuePoint {
                id: 3,
                frame: 96_000,
                label: None,
            },
        ]
    );
    assert_eq!(
        meta.sampler,
        Some(SamplerInfo {
            midi_unity_note: 60,
            midi_pitch_fraction: 0x8000_0000,
            smpte_format: 25,
            smpte_offset: 0x0102_0304,
            loops: vec![
                SampleLoop {
                    id: 10,
                    kind: LoopKind::Forward,
                    start_frame: 4_800,
                    end_frame: 95_999,
                    fraction: 0,
                    play_count: 0,
                },
                SampleLoop {
                    id: 11,
                    kind: LoopKind::PingPong,
                    start_frame: 10_000,
                    end_frame: 20_000,
                    fraction: 123,
                    play_count: 4,
                },
                SampleLoop {
                    id: 12,
                    kind: LoopKind::Backward,
                    start_frame: 30_000,
                    end_frame: 40_000,
                    fraction: 0,
                    play_count: 1,
                },
                SampleLoop {
                    id: 13,
                    kind: LoopKind::Other(99),
                    start_frame: 50_000,
                    end_frame: 60_000,
                    fraction: 0,
                    play_count: 0,
                },
            ],
        })
    );
}

#[test]
fn rf64_metadata_walks_past_ds64_sized_data() {
    let fmt = le_chunk(
        b"fmt ",
        &[1, 0, 1, 0, 0x80, 0xBB, 0, 0, 0, 0x77, 1, 0, 2, 0, 16, 0],
    );
    let mut data = le_chunk(b"data", &[0, 0, 0, 0]);
    data[4..8].fill(0xFF); // size comes from ds64 (4 bytes)
    let cue = make_cue(&[(7, 1)]);

    let mut ds64_body = Vec::new();
    let total_riff_body = (4 + (8 + 28) + fmt.len() + data.len() + cue.len()) as u64;
    ds64_body.extend(total_riff_body.to_le_bytes());
    ds64_body.extend(4u64.to_le_bytes()); // data size = 4
    ds64_body.extend(2u64.to_le_bytes()); // frames = 2
    ds64_body.extend(0u32.to_le_bytes());
    let ds64 = le_chunk(b"ds64", &ds64_body);

    let mut file = b"BW64\xFF\xFF\xFF\xFFWAVE".to_vec();
    file.extend_from_slice(&ds64);
    file.extend_from_slice(&fmt);
    file.extend_from_slice(&data);
    file.extend_from_slice(&cue);

    let meta = parse_metadata(&mut SliceSource(&file)).unwrap();
    assert_eq!(
        meta.cues,
        vec![CuePoint {
            id: 7,
            frame: 1,
            label: None,
        }]
    );
}

#[test]
fn aiff_inst_and_mark_pascal_strings_and_loops() {
    // Markers with even-length name (4 -> 1+4+1=6 bytes), odd-length name (3 -> 1+3=4 bytes), and empty name (0 -> 1+0+1=2 bytes).
    let mut mark_body = 4u16.to_be_bytes().to_vec();
    // Marker 1: frame 1000, "Loop" (len 4 + 1 pad byte)
    mark_body.extend(1u16.to_be_bytes());
    mark_body.extend(1_000u32.to_be_bytes());
    mark_body.extend_from_slice(&[4, b'L', b'o', b'o', b'p', 0]);
    // Marker 2: frame 9000, "End" (len 3, 0 pad bytes)
    mark_body.extend(2u16.to_be_bytes());
    mark_body.extend(9_000u32.to_be_bytes());
    mark_body.extend_from_slice(&[3, b'E', b'n', b'd']);
    // Marker 3: frame 9500, "" (len 0 + 1 pad byte)
    mark_body.extend(3u16.to_be_bytes());
    mark_body.extend(9_500u32.to_be_bytes());
    mark_body.extend_from_slice(&[0, 0]);
    // Marker 4: frame 12000, "Tail!" (len 5, 0 pad bytes)
    mark_body.extend(4u16.to_be_bytes());
    mark_body.extend(12_000u32.to_be_bytes());
    mark_body.extend_from_slice(&[5, b'T', b'a', b'i', b'l', b'!']);
    let mark = be_chunk(b"MARK", &mark_body);

    // INST before MARK, baseNote = 60, detune = -25 cents (-> note 59, +75 cents = 0xC000_0000),
    // sustainLoop: mode 1 (Forward) markers 1..2, releaseLoop: mode 2 (PingPong) markers 3..4.
    let mut inst_body = vec![60u8, (-25i8) as u8, 0, 127, 1, 127];
    inst_body.extend(0i16.to_be_bytes()); // gain
    inst_body.extend(1u16.to_be_bytes()); // sustain mode = Forward
    inst_body.extend(1u16.to_be_bytes()); // begin = 1
    inst_body.extend(2u16.to_be_bytes()); // end = 2
    inst_body.extend(2u16.to_be_bytes()); // release mode = PingPong
    inst_body.extend(3u16.to_be_bytes()); // begin = 3
    inst_body.extend(4u16.to_be_bytes()); // end = 4
    let inst = be_chunk(b"INST", &inst_body);
    let ssnd = be_chunk(b"SSND", &[0; 16]);

    let file = form_container(b"AIFF", &[inst, ssnd, mark]);
    let meta = parse_metadata(&mut SliceSource(&file)).unwrap();
    assert_eq!(
        meta.cues,
        vec![
            CuePoint {
                id: 1,
                frame: 1_000,
                label: Some("Loop".into()),
            },
            CuePoint {
                id: 2,
                frame: 9_000,
                label: Some("End".into()),
            },
            CuePoint {
                id: 3,
                frame: 9_500,
                label: None,
            },
            CuePoint {
                id: 4,
                frame: 12_000,
                label: Some("Tail!".into()),
            },
        ]
    );
    assert_eq!(
        meta.sampler,
        Some(SamplerInfo {
            midi_unity_note: 59,
            midi_pitch_fraction: 0xC000_0000,
            smpte_format: 0,
            smpte_offset: 0,
            loops: vec![
                SampleLoop {
                    id: 0,
                    kind: LoopKind::Forward,
                    start_frame: 1_000,
                    end_frame: 9_000,
                    fraction: 0,
                    play_count: 0,
                },
                SampleLoop {
                    id: 1,
                    kind: LoopKind::PingPong,
                    start_frame: 9_500,
                    end_frame: 12_000,
                    fraction: 0,
                    play_count: 0,
                },
            ],
        })
    );
}

#[test]
fn metadata_rejects_non_audio_and_never_panics_or_ooms_on_damage() {
    assert_eq!(
        parse_metadata(&mut SliceSource(b"not audio")),
        Err(DecodeError::NotAudio)
    );
    let empty_wav = wav_container(&[]);
    assert_eq!(
        parse_metadata(&mut SliceSource(&empty_wav)).unwrap(),
        AudioMetadata::default()
    );

    // Spoofed huge loop count inside small smpl chunk is rejected without allocating.
    let mut bad_smpl = vec![0u8; 36];
    bad_smpl[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    let spoofed = wav_container(&[le_chunk(b"smpl", &bad_smpl)]);
    assert!(matches!(
        parse_metadata(&mut SliceSource(&spoofed)),
        Err(DecodeError::BadChunk { id, .. }) if &id == b"smpl"
    ));

    // Byte-by-byte truncation and mutation fuzzing of a rich metadata file.
    let good = wav_container(&[
        make_bext("A", "B", "C", "2026-12-28", "01:02:03", 99, 1),
        make_cue(&[(1, 10)]),
        make_adtl(&[(1, b"One")]),
        make_smpl(69, 0, 0, 0, &[(1, 0, 10, 20, 0, 0)]),
    ]);
    for at in 0..good.len() {
        let _ = parse_metadata(&mut SliceSource(&good[..at]));
        let mut mutated = good.clone();
        for b in [0u8, 1, 0x7F, 0x80, 0xFF] {
            mutated[at] = b;
            let _ = parse_metadata(&mut SliceSource(&mutated));
        }
    }
}
