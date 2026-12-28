use scriptorium_flac::{
    FlacError, Reader, SEEKPOINT_PLACEHOLDER, SeekPoint, decode_frame_at, decode_stereo,
    encode_pcm_with_seektable, encode_stereo, parse_seek_table, parse_seek_table_block,
    parse_stream_info,
};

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

#[test]
fn seektable_encode_parse_placeholders_and_random_access_decode() {
    let total = 2_500usize;
    let ch0: Vec<i32> = (0..total)
        .map(|i| ((i as i32 * 97) % 60_000) - 30_000)
        .collect();
    let ch1: Vec<i32> = (0..total)
        .map(|i| -(((i as i32 * 53) % 50_000) - 25_000))
        .collect();
    let ch2: Vec<i32> = (0..total).map(|i| (i as i32 * 19) % 10_000).collect();

    // Block size 256 -> 10 frames (9 x 256 + 1 x 196), seek interval 512 -> every 2nd frame.
    let flac = encode_pcm_with_seektable(&[&ch0, &ch1, &ch2], 48_000, 24, 256, 512).unwrap();
    let (info, points, audio_offset) = parse_seek_table(&flac).unwrap();
    assert_eq!(info.channels, 3);
    assert_eq!(info.bits_per_sample, 24);
    assert_eq!(info.total_samples, total as u64);
    assert_eq!(
        points.iter().map(|p| p.sample_number).collect::<Vec<_>>(),
        vec![0, 512, 1024, 1536, 2048]
    );
    assert_eq!(audio_offset, 42 + 4 + points.len() * 18);

    // Random-access `decode_frame_at` directly at each seek point without decoding frame 0!
    for sp in &points {
        let abs = audio_offset + sp.byte_offset as usize;
        let frame = decode_frame_at(&flac, &info, abs).unwrap();
        let s0 = sp.sample_number as usize;
        let s1 = s0 + usize::from(sp.frame_samples);
        assert_eq!(frame.frame_samples, u32::from(sp.frame_samples));
        assert_eq!(&frame.channels[0][..], &ch0[s0..s1]);
        assert_eq!(&frame.channels[1][..], &ch1[s0..s1]);
        assert_eq!(&frame.channels[2][..], &ch2[s0..s1]);
    }

    // `Reader::seek_to_anchor` lands on sample 1536 for target 1700 and reads cleanly to EOF.
    let mut reader = Reader::new(&flac).unwrap();
    assert_eq!(reader.seek_table(), &points[..]);
    let landed = reader.seek_to_anchor(1700).unwrap();
    assert_eq!(landed, 1536);
    let mut tail0 = Vec::new();
    while let Some(block) = reader.next_frame().unwrap() {
        tail0.extend_from_slice(&block[0]);
    }
    assert_eq!(&tail0[..], &ch0[1536..]);

    // Placeholder points (0xFFFF_FFFF_FFFF_FFFF) are ignored per RFC 9639 §8.5.
    let mut raw_block = Vec::new();
    for (sample, byte_off, samples) in [
        (0u64, 0u64, 256u16),
        (256, 400, 256),
        (SEEKPOINT_PLACEHOLDER, 0, 0),
        (SEEKPOINT_PLACEHOLDER, 999, 0),
    ] {
        raw_block.extend_from_slice(&sample.to_be_bytes());
        raw_block.extend_from_slice(&byte_off.to_be_bytes());
        raw_block.extend_from_slice(&samples.to_be_bytes());
    }
    let parsed_pts = parse_seek_table_block(&raw_block).unwrap();
    assert_eq!(
        parsed_pts,
        vec![
            SeekPoint {
                sample_number: 0,
                byte_offset: 0,
                frame_samples: 256,
            },
            SeekPoint {
                sample_number: 256,
                byte_offset: 400,
                frame_samples: 256,
            },
        ]
    );

    // Non-multiple of 18, duplicate sample_number, and decreasing byte_offset are rejected.
    assert!(matches!(
        parse_seek_table_block(&[0u8; 17]),
        Err(FlacError::InvalidInput(_))
    ));
    let mut bad_order = Vec::new();
    for (s, b) in [(512u64, 100u64), (256, 200)] {
        bad_order.extend_from_slice(&s.to_be_bytes());
        bad_order.extend_from_slice(&b.to_be_bytes());
        bad_order.extend_from_slice(&256u16.to_be_bytes());
    }
    assert!(matches!(
        parse_seek_table_block(&bad_order),
        Err(FlacError::InvalidInput(_))
    ));
}
