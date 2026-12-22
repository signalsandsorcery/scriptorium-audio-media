use scriptorium_flac::{decode_stereo, encode_stereo};

#[test]
fn property_matrix_rates_depths_and_mono_stereo() {
    let sample_rates = [22_050u32, 44_100, 48_000, 96_000];
    let bit_depths = [16u8, 24];
    let frames = 512usize;
    let mut combos = 0usize;

    for sr in sample_rates {
        for bps in bit_depths {
            let amp = if bps == 16 { 12_000.0 } else { 3_000_000.0 };
            for is_mono_in_stereo in [true, false] {
                let mut pcm = Vec::with_capacity(frames * 2);
                for f in 0..frames {
                    let t = f as f64 / sr as f64;
                    let l = ((2.0 * std::f64::consts::PI * 220.0 * t).sin() * amp) as i32;
                    let r = if is_mono_in_stereo {
                        l
                    } else {
                        ((2.0 * std::f64::consts::PI * 330.0 * t).sin() * amp) as i32
                    };
                    pcm.push(l);
                    pcm.push(r);
                }
                let encoded = encode_stereo(&pcm, sr, bps, 512).unwrap_or_else(|e| {
                    panic!("encode failed sr={sr} bps={bps} mono={is_mono_in_stereo}: {e}")
                });
                let (info, decoded) = decode_stereo(&encoded).unwrap_or_else(|e| {
                    panic!("decode failed sr={sr} bps={bps} mono={is_mono_in_stereo}: {e}")
                });
                assert_eq!(info.sample_rate, sr);
                assert_eq!(info.bits_per_sample, bps);
                assert_eq!(info.channels, 2);
                assert_eq!(
                    decoded, pcm,
                    "bit-exact mismatch sr={sr} bps={bps} mono={is_mono_in_stereo}"
                );
                combos += 1;
            }
        }
    }
    assert_eq!(combos, 16);
}

#[test]
fn zero_one_two_sample_edge_roundtrips() {
    // Zero-length PCM -> empty valid stream or clean InvalidInput (never panic).
    match encode_stereo(&[], 48_000, 16, 256) {
        Ok(encoded) => {
            let (info, decoded) = decode_stereo(&encoded).expect("decode empty flac");
            assert_eq!(info.sample_rate, 48_000);
            assert!(decoded.is_empty());
        }
        Err(_) => {
            // Clean typed error is acceptable for zero-length input.
        }
    }

    // 1-sample and 2-sample stereo PCM inputs -> bit-exact round-trip with zero panics.
    for frames in [1usize, 2] {
        let pcm: Vec<i32> = (0..frames)
            .flat_map(|i| [(i as i32 + 1) * 123, -((i as i32 + 1) * 321)])
            .collect();
        let encoded = encode_stereo(&pcm, 48_000, 16, 256).expect("encode tiny flac");
        let (_info, decoded) = decode_stereo(&encoded).expect("decode tiny flac");
        assert_eq!(decoded, pcm, "bit-exact mismatch for frames={frames}");
    }
}
