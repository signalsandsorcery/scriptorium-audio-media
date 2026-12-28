//! `get_or_decode`, with small 16-bit WAV files.

use std::convert::Infallible;

use scriptorium_codec::DecodeError;
use scriptorium_store::{FileError, LoadError, NoRoom, Store};

/// Interleaved 16-bit PCM at 48 kHz.
fn wav(channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = u32::try_from(samples.len() * 2).unwrap();
    let mut file = Vec::new();
    file.extend(b"RIFF");
    file.extend((36 + data_len).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(channels.to_le_bytes());
    file.extend(48_000_u32.to_le_bytes());
    file.extend((48_000 * u32::from(channels) * 2).to_le_bytes());
    file.extend((channels * 2).to_le_bytes());
    file.extend(16_u16.to_le_bytes());
    file.extend(b"data");
    file.extend(data_len.to_le_bytes());
    file.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    file
}

fn read(file: Vec<u8>) -> impl FnOnce() -> Result<Vec<u8>, Infallible> {
    move || Ok(file)
}

fn near(samples: Option<&[f32]>, expected: &[f32]) -> bool {
    samples.is_some_and(|samples| {
        samples.len() == expected.len()
            && samples
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 0.001)
    })
}

#[test]
fn decodes_and_keeps_the_chosen_channels() {
    let store = Store::new(None);
    let file = wav(2, &[16_384, -16_384, 0, 8_192]);
    let stereo = store
        .get_or_decode(&"stereo", 8, read(file.clone()))
        .unwrap();
    assert_eq!((stereo.channel_count(), stereo.rate()), (2, 48_000.0));
    assert!(near(stereo.channel(0), &[0.5, 0.0]));
    assert!(near(stereo.channel(1), &[-0.5, 0.25]));

    let mono = store.get_or_decode(&"mono", 1, read(file)).unwrap();
    assert_eq!((mono.channel_count(), mono.frames()), (1, 2));
    assert!(near(mono.channel(0), &[0.5, 0.0]));
    assert_eq!(store.stats().bytes_used, 16 + 8);
}

#[test]
fn a_file_with_more_than_eight_channels_is_refused() {
    let store = Store::new(None);
    let result = store.get_or_decode(&"a", usize::MAX, read(wav(10, &[0; 10])));
    assert!(matches!(
        result,
        Err(LoadError::Load(FileError::Decode(
            DecodeError::UnsupportedChannels(10)
        )))
    ));
    assert_eq!(store.stats().bytes_used, 0);
}

#[test]
fn a_file_without_samples_is_an_empty_sound() {
    let store = Store::new(Some(0));
    let handle = store.get_or_decode(&"a", 2, read(wav(1, &[]))).unwrap();
    assert_eq!(handle.frames(), 0);
}

#[test]
fn a_stored_sound_is_not_read_again() {
    let store = Store::new(None);
    store.get_or_decode(&"a", 1, read(wav(1, &[1]))).unwrap();
    let again = store.get_or_decode(&"a", 1, || -> Result<Vec<u8>, ()> {
        panic!("read ran for a stored sound")
    });
    assert!(again.is_ok());
}

#[test]
fn a_file_that_does_not_fit_is_refused() {
    let store = Store::new(Some(8));
    let refused = store.get_or_decode(&"a", 1, read(wav(1, &[0; 3])));
    assert!(matches!(
        refused,
        Err(LoadError::NoRoom(NoRoom {
            needed: 12,
            free: 8
        }))
    ));
    assert_eq!(store.stats().bytes_used, 0);
    assert!(store.get_or_decode(&"b", 1, read(wav(1, &[0; 2]))).is_ok());
}

#[test]
fn bad_files_and_failed_reads_are_reported() {
    let store = Store::new(Some(100));
    let junk = store.get_or_decode(&"a", 2, read(b"not a sound file".to_vec()));
    assert!(matches!(junk, Err(LoadError::Load(FileError::Decode(_)))));
    let missing = store.get_or_decode(&"a", 2, || Err::<Vec<u8>, _>("missing"));
    assert!(matches!(
        missing,
        Err(LoadError::Load(FileError::Read("missing")))
    ));
    let stats = store.stats();
    assert_eq!((stats.bytes_used, stats.sounds), (0, 0));
}

#[test]
fn store_loads_qoa_and_flac_with_channel_clamping_and_byte_limits() {
    use scriptorium_codec::qoa::{decode_qoa, encode_qoa};

    let frames = 6_000usize; // > 1 QOA frame (5120) and multiple FLAC blocks
    let left: Vec<f32> = (0..frames)
        .map(|i| 0.5 * ((i as f32 * 0.04).sin()))
        .collect();
    let right: Vec<f32> = (0..frames)
        .map(|i| -0.35 * ((i as f32 * 0.06).cos()))
        .collect();
    let third: Vec<f32> = (0..frames)
        .map(|i| 0.2 * ((i as f32 * 0.02).sin()))
        .collect();

    let qoa_bytes = encode_qoa(&[&left[..], &right[..], &third[..]], 48_000).unwrap();
    let qoa_expected = decode_qoa(&qoa_bytes).unwrap();

    let flac_i0: Vec<i32> = (0..frames)
        .map(|i| ((i as i32 * 31) % 30_000) - 15_000)
        .collect();
    let flac_i1: Vec<i32> = (0..frames)
        .map(|i| -(((i as i32 * 17) % 24_000) - 12_000))
        .collect();
    let flac_bytes = scriptorium_codec::flac::decode_flac(
        &{
            // Encode via wav -> decode or build FLAC header + frames directly via codec round-trip
            // Use a 24-bit stereo WAV compared against FLAC via codec's re-exported types:
            let mut f = Vec::new();
            // Build a multi-block 16-bit stereo FLAC stream using VERBATIM frames (no extra dev-dep needed!)
            f.extend_from_slice(b"fLaC\x80\0\0\x22");
            f.extend_from_slice(&256u16.to_be_bytes());
            f.extend_from_slice(&256u16.to_be_bytes());
            f.extend_from_slice(&[0; 6]);
            let packed = (48_000u64 << 44) | (1u64 << 41) | (15u64 << 36) | (frames as u64);
            f.extend_from_slice(&packed.to_be_bytes());
            f.extend_from_slice(&[0; 16]);
            let mut pos = 0usize;
            let mut fn_idx = 0u8;
            while pos < frames {
                let n = (frames - pos).min(256);
                let start = f.len();
                f.extend_from_slice(&[0xFF, 0xF8, 0x7A, 0x18, fn_idx]);
                f.extend_from_slice(&((n - 1) as u16).to_be_bytes());
                let crc8 = f[start..].iter().fold(0u8, |mut c, &b| {
                    c ^= b;
                    for _ in 0..8 {
                        c = if c & 0x80 != 0 {
                            (c << 1) ^ 0x07
                        } else {
                            c << 1
                        };
                    }
                    c
                });
                f.push(crc8);
                for ch_src in [&flac_i0[pos..pos + n], &flac_i1[pos..pos + n]] {
                    f.push(0x02); // VERBATIM, wasted=0
                    for &s in ch_src {
                        f.extend_from_slice(&(s as i16).to_be_bytes());
                    }
                }
                let crc16 = f[start..].iter().fold(0u16, |mut c, &b| {
                    c ^= u16::from(b) << 8;
                    for _ in 0..8 {
                        c = if c & 0x8000 != 0 {
                            (c << 1) ^ 0x8005
                        } else {
                            c << 1
                        };
                    }
                    c
                });
                f.extend_from_slice(&crc16.to_be_bytes());
                pos += n;
                fn_idx += 1;
            }
            f
        },
        2,
        frames as u64,
    )
    .unwrap();
    // Re-create the exact FLAC bytes for Store tests:
    let make_flac = || {
        let mut f = Vec::new();
        f.extend_from_slice(b"fLaC\x80\0\0\x22");
        f.extend_from_slice(&256u16.to_be_bytes());
        f.extend_from_slice(&256u16.to_be_bytes());
        f.extend_from_slice(&[0; 6]);
        let packed = (48_000u64 << 44) | (1u64 << 41) | (15u64 << 36) | (frames as u64);
        f.extend_from_slice(&packed.to_be_bytes());
        f.extend_from_slice(&[0; 16]);
        let mut pos = 0usize;
        let mut fn_idx = 0u8;
        while pos < frames {
            let n = (frames - pos).min(256);
            let start = f.len();
            f.extend_from_slice(&[0xFF, 0xF8, 0x7A, 0x18, fn_idx]);
            f.extend_from_slice(&((n - 1) as u16).to_be_bytes());
            let crc8 = f[start..].iter().fold(0u8, |mut c, &b| {
                c ^= b;
                for _ in 0..8 {
                    c = if c & 0x80 != 0 {
                        (c << 1) ^ 0x07
                    } else {
                        c << 1
                    };
                }
                c
            });
            f.push(crc8);
            for ch_src in [&flac_i0[pos..pos + n], &flac_i1[pos..pos + n]] {
                f.push(0x02);
                for &s in ch_src {
                    f.extend_from_slice(&(s as i16).to_be_bytes());
                }
            }
            let crc16 = f[start..].iter().fold(0u16, |mut c, &b| {
                c ^= u16::from(b) << 8;
                for _ in 0..8 {
                    c = if c & 0x8000 != 0 {
                        (c << 1) ^ 0x8005
                    } else {
                        c << 1
                    };
                }
                c
            });
            f.extend_from_slice(&crc16.to_be_bytes());
            pos += n;
            fn_idx += 1;
        }
        f
    };
    let raw_flac = make_flac();

    let store = Store::new(None);
    let qoa_handle = store
        .get_or_decode(&"qoa_2ch", 2, read(qoa_bytes.clone()))
        .unwrap();
    assert_eq!(
        (
            qoa_handle.channel_count(),
            qoa_handle.frames(),
            qoa_handle.rate()
        ),
        (2, frames, 48_000.0)
    );
    assert_eq!(qoa_handle.channel(0), Some(&qoa_expected.channels[0][..]));
    assert_eq!(qoa_handle.channel(1), Some(&qoa_expected.channels[1][..]));

    let flac_handle = store
        .get_or_decode(&"flac_stereo", 8, read(raw_flac.clone()))
        .unwrap();
    assert_eq!(
        (
            flac_handle.channel_count(),
            flac_handle.frames(),
            flac_handle.rate()
        ),
        (2, frames, 48_000.0)
    );
    assert_eq!(flac_handle.channel(0), Some(&flac_bytes.channels[0][..]));
    assert_eq!(flac_handle.channel(1), Some(&flac_bytes.channels[1][..]));

    // Tight byte-limit store refuses oversized QOA & FLAC up front with exact `needed` bytes!
    let tiny = Store::new(Some(1_000));
    let want_needed = (frames * 2 * 4) as u64;
    let qoa_no_room = tiny.get_or_decode(&"qoa", 2, read(qoa_bytes.clone()));
    assert!(matches!(
        qoa_no_room,
        Err(LoadError::NoRoom(NoRoom { needed, free: 1_000 })) if needed == want_needed
    ));
    let flac_no_room = tiny.get_or_decode(&"flac", 2, read(raw_flac.clone()));
    assert!(matches!(
        flac_no_room,
        Err(LoadError::NoRoom(NoRoom { needed, free: 1_000 })) if needed == want_needed
    ));
    assert_eq!(tiny.stats().bytes_used, 0);

    // Truncated QOA and FLAC are rejected cleanly without leaking reserved bytes.
    assert!(matches!(
        store.get_or_decode(&"bad_qoa", 2, read(qoa_bytes[..64].to_vec())),
        Err(LoadError::Load(FileError::Decode(_)))
    ));
    assert!(matches!(
        store.get_or_decode(&"bad_flac", 2, read(raw_flac[..64].to_vec())),
        Err(LoadError::Load(FileError::Decode(_)))
    ));
}
