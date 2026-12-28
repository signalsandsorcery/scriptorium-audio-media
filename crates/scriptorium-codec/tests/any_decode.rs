//! Unified `decode_any_bytes` across WAV, RF64, AIFF, AIFF-C, QOA, and FLAC.

use scriptorium_codec::qoa::{decode_qoa, encode_qoa};
use scriptorium_codec::{AudioFormat, DecodeError, SampleFormat, decode_any_bytes, encode_wav};

#[test]
fn decode_any_bytes_dispatches_wav_aiff_qoa_and_flac() {
    let rate = 48_000u32;
    let frames = 1_200usize;
    let ch0: Vec<f32> = (0..frames)
        .map(|i| 0.5 * ((i as f32 * 0.05).sin()))
        .collect();
    let ch1: Vec<f32> = (0..frames)
        .map(|i| -0.4 * ((i as f32 * 0.03).cos()))
        .collect();
    let ch2: Vec<f32> = (0..frames)
        .map(|i| 0.25 * ((i as f32 * 0.07).sin()))
        .collect();

    // 1. WAV (3 channels, keep 2)
    let wav_bytes = encode_wav(&[&ch0[..], &ch1[..], &ch2[..]], rate, SampleFormat::F32).unwrap();
    let wav_dec = decode_any_bytes(&wav_bytes, 2).unwrap();
    assert_eq!(wav_dec.format, AudioFormat::Wav);
    assert_eq!((wav_dec.channels, wav_dec.frames), (2, frames));
    assert_eq!(wav_dec.sample_rate, 48_000.0);
    assert_eq!(wav_dec.channel(0), &ch0[..]);
    assert_eq!(wav_dec.channel(1), &ch1[..]);

    // 2. QOA (3 channels, keep all vs keep 2)
    let qoa_bytes = encode_qoa(&[&ch0[..], &ch1[..], &ch2[..]], rate).unwrap();
    let qoa_ref = decode_qoa(&qoa_bytes).unwrap();
    let qoa_all = decode_any_bytes(&qoa_bytes, 8).unwrap();
    assert_eq!(qoa_all.format, AudioFormat::Qoa);
    assert_eq!((qoa_all.channels, qoa_all.frames), (3, frames));
    assert_eq!(qoa_all.sample_rate, 48_000.0);
    for c in 0..3 {
        assert_eq!(qoa_all.channel(c), &qoa_ref.channels[c][..]);
    }
    let qoa_two = decode_any_bytes(&qoa_bytes, 2).unwrap();
    assert_eq!(qoa_two.channels, 2);
    assert_eq!(qoa_two.channel(0), &qoa_ref.channels[0][..]);
    assert_eq!(qoa_two.channel(1), &qoa_ref.channels[1][..]);

    // 3. FLAC (3 channels 24-bit, keep all vs keep 1)
    let scale24 = (1i32 << 23) as f32;
    let i0: Vec<i32> = ch0.iter().map(|&s| (s * scale24) as i32).collect();
    let i1: Vec<i32> = ch1.iter().map(|&s| (s * scale24) as i32).collect();
    let i2: Vec<i32> = ch2.iter().map(|&s| (s * scale24) as i32).collect();
    let flac_bytes =
        scriptorium_flac::encode_pcm_with_seektable(&[&i0, &i1, &i2], rate, 24, 256, 512).unwrap();
    let flac_all = decode_any_bytes(&flac_bytes, 8).unwrap();
    assert_eq!(flac_all.format, AudioFormat::Flac);
    assert_eq!((flac_all.channels, flac_all.frames), (3, frames));
    assert_eq!(flac_all.sample_rate, 48_000.0);
    let want0: Vec<f32> = i0.iter().map(|&x| x as f32 / scale24).collect();
    assert_eq!(flac_all.channel(0), &want0[..]);

    let flac_mono = decode_any_bytes(&flac_bytes, 1).unwrap();
    assert_eq!(flac_mono.channels, 1);
    assert_eq!(flac_mono.channel(0), &want0[..]);

    // 4. AIFF (16-bit big-endian): FORM body = 4 (AIFF) + 26 (COMM) + 20 (SSND) = 50 (0x32)
    let mut aiff = b"FORM\0\0\0\x32AIFFCOMM\0\0\0\x12\0\x01\0\0\0\x02\0\x10".to_vec();
    aiff.extend_from_slice(&[0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]); // 48 kHz
    aiff.extend_from_slice(b"SSND\0\0\0\x0C\0\0\0\0\0\0\0\0\x40\x00\xC0\x00");
    let aiff_dec = decode_any_bytes(&aiff, 2).unwrap();
    assert_eq!(aiff_dec.format, AudioFormat::Aiff);
    assert_eq!(aiff_dec.channel(0), &[0.5, -0.5]);

    // 5. Errors on damaged / non-audio bytes
    assert_eq!(
        decode_any_bytes(b"not audio", 2),
        Err(DecodeError::NotAudio)
    );
    assert!(decode_any_bytes(&flac_bytes[..50], 2).is_err());
    assert!(decode_any_bytes(&qoa_bytes[..20], 2).is_err());
}
