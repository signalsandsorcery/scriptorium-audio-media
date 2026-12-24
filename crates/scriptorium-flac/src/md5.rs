//! MD5 (RFC 1321), only as the integrity check FLAC's STREAMINFO carries. Not for anything secret.

const SHIFT: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];

#[rustfmt::skip]
const K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

fn block(state: &mut [u32; 4], bytes: &[u8]) {
    let mut words = [0u32; 16];
    for (word, four) in words.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *word = u32::from_le_bytes([four[0], four[1], four[2], four[3]]);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (mix, at) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let sum = a
            .wrapping_add(mix)
            .wrapping_add(K[i])
            .wrapping_add(words[at]);
        a = d;
        d = c;
        c = b;
        b = b.wrapping_add(sum.rotate_left(SHIFT[i / 16][i % 4]));
    }
    for (total, part) in state.iter_mut().zip([a, b, c, d]) {
        *total = total.wrapping_add(part);
    }
}

fn digest(bytes: impl Iterator<Item = u8>) -> [u8; 16] {
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut buffer = [0u8; 64];
    let (mut held, mut total) = (0usize, 0u64);
    for byte in bytes {
        buffer[held] = byte;
        held += 1;
        total += 1;
        if held == 64 {
            block(&mut state, &buffer);
            held = 0;
        }
    }
    buffer[held] = 0x80;
    buffer[held + 1..].fill(0);
    if held >= 56 {
        block(&mut state, &buffer);
        buffer.fill(0);
    }
    buffer[56..].copy_from_slice(&total.wrapping_mul(8).to_le_bytes());
    block(&mut state, &buffer);
    let mut out = [0u8; 16];
    for (four, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        four.copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// The MD5 of samples as FLAC defines it: interleaved, little-endian.
pub(crate) fn of_samples(samples: &[i16]) -> [u8; 16] {
    digest(samples.iter().flat_map(|sample| sample.to_le_bytes()))
}

/// The same for samples of 16 or 24 bits in wider numbers: each counts with the bytes it needs.
pub(crate) fn of_wide_samples(samples: &[i32], bits: u8) -> [u8; 16] {
    let bytes = usize::from(bits.div_ceil(8));
    digest(
        samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes().into_iter().take(bytes)),
    )
}

#[cfg(test)]
mod tests {
    use super::digest;

    #[test]
    fn rfc_1321_vectors() {
        let hex = |text: &str| -> String {
            digest(text.bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        };
        assert_eq!(hex(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex("12345678901234567890123456789012345678901234567890123456789012345678901234567890"),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }
}
