//! Integration tests for `QoaFrames`, `FlacFrames`, and `AnyFrames` streaming,
//! $O(1)$ / `SEEKTABLE` random-access seeking, mid-stream seeks/loops, and `Pieces`.
#![cfg(feature = "flac")]

use std::sync::{Arc, Mutex};

use scriptorium_codec::flac::decode_flac;
use scriptorium_codec::qoa::{QOA_FRAME_LEN, decode_qoa, encode_qoa, frame_byte_offset};
use scriptorium_codec::{DecodeError, SampleFormat, Source, decode, encode_wav};
use scriptorium_stream::{
    Again, AnyFrames, Config, Counters, DEFAULT_READ_BYTES, FlacFrames, Frames, Loop, OutOfOrder,
    Pieces, Place, QoaFrames, Seek, State, StreamError, stream,
};

/// A `Source` wrapper that records every `(offset, len)` byte range read from it.
#[derive(Clone)]
struct CountingSource {
    data: Arc<Vec<u8>>,
    reads: Arc<Mutex<Vec<(u64, usize)>>>,
}

impl CountingSource {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            data: Arc::new(bytes),
            reads: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn clear_reads(&self) {
        self.reads.lock().unwrap().clear();
    }

    fn recorded_reads(&self) -> Vec<(u64, usize)> {
        self.reads.lock().unwrap().clone()
    }
}

impl Source for CountingSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), DecodeError> {
        self.reads.lock().unwrap().push((offset, buf.len()));
        let start = usize::try_from(offset).map_err(|_| DecodeError::UnexpectedEof { offset })?;
        let end = start
            .checked_add(buf.len())
            .ok_or(DecodeError::UnexpectedEof { offset })?;
        let slice = self
            .data
            .get(start..end)
            .ok_or(DecodeError::UnexpectedEof { offset })?;
        buf.copy_from_slice(slice);
        Ok(())
    }
}

/// Builds a multi-block 24-bit stereo FLAC stream with optional `SEEKTABLE` and `PICTURE` padding.
fn build_multiblock_flac(
    ch0: &[i32],
    ch1: &[i32],
    sample_rate: u32,
    block_size: usize,
    with_seektable: bool,
    extra_picture_bytes: usize,
) -> Vec<u8> {
    assert_eq!(ch0.len(), ch1.len());
    let total = ch0.len();

    let mut frames_bytes = Vec::new();
    let mut seek_pts: Vec<(u64, u64, u16)> = Vec::new();
    let mut min_frame = u32::MAX;
    let mut max_frame = 0u32;

    let mut pos = 0usize;
    let mut frame_idx = 0u8;
    while pos < total {
        let n = (total - pos).min(block_size);
        let rel_offset = frames_bytes.len() as u64;
        seek_pts.push((pos as u64, rel_offset, n as u16));

        let start = frames_bytes.len();
        // Fixed blocking (0xFF 0xF8), 16-bit block_size-1 (0x70) | 48kHz (0x0A), independent stereo (0x10) | 24-bit (0x0C)
        let sr_code = match sample_rate {
            44_100 => 0x09,
            48_000 => 0x0A,
            _ => panic!("test helper supports 44.1k/48k"),
        };
        frames_bytes.extend_from_slice(&[0xFF, 0xF8, 0x70 | sr_code, 0x1C, frame_idx]);
        frames_bytes.extend_from_slice(&((n - 1) as u16).to_be_bytes());
        let crc8 = frames_bytes[start..].iter().fold(0u8, |mut c, &b| {
            c ^= b;
            for _ in 0..8 {
                c = if c & 0x80 != 0 {
                    (c << 1) ^ 0x07
                } else {
                    c << 1
                };
            }
            c
        });
        frames_bytes.push(crc8);

        for src in [&ch0[pos..pos + n], &ch1[pos..pos + n]] {
            // VERBATIM 24-bit subframe: 0x02, then 3 big-endian bytes per signed 24-bit sample.
            frames_bytes.push(0x02);
            for &s in src {
                let be = s.to_be_bytes();
                frames_bytes.extend_from_slice(&[be[1], be[2], be[3]]);
            }
        }

        let crc16 = frames_bytes[start..].iter().fold(0u16, |mut c, &b| {
            c ^= u16::from(b) << 8;
            for _ in 0..8 {
                c = if c & 0x8000 != 0 {
                    (c << 1) ^ 0x8005
                } else {
                    c << 1
                };
            }
            c
        });
        frames_bytes.extend_from_slice(&crc16.to_be_bytes());
        let flen = (frames_bytes.len() - start) as u32;
        min_frame = min_frame.min(flen);
        max_frame = max_frame.max(flen);

        pos += n;
        frame_idx += 1;
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    let more_meta = with_seektable || extra_picture_bytes > 0;
    out.push(if more_meta { 0x00 } else { 0x80 });
    out.extend_from_slice(&[0x00, 0x00, 34]);
    out.extend_from_slice(&(block_size as u16).to_be_bytes());
    out.extend_from_slice(&(block_size as u16).to_be_bytes());
    out.extend_from_slice(&min_frame.to_be_bytes()[1..4]);
    out.extend_from_slice(&max_frame.to_be_bytes()[1..4]);
    let packed = ((sample_rate as u64) << 44) | (1u64 << 41) | (23u64 << 36) | (total as u64);
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]);

    if with_seektable {
        let is_last = extra_picture_bytes == 0;
        // Include a trailing placeholder point (0xFFFF_FFFF_FFFF_FFFF) to verify RFC 9639 §8.5 handling!
        let st_len = ((seek_pts.len() + 1) * 18) as u32;
        let len_be = st_len.to_be_bytes();
        out.push(if is_last { 0x83 } else { 0x03 });
        out.extend_from_slice(&len_be[1..4]);
        for &(s, b, fs) in &seek_pts {
            out.extend_from_slice(&s.to_be_bytes());
            out.extend_from_slice(&b.to_be_bytes());
            out.extend_from_slice(&fs.to_be_bytes());
        }
        out.extend_from_slice(&u64::MAX.to_be_bytes());
        out.extend_from_slice(&0u64.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
    }

    if extra_picture_bytes > 0 {
        let len_be = (extra_picture_bytes as u32).to_be_bytes();
        out.push(0x86); // is_last=1, type=6 (PICTURE)
        out.extend_from_slice(&len_be[1..4]);
        out.resize(out.len() + extra_picture_bytes, 0xAB);
    }

    out.extend_from_slice(&frames_bytes);
    out
}

fn stream_to_end<S: Frames>(source: S) -> [Vec<u32>; 2] {
    let config = Config {
        seconds: 0.25,
        ..Config::default()
    };
    let (mut reader, mut feeder) = stream(source, config).unwrap();
    let mut heard = [Vec::new(), Vec::new()];
    while reader.state() != State::Ended {
        while feeder.fill().unwrap().again == Again::Now {}
        let (mut a, mut b) = ([0.0f32; 257], [0.0f32; 257]);
        let n = reader.read(&mut [&mut a[..], &mut b[..]]).played;
        heard[0].extend(a[..n].iter().map(|s| s.to_bits()));
        heard[1].extend(b[..n].iter().map(|s| s.to_bits()));
    }
    assert_eq!(reader.counters(), Counters::default());
    heard
}

#[test]
fn qoa_frames_o1_random_access_seek_and_full_stream_with_midstream_seeks() {
    let rate = 48_000u32;
    // 5 full QOA frames (5 * 5120 = 25,600) + partial final frame (333) = 25,933 frames.
    let total = QOA_FRAME_LEN * 5 + 333;
    let ch0: Vec<f32> = (0..total)
        .map(|i| 0.6 * ((i as f32 * 440.0 / rate as f32 * core::f32::consts::TAU).sin()))
        .collect();
    let ch1: Vec<f32> = (0..total)
        .map(|i| 0.45 * ((i as f32 * 660.0 / rate as f32 * core::f32::consts::TAU).cos()))
        .collect();
    let encoded = encode_qoa(&[&ch0[..], &ch1[..]], rate).unwrap();
    let expected = decode_qoa(&encoded).unwrap();

    // 1. Direct O(1) random-access seek check: jumping straight to frame 4 (sample 20,480)
    // must NEVER read bytes from frames 0, 1, 2, or 3!
    let src = CountingSource::new(encoded.clone());
    let mut qoa_frames = QoaFrames::open(src.clone(), 2).map_err(|(_, e)| e).unwrap();
    src.clear_reads();

    let target = (QOA_FRAME_LEN * 4 + 123) as u64;
    let (mut out0, mut out1) = ([0.0f32; 600], [0.0f32; 600]);
    qoa_frames
        .read(target, &mut [&mut out0[..], &mut out1[..]])
        .unwrap();

    let reads = src.recorded_reads();
    let frame4_byte_off = frame_byte_offset(2, (QOA_FRAME_LEN * 4) as u32).unwrap() as u64;
    assert_eq!(reads.len(), 1, "expected 1 O(1) frame read, got {reads:?}");
    assert_eq!(reads[0].0, frame4_byte_off);
    let t = target as usize;
    assert_eq!(&out0[..], &expected.channels[0][t..t + 600]);
    assert_eq!(&out1[..], &expected.channels[1][t..t + 600]);

    // 2. Full end-to-end stream through `AnyFrames` matches `decode_qoa` bit-for-bit!
    let any = AnyFrames::open(CountingSource::new(encoded.clone()), 2, DEFAULT_READ_BYTES)
        .map_err(|(_, e)| e)
        .unwrap();
    assert!(matches!(any, AnyFrames::Qoa(_)));
    let heard = stream_to_end(any);
    let want0: Vec<u32> = expected.channels[0].iter().map(|s| s.to_bits()).collect();
    let want1: Vec<u32> = expected.channels[1].iter().map(|s| s.to_bits()).collect();
    assert_eq!(heard, [want0, want1]);

    // 3. Mid-stream prepared exact jump across multiple QOA blocks + loop wrap!
    let any = AnyFrames::open(CountingSource::new(encoded), 2, DEFAULT_READ_BYTES)
        .map_err(|(_, e)| e)
        .unwrap();
    let (mut reader, mut feeder) = stream(
        any,
        Config {
            seconds: 0.5,
            ..Config::default()
        },
    )
    .unwrap();
    while feeder.need().again == Again::Now {
        feeder.fill().unwrap();
    }
    let (mut a, mut b) = ([0.0f32; 200], [0.0f32; 200]);
    assert_eq!(reader.read(&mut [&mut a[..], &mut b[..]]).played, 200);
    assert_eq!(&a[..], &expected.channels[0][..200]);

    let jump = Place {
        frame: (QOA_FRAME_LEN * 3 + 5000) as u64, // crosses frame 3 -> frame 4 boundary
        looped: Loop::new(
            (QOA_FRAME_LEN * 3 + 4900) as u64,
            (QOA_FRAME_LEN * 4 + 200) as u64,
        ),
    };
    reader.prepare(jump).unwrap();
    while !reader.is_prepared(jump) {
        feeder.fill().unwrap();
    }
    assert_eq!(reader.seek(jump), Ok(Seek::Exact));

    let mut post_jump0 = Vec::new();
    while post_jump0.len() < 800 {
        while feeder.need().again == Again::Now {
            feeder.fill().unwrap();
        }
        let n = (800 - post_jump0.len()).min(128);
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let played = reader.read(&mut [&mut l[..], &mut r[..]]).played;
        post_jump0.extend_from_slice(&l[..played]);
    }
    assert_eq!(reader.counters(), Counters::default());

    let mut expected_looped = Vec::new();
    let mut cur = jump.frame as usize;
    let loop_start = QOA_FRAME_LEN * 3 + 4900;
    let loop_end = QOA_FRAME_LEN * 4 + 200;
    while expected_looped.len() < 800 {
        expected_looped.push(expected.channels[0][cur]);
        cur += 1;
        if cur == loop_end {
            cur = loop_start;
        }
    }
    assert_eq!(post_jump0, expected_looped);
}

#[test]
fn flac_frames_seektable_random_access_skips_picture_and_streams_midstream_seeks() {
    let rate = 48_000u32;
    let block_size = 512usize;
    let total = block_size * 12 + 177; // 13 FLAC blocks (6,321 frames)
    let ch0: Vec<i32> = (0..total)
        .map(|i| ((i as i32 * 1_999) % 16_000_000) - 8_000_000)
        .collect();
    let ch1: Vec<i32> = (0..total)
        .map(|i| -(((i as i32 * 1_337) % 14_000_000) - 7_000_000))
        .collect();

    // Embed a 128 KiB PICTURE metadata block + SEEKTABLE: open() must skip the 128 KiB picture!
    let flac_with_seek = build_multiblock_flac(&ch0, &ch1, rate, block_size, true, 128 * 1024);
    let expected = decode_flac(&flac_with_seek, 2, total as u64).unwrap();

    // 1. Verify open() skips the 128 KiB PICTURE block AND mid-file seek uses SEEKTABLE
    // without reading any audio blocks before block 9!
    let src = CountingSource::new(flac_with_seek.clone());
    let mut flac_frames = FlacFrames::open(src.clone(), 2)
        .map_err(|(_, e)| e)
        .unwrap();
    let open_bytes_read: usize = src.recorded_reads().iter().map(|&(_, len)| len).sum();
    assert!(
        open_bytes_read < 2_048,
        "open() should skip 128 KiB PICTURE without reading it, read {open_bytes_read} bytes"
    );
    assert_eq!(flac_frames.known_anchors(), 13);

    src.clear_reads();
    let target = (block_size * 9 + 75) as u64;
    let (mut out0, mut out1) = ([0.0f32; 700], [0.0f32; 700]);
    flac_frames
        .read(target, &mut [&mut out0[..], &mut out1[..]])
        .unwrap();

    let seek_reads = src.recorded_reads();
    // 700 samples from offset 75 in block 9 spans ONLY block 9 and block 10 (2 blocks)!
    assert_eq!(
        seek_reads.len(),
        2,
        "SEEKTABLE seek should read only blocks 9 and 10, got {seek_reads:?}"
    );
    assert!(
        seek_reads[0].0 > 128 * 1024,
        "must jump past metadata + blocks 0..8"
    );
    let t = target as usize;
    assert_eq!(&out0[..], &expected.channels[0][t..t + 700]);
    assert_eq!(&out1[..], &expected.channels[1][t..t + 700]);

    // 2. Full stream through `AnyFrames` (both WITH seektable and WITHOUT seektable) is bit-exact!
    let flac_no_seek = build_multiblock_flac(&ch0, &ch1, rate, block_size, false, 0);
    for bytes in [&flac_with_seek, &flac_no_seek] {
        let any = AnyFrames::open(CountingSource::new(bytes.clone()), 2, DEFAULT_READ_BYTES)
            .map_err(|(_, e)| e)
            .unwrap();
        assert!(matches!(any, AnyFrames::Flac(_)));
        let heard = stream_to_end(any);
        let want0: Vec<u32> = expected.channels[0].iter().map(|s| s.to_bits()).collect();
        let want1: Vec<u32> = expected.channels[1].iter().map(|s| s.to_bits()).collect();
        assert_eq!(heard, [want0, want1]);
    }

    // 3. Mid-stream prepared exact seek forward AND backward on `FlacFrames` through `stream()`!
    for bytes in [&flac_with_seek, &flac_no_seek] {
        let any = AnyFrames::open(CountingSource::new(bytes.clone()), 2, DEFAULT_READ_BYTES)
            .map_err(|(_, e)| e)
            .unwrap();
        let (mut reader, mut feeder) = stream(
            any,
            Config {
                seconds: 0.2,
                ..Config::default()
            },
        )
        .unwrap();
        while feeder.need().again == Again::Now {
            feeder.fill().unwrap();
        }
        let (mut l, mut r) = ([0.0f32; 300], [0.0f32; 300]);
        assert_eq!(reader.read(&mut [&mut l[..], &mut r[..]]).played, 300);
        assert_eq!(&l[..], &expected.channels[0][..300]);

        // Jump forward to sample 4,800
        let forward = Place {
            frame: 4_800,
            looped: None,
        };
        reader.prepare(forward).unwrap();
        while !reader.is_prepared(forward) {
            feeder.fill().unwrap();
        }
        assert_eq!(reader.seek(forward), Ok(Seek::Exact));
        while feeder.need().again == Again::Now {
            feeder.fill().unwrap();
        }
        assert_eq!(reader.read(&mut [&mut l[..], &mut r[..]]).played, 300);
        assert_eq!(&l[..], &expected.channels[0][4_800..5_100]);

        // Jump backward to sample 1,111
        let backward = Place {
            frame: 1_111,
            looped: None,
        };
        reader.prepare(backward).unwrap();
        while !reader.is_prepared(backward) {
            feeder.fill().unwrap();
        }
        assert_eq!(reader.seek(backward), Ok(Seek::Exact));
        while feeder.need().again == Again::Now {
            feeder.fill().unwrap();
        }
        assert_eq!(reader.read(&mut [&mut l[..], &mut r[..]]).played, 300);
        assert_eq!(&l[..], &expected.channels[0][1_111..1_411]);
        assert_eq!(reader.counters(), Counters::default());
    }
}

#[test]
fn any_frames_streams_wav_qoa_and_flac_identically_over_network_pieces() {
    let rate = 48_000u32;
    let total = 3_000usize;
    let left: Vec<f32> = (0..total)
        .map(|i| 0.5 * ((i as f32 * 0.05).sin()))
        .collect();
    let right: Vec<f32> = (0..total)
        .map(|i| -0.4 * ((i as f32 * 0.04).cos()))
        .collect();

    let wav_file = encode_wav(&[&left[..], &right[..]], rate, SampleFormat::I16).unwrap();
    let wav_dec = decode(&wav_file, 2).unwrap();

    let qoa_file = encode_qoa(&[&left[..], &right[..]], rate).unwrap();
    let qoa_dec = decode_qoa(&qoa_file).unwrap();

    let flac_l: Vec<i32> = left.iter().map(|&x| (x * 8_388_607.0) as i32).collect();
    let flac_r: Vec<i32> = right.iter().map(|&x| (x * 8_388_607.0) as i32).collect();
    let flac_file = build_multiblock_flac(&flac_l, &flac_r, rate, 512, true, 0);
    let flac_dec = decode_flac(&flac_file, 2, total as u64).unwrap();

    let deliver = |pieces: &mut Pieces, file: &[u8], chunk: usize| {
        let range = pieces.wanted().expect("wanted byte range");
        let (s, e) = (range.start as usize, range.end as usize);
        let n = pieces
            .push(range.start, &file[s..e.min(s + chunk)])
            .unwrap();
        assert!(n > 0);
    };

    for (file, want_l, want_r) in [
        (&wav_file, wav_dec.channel(0), wav_dec.channel(1)),
        (
            &qoa_file,
            &qoa_dec.channels[0][..],
            &qoa_dec.channels[1][..],
        ),
        (
            &flac_file,
            &flac_dec.channels[0][..],
            &flac_dec.channels[1][..],
        ),
    ] {
        let mut pieces = Pieces::new(file.len() as u64, 32 * 1024);
        let any = loop {
            match AnyFrames::open(pieces, 2, 4096) {
                Ok(src) => break src,
                Err((mut back, StreamError::NotYet)) => {
                    deliver(&mut back, file, 511);
                    pieces = back;
                }
                Err((_, e)) => panic!("open failed: {e}"),
            }
        };
        let (mut reader, mut feeder) = stream(
            any,
            Config {
                seconds: 0.15,
                ..Config::default()
            },
        )
        .unwrap();
        let mut got_l = Vec::new();
        let mut got_r = Vec::new();
        while reader.state() != State::Ended {
            loop {
                match feeder.fill().unwrap().again {
                    Again::Now => {}
                    Again::NotYet => deliver(feeder.source_mut().bytes_mut(), file, 1021),
                    _ => break,
                }
            }
            let (mut a, mut b) = ([0.0f32; 199], [0.0f32; 199]);
            let n = reader.read(&mut [&mut a[..], &mut b[..]]).played;
            got_l.extend_from_slice(&a[..n]);
            got_r.extend_from_slice(&b[..n]);
        }
        assert_eq!(reader.counters(), Counters::default());
        assert_eq!(&got_l[..], want_l);
        assert_eq!(&got_r[..], want_r);
    }
    let _ = OutOfOrder;
}
