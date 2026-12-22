use scriptorium_flac::{FlacError, decode_stereo, encode_stereo, parse_stream_info};

#[test]
fn variable_blocksize_with_partial_tail_bit_exact() {
    let sr = 48_000u32;
    let frames = 4_096 + 333; // guarantees a partial tail block for every tested blocksize
    let mut pcm = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let t = f as f64 / sr as f64;
        pcm.push(((2.0 * std::f64::consts::PI * 220.0 * t).sin() * 12_000.0) as i32);
        pcm.push(((2.0 * std::f64::consts::PI * 330.0 * t).sin() * 10_500.0) as i32);
    }
    for block_size in [192usize, 512, 1024, 2048, 4096] {
        let encoded = encode_stereo(&pcm, sr, 16, block_size)
            .unwrap_or_else(|e| panic!("encode failed bs={block_size}: {e}"));
        let (info, decoded) = decode_stereo(&encoded)
            .unwrap_or_else(|e| panic!("decode failed bs={block_size}: {e}"));
        assert_eq!(info.sample_rate, sr);
        assert_eq!(
            decoded, pcm,
            "bit-exact mismatch for block_size={block_size}"
        );
    }
}

#[test]
fn max_metadata_blocks_boundary_64_ok_65_err() {
    let sr = 48_000u32;
    let pcm: Vec<i32> = (0..128).flat_map(|i| [i * 10, -i * 10]).collect();
    let mut base = encode_stereo(&pcm, sr, 16, 128).expect("encode base");
    base[4] &= 0x7F; // STREAMINFO is block #1, not last

    // Exactly 64 total blocks (1 STREAMINFO + 63 PADDING) -> MUST succeed.
    let mut ok64 = Vec::new();
    ok64.extend_from_slice(&base[..42]);
    for i in 0..63 {
        let hdr = if i == 62 { 0x81 } else { 0x01 };
        ok64.extend_from_slice(&[hdr, 0x00, 0x00, 0x00]);
    }
    ok64.extend_from_slice(&base[42..]);
    let (info, decoded) = decode_stereo(&ok64).expect("64 metadata blocks must be allowed");
    assert_eq!(info.sample_rate, sr);
    assert_eq!(decoded, pcm);

    // Exactly 65 total blocks (1 STREAMINFO + 64 PADDING) -> MUST fail cleanly.
    let mut err65 = Vec::new();
    err65.extend_from_slice(&base[..42]);
    for i in 0..64 {
        let hdr = if i == 63 { 0x81 } else { 0x01 };
        err65.extend_from_slice(&[hdr, 0x00, 0x00, 0x00]);
    }
    assert!(matches!(
        parse_stream_info(&err65),
        Err(FlacError::UnsupportedFormat("too many metadata blocks"))
    ));
}
