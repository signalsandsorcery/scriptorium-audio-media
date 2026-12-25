//! Every frame says its sample rate and its sample size itself, where RFC 9639 has a code for them.
//!
//! Apple's decoder reads no stream whose frames leave both to the stream's head, which is what 0.3.0 wrote. The last
//! test asks that decoder, where it is installed. It reads and writes files only: no sound device is opened.

mod common;

use common::{FIRST_FRAME, as_0_3_0, sound};
use scriptorium_flac::{decode_stereo, encode_stereo, index_flac};

/// The third and fourth byte of every frame of a stream, which must all be alike but for the way the two channels
/// are written: the high half of the fourth byte is taken off.
fn codes(flac: &[u8]) -> (u8, u8) {
    let (_, frames) = index_flac(flac).unwrap();
    assert_eq!(frames[0].byte_offset, FIRST_FRAME);
    let of = |at: usize| (flac[at + 2], flac[at + 3] & 0x0F);
    let first = of(frames[0].byte_offset);
    for frame in &frames {
        assert_eq!(of(frame.byte_offset), first, "frame {}", frame.frame_number);
    }
    first
}

#[test]
fn a_frame_at_48_khz_and_16_bits_says_so() {
    let flac = encode_stereo(&sound(5_000, 16), 48_000, 16, 1_024).unwrap();
    // A block length in 16 bits (7), then 48 kHz (10). Then 16 bits (0b100) and the bit that is always 0.
    assert_eq!(codes(&flac), (0x7A, 0x08));
}

#[test]
fn a_frame_at_44_1_khz_and_24_bits_says_so() {
    let flac = encode_stereo(&sound(5_000, 24), 44_100, 24, 1_024).unwrap();
    // 44.1 kHz is 9, and 24 bits are 0b110.
    assert_eq!(codes(&flac), (0x79, 0x0C));
}

/// A rate that RFC 9639 has no code for stands in the frame, after the block's length: as whole kHz if it is that and
/// at most 255, else in Hz if two bytes hold it, else in tens of Hz. Only what none of these can hold is left out.
#[test]
fn a_rate_outside_the_table_is_written_into_each_frame() {
    let rates: [(u32, u8, &[u8]); 13] = [
        (12_000, 12, &[12]),
        (64_000, 12, &[64]),
        (255_000, 12, &[255]),
        (11_025, 13, &[0x2B, 0x11]),
        (37_800, 13, &[0x93, 0xA8]),
        (48_001, 13, &[0xBB, 0x81]),
        (65_535, 13, &[0xFF, 0xFF]),
        (256_000, 14, &[0x64, 0x00]),
        (352_800, 14, &[0x89, 0xD0]),
        (384_000, 14, &[0x96, 0x00]),
        (655_350, 14, &[0xFF, 0xFF]),
        (70_001, 0, &[]),
        (700_001, 0, &[]),
    ];
    for (rate, code, number) in rates {
        let samples = sound(300, 16);
        let flac = encode_stereo(&samples, rate, 16, 128).unwrap();
        assert_eq!(codes(&flac), (0x70 | code, 0x08), "{rate} Hz");
        let (_, frames) = index_flac(&flac).unwrap();
        for frame in &frames {
            // Two bytes of sync, two of codes, the frame's number in one byte, the block's length in two.
            let at = frame.byte_offset + 7;
            assert_eq!(&flac[at..at + number.len()], number, "{rate} Hz");
        }
        let (info, read) = decode_stereo(&flac).unwrap();
        assert_eq!((info.sample_rate, read), (rate, samples), "{rate} Hz");
    }
}

/// Table 15 of RFC 9639.
#[test]
fn each_rate_of_the_table_has_its_code() {
    let table = [
        (88_200, 1),
        (176_400, 2),
        (192_000, 3),
        (8_000, 4),
        (16_000, 5),
        (22_050, 6),
        (24_000, 7),
        (32_000, 8),
        (44_100, 9),
        (48_000, 10),
        (96_000, 11),
    ];
    for (rate, code) in table {
        let flac = encode_stereo(&sound(300, 16), rate, 16, 128).unwrap();
        assert_eq!(codes(&flac), (0x70 | code, 0x08), "{rate} Hz");
        let (info, _) = decode_stereo(&flac).unwrap();
        assert_eq!(info.sample_rate, rate);
    }
}

/// The stream of 0.3.0 and the stream of today hold the same samples, and each of them reads.
#[test]
fn a_stream_as_0_3_0_wrote_it_and_one_of_today_give_the_same_samples() {
    for (bits, rate) in [
        (16u8, 48_000),
        (24, 44_100),
        (16, 11_025),
        (24, 64_000),
        (16, 352_800),
        (16, 700_001),
    ] {
        let samples = sound(9_000, bits);
        let new = encode_stereo(&samples, rate, bits, 4_096).unwrap();
        let old = as_0_3_0(&new);
        assert_eq!(codes(&old), (0x70, 0x00));
        let (new_info, new_samples) = decode_stereo(&new).unwrap();
        let (old_info, old_samples) = decode_stereo(&old).unwrap();
        assert_eq!(new_samples, samples, "{bits} bits at {rate} Hz");
        assert_eq!(
            old_samples, samples,
            "{bits} bits at {rate} Hz, as 0.3.0 wrote it"
        );
        assert_eq!(new_info, old_info);
    }
}

/// The samples of a WAV file as whole numbers, whatever chunks stand before them.
#[cfg(target_os = "macos")]
fn wav_samples(wav: &[u8], bits: u8) -> Vec<i32> {
    assert_eq!((&wav[..4], &wav[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
    let mut at = 12;
    loop {
        let len = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
        if &wav[at..at + 4] == b"data" {
            let bytes = usize::from(bits / 8);
            let shift = 32 - u32::from(bits);
            let one = |sample: &[u8]| {
                let mut four = [0u8; 4];
                four[..bytes].copy_from_slice(sample);
                i32::from_le_bytes(four) << shift >> shift
            };
            return wav[at + 8..at + 8 + len]
                .chunks_exact(bytes)
                .map(one)
                .collect();
        }
        at += 8 + len + len % 2;
    }
}

/// Apple's decoder reads what the encoder writes: `afconvert` turns the stream into a WAV file with the same samples.
/// That holds at the common rates and at rates that stand in the frame as a number. A rate that no frame can
/// hold is left to the stream's head, and what Apple's decoder makes of that is printed, not judged.
#[cfg(target_os = "macos")]
#[test]
fn apples_decoder_reads_the_stream() {
    use std::process::Command;
    let tool = std::path::Path::new("/usr/bin/afconvert");
    if !tool.exists() {
        println!("skipped: afconvert is not on this Mac, so Apple's decoder was not asked");
        return;
    }
    let folder =
        std::env::temp_dir().join(format!("scriptorium-flac-apple-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let streams = [
        (16u8, 48_000, "LEI16", true),
        (24, 44_100, "LEI24", true),
        (16, 11_025, "LEI16", true),
        (16, 12_000, "LEI16", true),
        (24, 37_800, "LEI24", true),
        (16, 64_000, "LEI16", true),
        (16, 352_800, "LEI16", true),
        (24, 384_000, "LEI24", true),
        (16, 700_001, "LEI16", false),
    ];
    for (bits, rate, format, in_the_frame) in streams {
        let samples = sound(20_000, bits);
        let flac = encode_stereo(&samples, rate, bits, 4_096).unwrap();
        let (from, to) = (
            folder.join(format!("{rate}.flac")),
            folder.join(format!("{rate}.wav")),
        );
        std::fs::write(&from, &flac).unwrap();
        let ran = Command::new(tool)
            .args(["-f", "WAVE", "-d", format])
            .arg(&from)
            .arg(&to)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stderr);
        if !in_the_frame {
            let done = if ran.status.success() {
                "reads"
            } else {
                "refuses"
            };
            println!(
                "{rate} Hz stands in no frame: afconvert {done} the stream. {}",
                said.trim()
            );
            continue;
        }
        assert!(
            ran.status.success(),
            "{bits} bits at {rate} Hz: afconvert says: {said}"
        );
        let read = wav_samples(&std::fs::read(&to).unwrap(), bits);
        assert_eq!(read, samples, "{bits} bits at {rate} Hz");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Where there is no `afconvert`, the test above does not exist: this one says so in words.
#[cfg(not(target_os = "macos"))]
#[test]
fn apples_decoder_is_only_asked_on_a_mac() {
    println!("skipped: afconvert belongs to macOS, so Apple's decoder was not asked here");
}
