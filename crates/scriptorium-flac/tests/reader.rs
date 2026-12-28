//! `Reader` on streams that other encoders wrote, on hand-made ones with everything the format allows here, and on damage.
//!
//! The sound in `tests/files` is [`sample`]. `mono16.flac` and `mono24.flac` were written by macOS's encoder, `afconvert`, with
//! its other metadata blocks; `six16.flac` by FFmpeg's at level 8.

use scriptorium_flac::{FlacError, Reader, crc8, crc16};

/// A triangle wave and a little noise, in integers, so that it is the same everywhere.
fn sample(channel: usize, n: usize, bits: u32) -> i32 {
    let half = 1i64 << (bits - 1);
    let period = 200 + 37 * channel as i64;
    let phase = n as i64 % period;
    let rise = phase * 4 * (half / 2) / period;
    let wave = if phase * 2 < period {
        rise - half / 2
    } else {
        3 * (half / 2) - rise
    };
    let mut x = ((n * 8 + channel) as u32)
        .wrapping_mul(1_664_525)
        .wrapping_add(1_013_904_223);
    x ^= x >> 15;
    x = x.wrapping_mul(2_246_822_519);
    x ^= x >> 13;
    (wave + i64::from(x) % (half / 64) - half / 128) as i32
}

/// All of a stream, a list for each channel.
fn read(bytes: &[u8]) -> Result<Vec<Vec<i32>>, FlacError> {
    let mut reader = Reader::new(bytes)?;
    let mut all = vec![Vec::new(); usize::from(reader.info().channels)];
    while let Some(channels) = reader.next_frame()? {
        for (all, new) in all.iter_mut().zip(channels) {
            all.extend(new);
        }
        assert_eq!(reader.position(), all[0].len() as u64);
    }
    Ok(all)
}

#[test]
fn what_other_encoders_wrote_is_read_bit_for_bit() {
    let files: [(&[u8], usize, u32, usize); 3] = [
        (include_bytes!("files/mono16.flac"), 1, 16, 5_000),
        (include_bytes!("files/mono24.flac"), 1, 24, 4_700),
        (include_bytes!("files/six16.flac"), 6, 16, 1_200),
    ];
    for (bytes, channels, bits, frames) in files {
        let info = Reader::new(bytes).unwrap().info().clone();
        assert_eq!(
            (info.sample_rate, u32::from(info.bits_per_sample)),
            (44_100, bits)
        );
        let expected: Vec<Vec<i32>> = (0..channels)
            .map(|c| (0..frames).map(|n| sample(c, n, bits)).collect())
            .collect();
        assert!(
            read(bytes).unwrap() == expected,
            "{channels} channels of {bits} bits"
        );
    }
}

/// A stream of plain samples: `blocks` are the samples of each channel in each frame.
fn by_hand(bits: u32, channels: usize, total: u64, by_sample: bool, blocks: &[usize]) -> Vec<u8> {
    let mut out = b"fLaC\x80\0\0\x22".to_vec();
    out.extend([0; 10]);
    let packed = 48_000u64 << 44 | (channels as u64 - 1) << 41 | u64::from(bits - 1) << 36 | total;
    out.extend(packed.to_be_bytes());
    out.extend([0; 16]);
    let mut first = 0;
    for (number, len) in blocks.iter().enumerate() {
        let start = out.len();
        out.extend([0xFF, 0xF8 | u8::from(by_sample), 0x70]);
        out.push((channels as u8 - 1) << 4);
        out.push(if by_sample { first as u8 } else { number as u8 });
        out.extend((*len as u16 - 1).to_be_bytes());
        out.push(crc8(&out[start..]));
        let mut bytes = Vec::new();
        for channel in 0..channels {
            bytes.extend([0, 0, 0, 0, 0, 0, 1, 0].map(|bit| bit == 1)); // plain samples follow
            for n in first..first + len {
                let value = sample(channel, n, bits);
                bytes.extend((0..bits).rev().map(|bit| value >> bit & 1 == 1));
            }
        }
        for eight in bytes.chunks(8) {
            let bit = |(n, on): (usize, &bool)| u8::from(*on) << (7 - n);
            out.push(eight.iter().enumerate().map(bit).sum());
        }
        let crc = crc16(&out[start..]);
        out.extend(crc.to_be_bytes());
        first += len;
    }
    out
}

#[test]
fn every_depth_and_blocks_of_any_length_are_read() {
    let blocks = [30, 7, 60];
    for bits in [8, 12, 16, 20, 24, 32] {
        for by_sample in [false, true] {
            for (total, frames) in [(97, 97), (0, 97), (90, 90)] {
                let expected: Vec<Vec<i32>> = (0..2)
                    .map(|c| (0..frames).map(|n| sample(c, n, bits)).collect())
                    .collect();
                let bytes = by_hand(bits, 2, total, by_sample, &blocks);
                assert_eq!(
                    read(&bytes),
                    Ok(expected),
                    "{bits} bits, by sample: {by_sample}, {total} named"
                );
            }
        }
    }
}

#[test]
fn a_stream_with_a_hole_or_a_missing_end_says_so_after_what_is_good() {
    let whole = by_hand(16, 1, 97, false, &[30, 7, 60]);
    let frame = |len: usize| 8 + 1 + 2 * len + 2;
    let second = 42 + frame(30);

    let mut hole = whole.clone();
    hole.drain(second..second + frame(7));
    let mut reader = Reader::new(&hole).unwrap();
    assert_eq!(reader.next_frame().unwrap().unwrap()[0].len(), 30);
    let expected = FlacError::FrameOutOfOrder {
        expected: 1,
        got: 2,
    };
    assert_eq!(reader.next_frame(), Err(expected));

    let mut reader = Reader::new(&whole[..second + frame(7)]).unwrap();
    assert!(reader.next_frame().is_ok_and(|frame| frame.is_some()));
    assert!(reader.next_frame().is_ok_and(|frame| frame.is_some()));
    assert_eq!(reader.next_frame(), Err(FlacError::Truncated));
}

/// One mono frame of 4,096 samples, 16 bits deep. Each sample is `factor` times the one before it.
fn growing(first: i32, factor: u32) -> Vec<u8> {
    let mut out = by_hand(16, 1, 4_096, false, &[]);
    let start = out.len();
    out.extend([0xFF, 0xF8, 0x70, 0, 0, 0x0F, 0xFF]);
    out.push(crc8(&out[start..]));
    let mut bits = Vec::new();
    // Prediction from one sample; the first sample; 15-bit factors, no shift; one partition of residuals, all 0.
    for (value, len) in [
        (0b0100_0000, 8),
        (first as u32, 16),
        (14, 4),
        (0, 5),
        (factor, 15),
        (0, 6),
        (15, 4),
        (0, 5),
    ] {
        bits.extend((0..len).rev().map(|bit| value >> bit & 1 == 1));
    }
    for eight in bits.chunks(8) {
        let bit = |(n, on): (usize, &bool)| u8::from(*on) << (7 - n);
        out.push(eight.iter().enumerate().map(bit).sum());
    }
    let crc = crc16(&out[start..]);
    out.extend(crc.to_be_bytes());
    out
}

#[test]
fn samples_beyond_the_depth_are_refused() {
    assert_eq!(read(&growing(-32_768, 1)), Ok(vec![vec![-32_768; 4_096]]));
    assert_eq!(read(&growing(32_767, 1)), Ok(vec![vec![32_767; 4_096]]));
    assert_eq!(read(&growing(1, 2)), Err(FlacError::SampleRange));
    assert_eq!(read(&growing(-1, 16_383)), Err(FlacError::SampleRange));
}

#[test]
fn a_damaged_byte_never_panics() {
    // The last frame, which is short, behind the header.
    let mono = include_bytes!("files/mono16.flac");
    let hand = by_hand(20, 3, 24, true, &[16, 8]);
    for (bytes, places) in [
        (&hand[..], 0..hand.len()),
        (&mono[..], mono.len() - 60..mono.len()),
    ] {
        for at in places {
            let mut damaged = bytes.to_vec();
            for value in 0..=255 {
                damaged[at] = value;
                let good = read(&damaged).is_ok();
                assert!(at < 42 || value == bytes[at] || !good, "byte {at}");
            }
        }
    }
}
