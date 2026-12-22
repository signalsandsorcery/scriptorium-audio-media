use scriptorium_flac::{FlacError, decode_stereo, encode_stereo};

fn seed_stream() -> Vec<u8> {
    let sr = 48_000u32;
    let mut pcm = Vec::with_capacity(512 * 2);
    for f in 0..512 {
        let t = f as f64 / sr as f64;
        pcm.push(((2.0 * std::f64::consts::PI * 220.0 * t).sin() * 11_000.0) as i32);
        pcm.push(((2.0 * std::f64::consts::PI * 330.0 * t).sin() * 9_500.0) as i32);
    }
    encode_stereo(&pcm, sr, 16, 512).expect("encode valid seed flac")
}

#[test]
fn seeded_bitreader_fuzz_2000_no_panics_or_hangs() {
    let valid = seed_stream();
    let mut seed = 0x29F0_2026_55AA_9911u64;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        seed
    };

    let mut errs = 0usize;
    let mut oks = 0usize;
    for i in 0..2_000usize {
        let mut buf = valid.clone();
        match i % 4 {
            0 => {
                // Truncation (EOF mid-header / mid-Rice / mid-subframe).
                let cut = (next_u64() as usize) % buf.len();
                buf.truncate(cut);
            }
            1 => {
                // Zero-out a slice to provoke extreme unary runs.
                let start = 42.min(buf.len().saturating_sub(1));
                let span = 1 + ((next_u64() as usize) % 16);
                let end = (start + span).min(buf.len());
                for b in &mut buf[start..end] {
                    *b = 0x00;
                }
            }
            2 => {
                // All-0xFF slice to hit reserved/escape Rice params & max bit widths.
                let start = (next_u64() as usize) % buf.len();
                let end = (start + 1 + ((next_u64() as usize) % 8)).min(buf.len());
                for b in &mut buf[start..end] {
                    *b = 0xFF;
                }
            }
            _ => {
                // Random multi-byte XOR mutations.
                let flips = 1 + ((next_u64() as usize) % 5);
                for _ in 0..flips {
                    let idx = (next_u64() as usize) % buf.len();
                    buf[idx] ^= (next_u64() as u8).max(1);
                }
            }
        }
        match decode_stereo(&buf) {
            Ok((info, out)) => {
                assert!(info.sample_rate > 0);
                assert!(out.len() <= 4 * 1024 * 1024, "bounded output allocation");
                oks += 1;
            }
            Err(_) => {
                errs += 1;
            }
        }
    }
    assert!(
        errs > 1_800,
        "expected majority of 2000 mutated streams rejected, got errs={errs} oks={oks}"
    );
}

#[test]
fn corrupt_crc8_header_and_crc16_footer_rejected() {
    let valid = seed_stream();
    // Locate first frame sync (0xFF 0xF8 or 0xFF 0xF9) after STREAMINFO (offset 42).
    let frame_start = (42..valid.len() - 2)
        .find(|&i| valid[i] == 0xFF && (valid[i + 1] & 0xFE) == 0xF8)
        .expect("frame sync found");

    // 1. Corrupt byte inside frame header -> CRC-8 mismatch (or header error).
    let mut bad_crc8 = valid.clone();
    bad_crc8[frame_start + 5] ^= 0x01;
    let err8 = decode_stereo(&bad_crc8).unwrap_err();
    assert!(
        matches!(err8, FlacError::BadHeaderCrc | FlacError::BadFrameCrc),
        "expected BadHeaderCrc or BadFrameCrc on header flip, got {err8:?}"
    );

    // 2. Corrupt final CRC-16 footer byte -> explicit BadFrameCrc rejection.
    let mut bad_crc16 = valid.clone();
    let last = bad_crc16.len() - 1;
    bad_crc16[last] ^= 0x01;
    let err16 = decode_stereo(&bad_crc16).unwrap_err();
    assert_eq!(
        err16,
        FlacError::BadFrameCrc,
        "corrupt CRC-16 footer must fail with BadFrameCrc"
    );
}
