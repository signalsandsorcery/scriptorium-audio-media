use std::time::Duration;

use scriptorium_flac::{FlacError, decode_stereo, encode_stereo};

/// The time since the call, and nothing on `wasm32-unknown-unknown`, which has no clock (`Instant::now` panics there).
fn stopwatch() -> impl Fn() -> Option<Duration> {
    #[cfg(target_family = "wasm")]
    return || None;
    #[cfg(not(target_family = "wasm"))]
    {
        let start = std::time::Instant::now();
        move || Some(start.elapsed())
    }
}

fn seed_stream() -> Vec<u8> {
    let sr = 48_000u32;
    let mut pcm = Vec::with_capacity(256 * 2);
    for f in 0..256 {
        let t = f as f64 / sr as f64;
        pcm.push(((2.0 * std::f64::consts::PI * 220.0 * t).sin() * 11_000.0) as i32);
        pcm.push(((2.0 * std::f64::consts::PI * 330.0 * t).sin() * 9_500.0) as i32);
    }
    encode_stereo(&pcm, sr, 16, 256).expect("encode valid seed flac")
}

#[test]
fn crafted_36bit_max_total_samples_no_oom_fast() {
    // 1. Minimal 42-byte STREAMINFO declaring total_samples = (1 << 36) - 1 with tiny 1-byte body.
    let mut crafted = vec![0u8; 43];
    crafted[0..4].copy_from_slice(b"fLaC");
    crafted[4] = 0x80; // is_last = 1, type = STREAMINFO (0)
    crafted[5..8].copy_from_slice(&34u32.to_be_bytes()[1..4]); // length = 34
    crafted[8..10].copy_from_slice(&256u16.to_be_bytes()); // min_block
    crafted[10..12].copy_from_slice(&256u16.to_be_bytes()); // max_block
    // bytes 18..26: sample_rate=48000 (20b), ch-1=1 (3b), bps-1=15 (5b), total_samples=(1<<36)-1 (36b)
    let sr = 48_000u64;
    let ch_m1 = 1u64;
    let bps_m1 = 15u64;
    let total_max36 = (1u64 << 36) - 1;
    let packed = (sr << 44) | (ch_m1 << 41) | (bps_m1 << 36) | total_max36;
    crafted[18..26].copy_from_slice(&packed.to_be_bytes());
    crafted[42] = 0xFF; // tiny invalid body

    let took = stopwatch();
    let err = decode_stereo(&crafted).unwrap_err();
    let elapsed = took();
    assert!(
        matches!(
            err,
            FlacError::Truncated | FlacError::BadSync | FlacError::BadHeaderCrc
        ),
        "unexpected error for crafted stream: {err:?}"
    );
    assert!(
        elapsed.is_none_or(|t| t.as_millis() < 50),
        "expected immediate rejection, took {elapsed:?}"
    );

    // 2. Valid 256-frame stream whose STREAMINFO.total_samples is spoofed to (1 << 36) - 1.
    // Must NOT attempt a 515 GiB allocation; output stays bounded to the actual 512 stereo samples.
    let mut spoofed = seed_stream();
    spoofed[18..26].copy_from_slice(&packed.to_be_bytes());
    let took = stopwatch();
    match decode_stereo(&spoofed) {
        Ok((_info, out)) => {
            assert_eq!(
                out.len(),
                256 * 2,
                "must allocate only verified frame samples"
            );
        }
        Err(_) => {
            // Clean rejection is also safe.
        }
    }
    assert!(
        took().is_none_or(|t| t.as_millis() < 50),
        "spoofed stream took too long"
    );
}

#[test]
fn seeded_fuzz_5000_zero_panics_zero_ooms() {
    let valid = seed_stream();
    let mut seed = 0x3030_2026_DEAD_BEEFu64;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        seed
    };

    let took = stopwatch();
    let mut errs = 0usize;
    let mut oks = 0usize;
    for i in 0..5_000usize {
        let mut buf = valid.clone();
        match i % 5 {
            0 => {
                // Corrupt STREAMINFO total_samples bits directly.
                for b in &mut buf[21..26] {
                    *b = (next_u64() & 0xFF) as u8;
                }
            }
            1 => {
                let cut = (next_u64() as usize) % buf.len();
                buf.truncate(cut);
            }
            2 => {
                let start = 42.min(buf.len().saturating_sub(1));
                let end = (start + 1 + ((next_u64() as usize) % 12)).min(buf.len());
                for b in &mut buf[start..end] {
                    *b = 0x00;
                }
            }
            3 => {
                let start = (next_u64() as usize) % buf.len();
                let end = (start + 1 + ((next_u64() as usize) % 8)).min(buf.len());
                for b in &mut buf[start..end] {
                    *b = 0xFF;
                }
            }
            _ => {
                let flips = 1 + ((next_u64() as usize) % 6);
                for _ in 0..flips {
                    let idx = (next_u64() as usize) % buf.len();
                    buf[idx] ^= (next_u64() as u8).max(1);
                }
            }
        }
        match decode_stereo(&buf) {
            Ok((info, out)) => {
                assert!(info.sample_rate > 0);
                assert!(out.len() <= 2 * 1024 * 1024, "bounded output allocation");
                oks += 1;
            }
            Err(_) => {
                errs += 1;
            }
        }
    }
    let elapsed = took();
    assert!(
        errs > 4_000,
        "expected most of 5000 mutated streams rejected, got errs={errs} oks={oks}"
    );
    assert!(
        elapsed.is_none_or(|t| t.as_secs() < 15),
        "5000-case fuzz exceeded bounded runtime: {elapsed:?}"
    );
}
