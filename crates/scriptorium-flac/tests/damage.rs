//! Damaged streams give an error, never a panic.

use scriptorium_flac::{FlacError, decode_stereo, decode_stereo_16, encode_stereo};

/// Where the first frame's first subframe begins, in a stream from `encode_stereo`: after STREAMINFO and the frame's header.
const SUBFRAME: usize = 42 + 8;

/// `frames` frames of stereo: small steps up and down, and silence on the right.
fn steps(frames: i32) -> Vec<i32> {
    (0..frames).flat_map(|n| [n * 7 % 5 - 2, 0]).collect()
}

/// The smallest damage that made the decoder read past the residual: 16 samples cut into 32 partitions.
#[test]
fn a_block_cut_into_more_partitions_than_it_has_samples_is_refused() {
    let mut bytes = encode_stereo(&steps(64), 48_000, 16, 16).unwrap();
    let kind = bytes[SUBFRAME] >> 1;
    assert!((8..=12).contains(&kind), "a subframe with a fixed order");
    // The first samples as they are, and then two bits for the method and four for the partitions.
    let residual = SUBFRAME + 1 + 2 * usize::from(kind - 8);
    bytes[residual] = bytes[residual] & 0b1100_0011 | 5 << 2;
    let expected = FlacError::BadSubframe("partitions do not fill the block");
    assert_eq!(decode_stereo(&bytes), Err(expected.clone()));
    assert_eq!(decode_stereo_16(&bytes, 64), Err(expected));
}

/// Every byte of small streams, with every value it can have.
#[test]
fn no_changed_byte_makes_the_decoder_panic() {
    let wave = |n: i32| (f64::from(n) * 0.2).sin();
    let smooth: Vec<i32> = (0..96)
        .flat_map(|n| [(wave(n) * 9_000.0) as i32, (wave(n + 5) * 7_000.0) as i32])
        .collect();
    let deep: Vec<i32> = smooth.iter().map(|x| x * 200).collect();
    for (sound, bits, block) in [(&steps(96), 16, 16), (&smooth, 16, 32), (&deep, 24, 32)] {
        let good = encode_stereo(sound, 48_000, bits, block).unwrap();
        for at in 0..good.len() {
            let mut damaged = good.clone();
            for value in 0..=255 {
                damaged[at] = value;
                let _ = decode_stereo_16(&damaged, 1_000);
                let read = decode_stereo(&damaged);
                // Every frame has its checks, so damage in one is always found.
                assert!(at < 42 || value == good[at] || read.is_err(), "byte {at}");
            }
        }
    }
}
