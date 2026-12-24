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
