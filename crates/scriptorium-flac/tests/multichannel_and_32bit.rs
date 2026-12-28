//! Multichannel (`1..=8`), multi-depth (`8, 12, 16, 20, 24, 32` bits, including 33-bit side subframes),
//! `STREAMINFO` MD5 verification, and RFC 9639 header/metadata validation tests.

use scriptorium_flac::{FlacError, Reader, crc8, crc16, encode_pcm, encode_stereo};

fn read_all(bytes: &[u8]) -> Result<Vec<Vec<i32>>, FlacError> {
    let mut reader = Reader::new(bytes)?;
    let mut out = vec![Vec::new(); usize::from(reader.info().channels)];
    while let Some(frame) = reader.next_frame()? {
        for (dst, src) in out.iter_mut().zip(frame) {
            dst.extend(src);
        }
    }
    Ok(out)
}

#[test]
fn encode_pcm_all_channels_1_to_8_and_all_bit_depths_roundtrip() {
    for &bps in &[8u8, 12, 16, 20, 24, 32] {
        let half = 1i64 << (bps - 1);
        let max_v = (half - 1) as i32;
        let min_v = (-half) as i32;
        for ch_count in 1..=8usize {
            let frames = 300;
            let mut planar: Vec<Vec<i32>> = (0..ch_count)
                .map(|c| {
                    (0..frames)
                        .map(|f| {
                            let phase = ((f * 17 + c * 53) as f64 * 0.09).sin();
                            let scaled = (phase * (half as f64 - 1.0)).round() as i64;
                            scaled.clamp(-half, half - 1) as i32
                        })
                        .collect()
                })
                .collect();
            // Pin exact full-scale signed extrema in every channel!
            planar[0][0] = max_v;
            planar[0][1] = min_v;
            if ch_count > 1 {
                // Opposite full-scale extrema on channel 1 -> forces 33-bit side = ±(2^32 - 1) at 32-bit!
                planar[1][0] = min_v;
                planar[1][1] = max_v;
            }
            let refs: Vec<&[i32]> = planar.iter().map(Vec::as_slice).collect();
            let flac = encode_pcm(&refs, 48_000, bps, 128)
                .unwrap_or_else(|e| panic!("encode_pcm failed ch={ch_count} bps={bps}: {e}"));
            let reader = Reader::new(&flac).unwrap();
            assert_eq!(reader.info().channels, ch_count as u8);
            assert_eq!(reader.info().bits_per_sample, bps);
            assert_eq!(reader.info().total_samples, frames as u64);
            let decoded = read_all(&flac)
                .unwrap_or_else(|e| panic!("decode failed ch={ch_count} bps={bps}: {e}"));
            assert_eq!(decoded, planar, "mismatch ch={ch_count} bps={bps}");
        }
    }
}

#[test]
fn stereo_32bit_exercises_all_four_channel_modes_and_extreme_33bit_side() {
    let frames = 256usize;
    // 1. Constant full-scale opposite: L = MAX, R = MIN -> side = +4_294_967_295 (33-bit constant).
    let l_const = vec![i32::MAX; frames];
    let r_const = vec![i32::MIN; frames];
    let flac_const = encode_pcm(&[&l_const, &r_const], 96_000, 32, 128).unwrap();
    assert_eq!(read_all(&flac_const).unwrap(), vec![l_const, r_const]);

    // 2. Constant non-zero L, L - zero-mean 12-bit white noise on R -> left-side (0x80) wins!
    let mut rng = 0xCAFE_BABE_1234_5678u64;
    let mut next_i32 = || {
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (rng >> 32) as i32
    };
    let dc = 500_000_000i32;
    let small_noise: Vec<i32> = (0..frames).map(|_| next_i32() >> 20).collect();
    let l_ls = vec![dc; frames];
    let r_ls: Vec<i32> = small_noise.iter().map(|&d| dc - d).collect();
    let flac_ls = encode_pcm(&[&l_ls, &r_ls], 48_000, 32, 256).unwrap();
    assert_eq!(flac_ls[42 + 3] & 0xF0, 0x80, "expected left-side mode");
    assert_eq!(read_all(&flac_ls).unwrap(), vec![l_ls, r_ls]);

    // 3. Constant non-zero R, R + zero-mean 12-bit white noise on L -> right-side (0x90) wins!
    let l_sr: Vec<i32> = small_noise.iter().map(|&d| dc + d).collect();
    let r_sr = vec![dc; frames];
    let flac_sr = encode_pcm(&[&l_sr, &r_sr], 48_000, 32, 256).unwrap();
    assert_eq!(flac_sr[42 + 3] & 0xF0, 0x90, "expected right-side mode");
    assert_eq!(read_all(&flac_sr).unwrap(), vec![l_sr, r_sr]);

    // 4. Anti-phase 32-bit noise (R = -L, mid = 0 Constant, 33-bit side) -> mid-side (0xA0) wins!
    let l_ms: Vec<i32> = (0..frames).map(|_| next_i32().max(-i32::MAX)).collect();
    let r_ms: Vec<i32> = l_ms.iter().map(|&x| -x).collect();
    let flac_ms = encode_pcm(&[&l_ms, &r_ms], 48_000, 32, 256).unwrap();
    assert_eq!(flac_ms[42 + 3] & 0xF0, 0xA0, "expected mid-side mode");
    assert_eq!(read_all(&flac_ms).unwrap(), vec![l_ms, r_ms]);

    // 5. Independent full-scale 32-bit white noise on L and R -> independent (0x10) wins,
    // and 33-bit side cleanly falls back to Verbatim without overflow!
    let l_noise: Vec<i32> = (0..frames).map(|_| next_i32()).collect();
    let r_noise: Vec<i32> = (0..frames).map(|_| next_i32()).collect();
    let flac_noise = encode_pcm(&[&l_noise, &r_noise], 48_000, 32, 256).unwrap();
    assert_eq!(flac_noise[42 + 3] & 0xF0, 0x10, "expected independent mode");
    assert_eq!(read_all(&flac_noise).unwrap(), vec![l_noise, r_noise]);

    // 5. Hand-crafted 32-bit frame for each stereo ch_code (0x1, 0x8, 0x9, 0xA) with extreme 33-bit side.
    let pairs = [
        (i32::MAX, i32::MIN),
        (i32::MIN, i32::MAX),
        (i32::MIN, i32::MIN),
        (i32::MAX, i32::MAX),
    ];
    for ch_code in [0x1u8, 0x8, 0x9, 0xA] {
        let mut out = b"fLaC\x80\0\0\x22".to_vec();
        out.extend([0u8; 10]);
        let packed = (48_000u64 << 44) | (1u64 << 41) | (31u64 << 36) | 4;
        out.extend(packed.to_be_bytes());
        out.extend([0u8; 16]);

        let start = out.len();
        out.extend([0xFF, 0xF8, 0x7A, (ch_code << 4) | 0x0E, 0x00, 0x00, 0x03]);
        out.push(crc8(&out[start..]));

        let (sub0, bps0, sub1, bps1): (Vec<i64>, u32, Vec<i64>, u32) = match ch_code {
            0x1 => (
                pairs.iter().map(|&(l, _)| i64::from(l)).collect(),
                32,
                pairs.iter().map(|&(_, r)| i64::from(r)).collect(),
                32,
            ),
            0x8 => (
                pairs.iter().map(|&(l, _)| i64::from(l)).collect(),
                32,
                pairs
                    .iter()
                    .map(|&(l, r)| i64::from(l) - i64::from(r))
                    .collect(),
                33,
            ),
            0x9 => (
                pairs
                    .iter()
                    .map(|&(l, r)| i64::from(l) - i64::from(r))
                    .collect(),
                33,
                pairs.iter().map(|&(_, r)| i64::from(r)).collect(),
                32,
            ),
            _ => (
                pairs
                    .iter()
                    .map(|&(l, r)| (i64::from(l) + i64::from(r)) >> 1)
                    .collect(),
                32,
                pairs
                    .iter()
                    .map(|&(l, r)| i64::from(l) - i64::from(r))
                    .collect(),
                33,
            ),
        };

        let mut bits = Vec::new();
        for (sub, bps) in [(&sub0, bps0), (&sub1, bps1)] {
            // VERBATIM subframe header: 0000001_0
            bits.extend([false, false, false, false, false, false, true, false]);
            for &v in sub {
                for bit in (0..bps).rev() {
                    bits.push(((v >> bit) & 1) != 0);
                }
            }
        }
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        for byte_bits in bits.as_chunks::<8>().0 {
            let mut b = 0u8;
            for (i, &on) in byte_bits.iter().enumerate() {
                b |= u8::from(on) << (7 - i);
            }
            out.push(b);
        }
        let crc = crc16(&out[start..]);
        out.extend(crc.to_be_bytes());

        let decoded = read_all(&out).unwrap();
        let want_l: Vec<i32> = pairs.iter().map(|&(l, _)| l).collect();
        let want_r: Vec<i32> = pairs.iter().map(|&(_, r)| r).collect();
        assert_eq!(decoded, vec![want_l, want_r], "ch_code={ch_code:#x}");
    }
}

#[test]
fn streaminfo_md5_matches_rfc_9639_at_every_bit_depth() {
    let md5_hex = |channels: &[&[i32]], bps: u8| -> String {
        let flac = encode_pcm(channels, 48_000, bps, 16).unwrap();
        let reader = Reader::new(&flac).unwrap();
        reader
            .info()
            .md5
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };

    assert_eq!(
        md5_hex(&[&[1, 127], &[-2, -128]], 8),
        "a01f16851d4fcf9c1ac030974fd2af89"
    );
    assert_eq!(
        md5_hex(&[&[1, 2047], &[-2, -2048]], 12),
        "4ba994441714bc311a433e7d7ed1b9ba"
    );
    assert_eq!(
        md5_hex(&[&[1, 32_767], &[-2, -32_768]], 16),
        "1ac15893a0a9ce98101edf2d96b64ab5"
    );
    assert_eq!(
        md5_hex(&[&[1, 524_287], &[-2, -524_288]], 20),
        "f1bf219384a7f45064d34106da6b08ae"
    );
    assert_eq!(
        md5_hex(&[&[1, 32_767], &[-2, -32_768]], 24),
        "27b53d535f8a22ca8ab186ac6d068e1c"
    );
    assert_eq!(
        md5_hex(&[&[1, i32::MAX], &[-2, i32::MIN]], 32),
        "9da3ff66587a2bd1a7861a1fed31ddce"
    );
}

#[test]
fn rfc_9639_rejects_sr_code_15_and_bad_metadata_block_order_or_type_127() {
    let base = encode_stereo(&[0i32; 64], 48_000, 16, 32).unwrap();

    // 1. sr_code == 15 (0b1111) in frame header byte 2 -> FlacError::BadSync.
    let mut bad_sr = base.clone();
    bad_sr[42 + 2] = (bad_sr[42 + 2] & 0xF0) | 0x0F;
    // Even if CRC8 matches, sr_code == 15 must be rejected as BadSync!
    bad_sr[42 + 7] = crc8(&bad_sr[42..42 + 7]);
    assert_eq!(
        Reader::new(&bad_sr).unwrap().next_frame(),
        Err(FlacError::BadSync)
    );

    // 2. Non-STREAMINFO block first (PADDING block before STREAMINFO) -> MissingStreamInfo.
    let mut padding_first = b"fLaC".to_vec();
    padding_first.extend_from_slice(&[0x01, 0x00, 0x00, 0x04, 0, 0, 0, 0]); // PADDING first
    padding_first.extend_from_slice(&base[4..]); // STREAMINFO second
    assert_eq!(
        Reader::new(&padding_first).unwrap_err(),
        FlacError::MissingStreamInfo
    );

    // 3. Duplicate STREAMINFO block -> InvalidInput.
    let mut dup_si = Vec::new();
    dup_si.extend_from_slice(&base[..42]);
    dup_si[4] = 0x00; // first STREAMINFO is_last = 0
    dup_si.extend_from_slice(&base[4..]); // second STREAMINFO + frames
    assert!(matches!(
        Reader::new(&dup_si),
        Err(FlacError::InvalidInput(_))
    ));

    // 4. Metadata block type 127 (0x7F), both as first block and after STREAMINFO -> InvalidInput.
    let type127_first = b"fLaC\xFF\x00\x00\x00".to_vec();
    assert!(matches!(
        Reader::new(&type127_first),
        Err(FlacError::InvalidInput(_))
    ));

    let mut type127_second = Vec::new();
    type127_second.extend_from_slice(&base[..42]);
    type127_second[4] = 0x00; // is_last = 0
    type127_second.extend_from_slice(&[0xFF, 0x00, 0x00, 0x00]); // is_last = 1, type = 127
    type127_second.extend_from_slice(&base[42..]);
    assert!(matches!(
        Reader::new(&type127_second),
        Err(FlacError::InvalidInput(_))
    ));
}

#[test]
fn encode_pcm_validates_inputs_and_handles_empty_stream() {
    let empty: &[&[i32]] = &[];
    assert!(matches!(
        encode_pcm(empty, 48_000, 16, 256),
        Err(FlacError::InvalidInput(_))
    ));
    let nine: [&[i32]; 9] = [&[0]; 9];
    assert!(matches!(
        encode_pcm(&nine, 48_000, 16, 256),
        Err(FlacError::InvalidInput(_))
    ));
    assert!(matches!(
        encode_pcm(&[&[0, 1], &[0]], 48_000, 16, 256),
        Err(FlacError::InvalidInput(_))
    ));
    assert!(matches!(
        encode_pcm(&[&[0]], 48_000, 15, 256),
        Err(FlacError::UnsupportedFormat(_))
    ));
    assert!(matches!(
        encode_pcm(&[&[128]], 48_000, 8, 256),
        Err(FlacError::InvalidInput(_))
    ));

    // Empty 0-frame stream produces valid header and decodes to 0 frames.
    let zero = encode_pcm(&[&[], &[], &[]], 48_000, 24, 256).unwrap();
    let decoded = read_all(&zero).unwrap();
    assert_eq!(decoded, vec![Vec::<i32>::new(); 3]);
}
