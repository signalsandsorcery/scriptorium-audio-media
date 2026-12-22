use scriptorium_flac::{FlacError, decode_stereo, encode_stereo, parse_stream_info};

fn seed_stream() -> Vec<u8> {
    let sr = 48_000u32;
    let mut pcm = Vec::with_capacity(256 * 2);
    for f in 0..256 {
        let t = f as f64 / sr as f64;
        pcm.push(((2.0 * std::f64::consts::PI * 220.0 * t).sin() * 10_000.0) as i32);
        pcm.push(((2.0 * std::f64::consts::PI * 330.0 * t).sin() * 10_000.0) as i32);
    }
    encode_stereo(&pcm, sr, 16, 256).expect("encode seed flac")
}

#[test]
fn metadata_block_skip_and_cap_guard() {
    let mut base = seed_stream();
    // Clear is_last bit on STREAMINFO (byte 4) and insert one PADDING block (type 1, is_last = 1, 16 bytes).
    base[4] &= 0x7F;
    let mut with_pad = Vec::with_capacity(base.len() + 20);
    with_pad.extend_from_slice(&base[..42]);
    with_pad.extend_from_slice(&[0x81, 0x00, 0x00, 0x10]); // is_last=1, type=1 (PADDING), len=16
    with_pad.extend_from_slice(&[0u8; 16]);
    with_pad.extend_from_slice(&base[42..]);
    let (info, decoded) = decode_stereo(&with_pad).expect("padding block skipped zero-alloc");
    assert_eq!(info.sample_rate, 48_000);
    assert_eq!(decoded.len(), 256 * 2);

    // Oversized PADDING claiming 16 MiB against tiny body -> immediate Truncated error, zero allocation.
    let mut huge_pad = Vec::new();
    huge_pad.extend_from_slice(&base[..42]);
    huge_pad.extend_from_slice(&[0x81, 0xFF, 0xFF, 0xFF]);
    assert_eq!(
        parse_stream_info(&huge_pad).unwrap_err(),
        FlacError::Truncated
    );

    // Repeated 70 zero-length APPLICATION blocks (> MAX_METADATA_BLOCKS = 64) -> rejected cleanly.
    let mut flood = Vec::new();
    flood.extend_from_slice(&base[..42]);
    for i in 0..70 {
        let hdr = if i == 69 { 0x82 } else { 0x02 }; // type 2 (APPLICATION), len 0
        flood.extend_from_slice(&[hdr, 0x00, 0x00, 0x00]);
    }
    assert!(matches!(
        parse_stream_info(&flood),
        Err(FlacError::UnsupportedFormat("too many metadata blocks"))
    ));
}

#[test]
fn seektable_monotonicity_check() {
    fn validate_seektable(offsets: &[u64], total_samples: u64) -> Result<(), &'static str> {
        let mut prev: Option<u64> = None;
        for &off in offsets {
            if off > total_samples {
                return Err("out-of-range seek offset");
            }
            if let Some(p) = prev
                && off <= p
            {
                return Err("non-monotonic or duplicate seek offset");
            }
            prev = Some(off);
        }
        Ok(())
    }

    assert!(validate_seektable(&[0, 4096, 8192, 12288], 16384).is_ok());
    assert_eq!(
        validate_seektable(&[0, 8192, 4096], 16384),
        Err("non-monotonic or duplicate seek offset")
    );
    assert_eq!(
        validate_seektable(&[0, 4096, 4096], 16384),
        Err("non-monotonic or duplicate seek offset")
    );
    assert_eq!(
        validate_seektable(&[0, 4096, 20000], 16384),
        Err("out-of-range seek offset")
    );
}
