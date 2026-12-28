//! FLAC through the codec gives the samples that the same sound has as a WAV file.

use scriptorium_codec::flac::{FlacError, FlacReader, decode_flac, is_flac};
use scriptorium_codec::{SampleFormat, decode, encode_wav};

#[test]
fn a_flac_file_and_a_wav_file_of_one_sound_give_the_same_samples() {
    for (bits, format) in [(16, SampleFormat::I16), (24, SampleFormat::I24)] {
        // The whole range, both ends included.
        let most = (1i32 << (bits - 1)) - 1;
        let value = |n: i32| (n.wrapping_mul(1_664_525) % most).max(-most);
        let mut sound: Vec<i32> = (0..6_000).map(value).collect();
        sound[..2].copy_from_slice(&[most, -most - 1]);
        let flac = scriptorium_flac::encode_stereo(&sound, 44_100, bits, 1_024).unwrap();
        let planar: Vec<Vec<f32>> = (0..2)
            .map(|c| {
                let channel = sound.iter().skip(c).step_by(2);
                channel.map(|x| *x as f32 / (most as f32 + 1.0)).collect()
            })
            .collect();
        let wav = decode(&encode_wav(&planar, 44_100, format).unwrap(), 2).unwrap();

        let read = decode_flac(&flac, 2, 3_000).unwrap();
        assert_eq!(read.info.sample_rate, 44_100);
        for (c, channel) in read.channels.iter().enumerate() {
            assert_eq!(channel, wav.channel(c), "{bits} bits, channel {c}");
        }
        assert_eq!(decode_flac(&flac, 0, 3_000).unwrap().channels.len(), 1);
        let long = decode_flac(&flac, 2, 2_999);
        assert_eq!(long, Err(FlacError::LengthMismatch));
    }
}

#[test]
fn a_flac_file_is_known_by_its_first_bytes() {
    let sound: Vec<i32> = (0..64).collect();
    let flac = scriptorium_flac::encode_stereo(&sound, 48_000, 16, 32).unwrap();
    assert!(is_flac(&flac));
    let wav = encode_wav(&[[0.0f32; 4]], 48_000, SampleFormat::I16).unwrap();
    assert!(!is_flac(&wav));
    assert!(FlacReader::open(&wav, 2).is_err());
}

#[test]
fn flac_32bit_and_multichannel_match_wav_i32_decoding() {
    let ch0 = [
        i32::MIN,
        i32::MAX,
        0,
        1,
        -1,
        (1 << 24) + 1,
        (1 << 24) + 3,
        0x4000_0000,
    ];
    let ch1 = [
        i32::MAX,
        i32::MIN,
        -0x4000_0000,
        0x2000_0000,
        123_456_789,
        -123_456_789,
        0,
        -1,
    ];
    let ch2 = [0, 100, -100, 0x1000_0000, -0x1000_0000, 7, -7, 42];
    let flac = scriptorium_flac::encode_pcm(&[&ch0, &ch1, &ch2], 96_000, 32, 64).unwrap();
    let read = decode_flac(&flac, 3, 16).unwrap();
    assert_eq!(read.info.sample_rate, 96_000);
    assert_eq!(read.info.channels, 3);
    assert_eq!(read.info.bits_per_sample, 32);

    // Compare against raw 32-bit PCM WAV decoded by `scriptorium_codec::decode`.
    let scale = 1.0_f64 / ((1u64 << 31) as f64);
    for (c, raw) in [&ch0, &ch1, &ch2].into_iter().enumerate() {
        let want: Vec<f32> = raw.iter().map(|&v| (v as f64 * scale) as f32).collect();
        let got_bits: Vec<u32> = read.channels[c].iter().map(|v| v.to_bits()).collect();
        let want_bits: Vec<u32> = want.iter().map(|v| v.to_bits()).collect();
        assert_eq!(got_bits, want_bits, "32-bit channel {c}");
    }
    assert_eq!(read.channels[0][0], -1.0);
    assert_eq!(read.channels[0][1], 1.0);
}
