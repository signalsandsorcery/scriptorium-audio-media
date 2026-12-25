//! The encoder gives the same bytes for the same sound in every version: songs name their members by a hash of them.
//!
//! From 0.3.1, the first version on crates.io, the same sound gives the same bytes in every version. Streams written
//! by the versions before it, from this repository, differ in two bytes of each frame and its checksums, and still
//! read: from 0.3.1 every frame names its sample rate and its sample size, which Apple's decoder needs. Nothing else
//! differs: the test writes those bytes back as 0.3.0 had them and finds 0.3.0's number.

mod common;

use scriptorium_flac::encode_stereo;

/// FNV-1a, which is enough to notice a changed byte.
fn fingerprint(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// Sounds that lead to every way of writing a subframe, in blocks of several lengths. The first number is that of
/// version 0.3.0, for these streams with their frames' heads as 0.3.0 wrote them. The second is that of 0.3.1.
#[test]
fn a_sound_becomes_the_bytes_it_always_became() {
    let mut seed = 1u64;
    let mut noise = move |most: i64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % (2 * most as u64 + 1)) as i64 - most
    };
    let mut hash = 0xcbf2_9ce4_8422_2325;
    let mut before = hash;
    for bits in [16u8, 24] {
        let full = (1i64 << (bits - 1)) - 1;
        for kind in 0..8 {
            let mut walk = 0;
            let sound: Vec<i32> = (0..9_001)
                .flat_map(|at: i64| {
                    let one = match kind {
                        0 => 0,
                        1 => noise(full),
                        2 => noise(9),
                        // A triangle, which a predictor follows for a while.
                        3 => ((at * full / 90) % (2 * full) - full).abs() - full / 2,
                        4 => full * (1 - at % 2 * 2),
                        5 => {
                            walk = (walk + noise(full / 60)).clamp(-full, full);
                            walk
                        }
                        6 if at % 300 != 7 => 0,
                        6 => noise(full),
                        _ => at * at % 5_000 + noise(20),
                    };
                    [one as i32, (one * (at % 700) / 700) as i32]
                })
                .collect();
            for block in [16, 100, 4096, 4608] {
                let flac = encode_stereo(&sound, 48_000, bits, block).unwrap();
                hash = fingerprint(hash, &flac);
                before = fingerprint(before, &common::as_0_3_0(&flac));
            }
        }
    }
    assert_eq!(
        before, 0x53c4_d0fe_05e2_5989,
        "as 0.3.0 wrote it: {before:#018x}"
    );
    assert_eq!(hash, 0xf280_4822_bd5a_4ece, "{hash:#018x}");
}
