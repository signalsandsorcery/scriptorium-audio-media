//! Damaged files give what they still have or an error, never a panic: every byte of small files, with every value it can
//! have.

use scriptorium_codec::qoa::{decode_qoa, encode_qoa};
use scriptorium_codec::{DataDecoder, SampleFormat, SliceSource, decode, encode_wav, parse_header};

/// Calls `read` with `good` and every file that differs from it in one byte, and with every beginning of it.
fn probe(good: &[u8], read: impl Fn(&[u8])) {
    for at in 0..good.len() {
        read(&good[..at]);
        let mut damaged = good.to_vec();
        for value in 0..=255 {
            damaged[at] = value;
            read(&damaged);
        }
    }
}

/// Reads a file whole, and as a stream does, in pieces that end within a sample.
fn both_ways(bytes: &[u8]) {
    let whole = decode(bytes, 2);
    let Ok(header) = parse_header(&mut SliceSource(bytes)) else {
        assert!(whole.is_err());
        return;
    };
    let Ok(mut decoder) = DataDecoder::new(&header, 2) else {
        return;
    };
    // A header can promise more than the file holds. What is there is all that is decoded.
    let from = (header.data_offset as usize).min(bytes.len());
    let until = from
        .saturating_add(header.data_len as usize)
        .min(bytes.len());
    let mut out = vec![0.0; decoder.out_len()];
    for piece in bytes[from..until].chunks(5) {
        if decoder.push(piece, &mut out).is_err() {
            return;
        }
    }
    if decoder.finish().is_ok()
        && let Ok(whole) = whole
    {
        assert_eq!(whole.samples, out);
    }
}

fn chunk(id: &[u8; 4], body: &[u8], size: [u8; 4]) -> Vec<u8> {
    [id, &size, body].concat()
}

const SOUND: [u8; 24] = [0x3C; 24];

/// WAV with 64-bit sizes, or with the long form of the format chunk.
fn wav(magic: &[u8; 4], long: bool) -> Vec<u8> {
    let size = |n: usize| (n as u32).to_le_bytes();
    let tag = if long { 0xFFFEu16 } else { 1 };
    let mut format = [tag.to_le_bytes(), 2u16.to_le_bytes()].concat();
    format.extend(48_000u32.to_le_bytes());
    format.extend(192_000u32.to_le_bytes());
    format.extend([4, 0, 16, 0]);
    if long {
        format.extend([22, 0, 16, 0, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0x10, 0]);
        format.extend([0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
    }
    let mut out = [&magic[..], &size(0), b"WAVE"].concat();
    let mut data = size(SOUND.len());
    if magic == b"RF64" {
        let mut sizes = 0u64.to_le_bytes().to_vec();
        sizes.extend(24u64.to_le_bytes());
        sizes.extend([0; 12]);
        out.extend(chunk(b"ds64", &sizes, size(28)));
        data = [0xFF; 4];
    }
    out.extend(chunk(b"fmt ", &format, size(format.len())));
    out.extend(chunk(b"data", &SOUND, data));
    let whole = size(out.len() - 8);
    if magic == b"RF64" {
        out[4..8].fill(0xFF);
        out[20..24].copy_from_slice(&whole);
    } else {
        out[4..8].copy_from_slice(&whole);
    }
    out
}

/// AIFF, or AIFF-C with a compression type.
fn aiff(compression: Option<&[u8; 4]>, bits: u16) -> Vec<u8> {
    let size = |n: usize| (n as u32).to_be_bytes();
    let frames = SOUND.len() as u32 / (2 * u32::from(bits) / 8);
    let mut common = 2u16.to_be_bytes().to_vec();
    common.extend(frames.to_be_bytes());
    common.extend(bits.to_be_bytes());
    common.extend([0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]); // 48 kHz
    let kind = if let Some(compression) = compression {
        common.extend(compression);
        common.extend([0, 0]);
        b"AIFC"
    } else {
        b"AIFF"
    };
    let sound = [&[0; 8][..], &SOUND].concat();
    let mut out = [
        &b"FORM"[..],
        &size(4 + 8 + common.len() + 8 + sound.len()),
        kind,
    ]
    .concat();
    out.extend(chunk(b"COMM", &common, size(common.len())));
    out.extend(chunk(b"SSND", &sound, size(sound.len())));
    out
}

#[test]
fn no_changed_byte_makes_the_wav_reader_panic() {
    let sound = [[0.5f32, -0.25, 1.0, 0.0], [0.0, 0.125, -1.0, 0.75]];
    let mut files: Vec<_> = [
        SampleFormat::U8,
        SampleFormat::I16,
        SampleFormat::I24,
        SampleFormat::F32,
    ]
    .map(|format| encode_wav(&sound, 48_000, format).unwrap())
    .into();
    files.extend([wav(b"RIFF", true), wav(b"RF64", false), wav(b"RF64", true)]);
    for good in files {
        assert!(decode(&good, 2).is_ok());
        probe(&good, both_ways);
    }
}

#[test]
fn no_changed_byte_makes_the_aiff_reader_panic() {
    for (compression, bits) in [
        (None, 16),
        (None, 24),
        (Some(b"sowt"), 16),
        (Some(b"fl32"), 32),
        (Some(b"fl64"), 64),
    ] {
        let good = aiff(compression, bits);
        assert!(decode(&good, 2).is_ok());
        probe(&good, both_ways);
    }
}

#[test]
fn no_changed_byte_makes_the_qoa_reader_panic() {
    let wave: Vec<f32> = (0..60).map(|n| (n as f32 * 0.2).sin()).collect();
    let good = encode_qoa(&[&wave, &wave], 48_000).unwrap();
    assert!(decode_qoa(&good).is_ok());
    probe(&good, |bytes| {
        let _ = decode_qoa(bytes);
    });
}

/// Room for four billion samples was asked for, which a web page cannot give.
#[test]
fn a_qoa_header_that_promises_too_much_takes_no_memory() {
    let mut bytes = encode_qoa(&[&[0.25; 40]], 48_000).unwrap();
    bytes[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
    let sound = decode_qoa(&bytes).unwrap();
    assert_eq!(sound.frames, 40);
    assert!(sound.channels[0].capacity() < 1_000);
}
