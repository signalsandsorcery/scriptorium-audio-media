//! What several tests of the encoder share.

// Each test file uses its own part of this.
#![allow(dead_code)]

use scriptorium_flac::{crc8, crc16, index_flac};

/// Where a stream from `encode_stereo` has its first frame: after the four letters, a block's head and STREAMINFO.
pub const FIRST_FRAME: usize = 4 + 4 + 34;

/// The stream as version 0.3.0 wrote its frames: in every frame's head the sample rate and the sample size are left
/// to the stream's head, a rate's own bytes are gone, and the two checksums are those of the bytes that then stand
/// there. No sample changes. For one of the eleven common rates these are 0.3.0's bytes exactly. For another rate
/// the frames are shorter than today's, and the smallest and largest frame that the stream's head names are not put
/// right: a reader does not need them.
pub fn as_0_3_0(flac: &[u8]) -> Vec<u8> {
    let (_, frames) = index_flac(flac).expect("a stream that reads");
    let mut old = flac[..frames.first().map_or(flac.len(), |frame| frame.byte_offset)].to_vec();
    for frame in frames {
        let (at, end) = (frame.byte_offset, frame.byte_offset + frame.byte_len);
        let begins = old.len();
        // The head: two bytes of sync, these two, the frame's number, and the block's length less one in two bytes.
        let number = match flac[at + 4].leading_ones() {
            0 => 1,
            ones => ones as usize,
        };
        let rate = match flac[at + 2] & 0x0F {
            12 => 1,
            13 | 14 => 2,
            _ => 0,
        };
        let sum = at + 4 + number + 2 + rate;
        old.extend([
            flac[at],
            flac[at + 1],
            flac[at + 2] & 0xF0,
            flac[at + 3] & 0xF0,
        ]);
        old.extend(&flac[at + 4..sum - rate]);
        old.push(crc8(&old[begins..]));
        old.extend(&flac[sum + 1..end - 2]);
        let whole = crc16(&old[begins..]);
        old.extend(whole.to_be_bytes());
    }
    old
}

/// Stereo that every way of writing a subframe gets a share of: a tone on the left, steps and noise on the right.
pub fn sound(frames: usize, bits: u8) -> Vec<i32> {
    let full = f64::from((1i32 << (bits - 1)) - 1);
    let mut seed = 7u32;
    (0..frames)
        .flat_map(|n| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let tone = (n as f64 * 0.05).sin() * full * 0.8;
            let rough = f64::from(seed >> 16) / 65_536.0 - 0.5;
            [tone as i32, (rough * full * 0.5) as i32]
        })
        .collect()
}
