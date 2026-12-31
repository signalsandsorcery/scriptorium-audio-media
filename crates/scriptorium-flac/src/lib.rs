//! Clean-room MIT multichannel 8/12/16/20/24/32-bit FLAC encoder and 4..=32-bit frame-indexed decoder (RFC 9639).
//! Zero dependencies, `#![forbid(unsafe_code)]`, native and `wasm32-unknown-unknown` ready.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/crest.svg",
    html_favicon_url = "https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/favicon.svg"
)]

extern crate alloc;

mod md5;

use alloc::{vec, vec::Vec};
use core::fmt;

pub const DEFAULT_BLOCK_SIZE: usize = 4096;

/// Parsed FLAC STREAMINFO metadata block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    pub min_block_size: u16,
    pub max_block_size: u16,
    pub min_frame_size: u32,
    pub max_frame_size: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
    pub total_samples: u64,
    pub md5: [u8; 16],
}

/// Placeholder `sample_number` in an RFC 9639 `SEEKTABLE` entry (`0xFFFF_FFFF_FFFF_FFFF`).
pub const SEEKPOINT_PLACEHOLDER: u64 = 0xFFFF_FFFF_FFFF_FFFF;

/// One entry from a FLAC `SEEKTABLE` metadata block (RFC 9639 §8.5).
///
/// `byte_offset` is relative to the first byte of the first audio frame header
/// (`audio_offset`), not byte 0 of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeekPoint {
    /// Sample number of the first sample in the target frame.
    pub sample_number: u64,
    /// Byte offset from the first audio frame header to the target frame header.
    pub byte_offset: u64,
    /// Number of samples per channel in the target frame.
    pub frame_samples: u16,
}

/// One decoded FLAC audio frame (1 to 8 channels, 4 to 32 bits).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedFrame {
    /// Frame sequence number (when `!by_sample`) or starting sample offset (when `by_sample`).
    pub number: u64,
    /// `true` when the frame header encodes a sample offset, `false` when it encodes a 0-based frame index.
    pub by_sample: bool,
    /// Number of samples per channel in this frame.
    pub frame_samples: u32,
    /// Number of compressed bytes consumed by this frame (header + subframes + CRC-16).
    pub byte_len: usize,
    /// Planar signed PCM samples (`channels[ch][sample]`), checked against `info.bits_per_sample`.
    pub channels: Vec<Vec<i32>>,
}

/// Byte/sample coordinates for one indexed FLAC frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameIndexEntry {
    pub frame_number: u64,
    pub sample_offset: u64,
    pub frame_samples: u32,
    pub byte_offset: usize,
    pub byte_len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlacError {
    BadMagic,
    MissingStreamInfo,
    UnsupportedFormat(&'static str),
    InvalidInput(&'static str),
    Truncated,
    BadSync,
    BadHeaderCrc,
    BadFrameCrc,
    FrameOutOfOrder {
        expected: u64,
        got: u64,
    },
    BadSubframe(&'static str),
    /// A decoded sample does not fit the declared depth.
    SampleRange,
    /// The stream holds another number of samples than STREAMINFO says.
    LengthMismatch,
    /// The decoded audio is not the audio STREAMINFO's MD5 names.
    Md5Mismatch,
}

impl FlacError {
    /// Stable error code identifier.
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadMagic => "FLAC_BAD_MAGIC",
            Self::MissingStreamInfo => "FLAC_MISSING_STREAMINFO",
            Self::UnsupportedFormat(_) => "FLAC_UNSUPPORTED_FORMAT",
            Self::InvalidInput(_) => "FLAC_INVALID_INPUT",
            Self::Truncated => "FLAC_TRUNCATED",
            Self::BadSync => "FLAC_BAD_SYNC",
            Self::BadHeaderCrc => "FLAC_BAD_HEADER_CRC",
            Self::BadFrameCrc => "FLAC_BAD_FRAME_CRC",
            Self::FrameOutOfOrder { .. } => "FLAC_FRAME_OUT_OF_ORDER",
            Self::BadSubframe(_) => "FLAC_BAD_SUBFRAME",
            Self::SampleRange => "FLAC_SAMPLE_RANGE",
            Self::LengthMismatch => "FLAC_LENGTH_MISMATCH",
            Self::Md5Mismatch => "FLAC_MD5_MISMATCH",
        }
    }

    /// Stable remediation hint for callers.
    pub fn remediation(&self) -> &'static str {
        match self {
            Self::BadMagic => "Ensure the input starts with the 4-byte fLaC stream marker.",
            Self::MissingStreamInfo => {
                "Include a valid STREAMINFO metadata block before audio frames."
            }
            Self::UnsupportedFormat(_) => "Use 16-bit or 24-bit stereo PCM within RFC 9639 bounds.",
            Self::InvalidInput(_) => {
                "Verify sample rate, block size, and interleaved stereo sample range."
            }
            Self::Truncated => "Provide the complete stream bytes without premature EOF.",
            Self::BadSync => "Resynchronize at a valid 14-bit FLAC frame sync code.",
            Self::BadHeaderCrc => "Re-fetch or regenerate the corrupted frame header.",
            Self::BadFrameCrc => "Re-fetch or regenerate the corrupted frame payload.",
            Self::FrameOutOfOrder { .. } => "Decode frames in ascending sequence order.",
            Self::BadSubframe(_) => "Re-encode the subframe with a compliant encoder.",
            Self::SampleRange => "Re-encode the audio at the depth STREAMINFO declares.",
            Self::LengthMismatch => "Re-fetch the stream; frames are missing or repeated.",
            Self::Md5Mismatch => "Re-fetch or re-encode the stream; its audio changed.",
        }
    }
}

impl fmt::Display for FlacError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?} ({})", self.code(), self, self.remediation())
    }
}

impl core::error::Error for FlacError {}

/// Pure IEEE-754 `f64::round` (nearest integer, half-way cases away from zero),
/// bit-identical to `std`'s `f64::round` in `#![no_std]`.
#[inline]
fn round_f64(x: f64) -> f64 {
    let bits = x.to_bits();
    let sign = bits & (1u64 << 63);
    let exp = ((bits >> 52) & 0x7FF) as i32 - 1023;
    if exp < -1 {
        f64::from_bits(sign)
    } else if exp == -1 {
        f64::from_bits(sign | 0x3FF0_0000_0000_0000)
    } else if exp >= 52 {
        x
    } else {
        let frac_bits = (52 - exp) as u32;
        let half = 1u64 << (frac_bits - 1);
        let frac_mask = (1u64 << frac_bits) - 1;
        f64::from_bits((bits + half) & !frac_mask)
    }
}

const CRC8: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// The CRC-16 of each byte with 0 to 7 zero bytes after it.
const CRC16: [[u16; 256]; 8] = {
    let mut table = [[0u16; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 64 {
            if bit % 8 == 0 && bit > 0 {
                table[bit / 8 - 1][i] = crc;
            }
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
            bit += 1;
        }
        table[7][i] = crc;
        i += 1;
    }
    table
};

/// CRC-8 (polynomial 0x07, init 0x00) used in FLAC frame headers.
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, &b| CRC8[usize::from(crc ^ b)])
}

/// CRC-16 (polynomial 0x8005, init 0x0000) used in FLAC frame footers.
pub fn crc16(data: &[u8]) -> u16 {
    // Eight bytes at a time: what each of them adds does not depend on the others.
    let (eights, rest) = data.as_chunks::<8>();
    let crc = eights.iter().fold(0u16, |crc, eight| {
        let mut eight = *eight;
        eight[0] ^= (crc >> 8) as u8;
        eight[1] ^= crc as u8;
        let parts = eight.iter().zip(CRC16.iter().rev());
        parts.fold(0, |sum, (&byte, table)| sum ^ table[usize::from(byte)])
    });
    rest.iter().fold(crc, |crc, &b| {
        (crc << 8) ^ CRC16[0][usize::from((crc >> 8) as u8 ^ b)]
    })
}

struct BitWriter {
    buf: Vec<u8>,
    /// The bits that do not fill a byte yet, at the bottom. What lies above them has been written.
    cur: u64,
    /// How many they are: 0 to 7 between two calls.
    bits: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            cur: 0,
            bits: 0,
        }
    }

    fn clear(&mut self) {
        self.buf.clear();
        self.cur = 0;
        self.bits = 0;
    }

    /// The low `count` bits of `value`, at most 56.
    #[inline]
    fn write_bits(&mut self, value: u64, count: u8) {
        debug_assert!(count <= 56);
        self.cur = (self.cur << count) | (value & ((1u64 << count) - 1));
        self.bits += count;
        if self.bits >= 32 {
            self.bits -= 32;
            let word = (self.cur >> self.bits) as u32;
            self.buf.extend_from_slice(&word.to_be_bytes());
        }
        while self.bits >= 8 {
            self.bits -= 8;
            self.buf.push((self.cur >> self.bits) as u8);
        }
    }

    fn write_signed64(&mut self, value: i64, bits: u8) {
        debug_assert!((1..=56).contains(&bits));
        let mask = (1u64 << bits) - 1;
        self.write_bits((value as u64) & mask, bits);
    }

    fn write_signed(&mut self, value: i32, bits: u8) {
        self.write_signed64(i64::from(value), bits);
    }

    fn write_unary(&mut self, mut q: u64) {
        while q >= 32 {
            self.write_bits(0, 32);
            q -= 32;
        }
        if q > 0 {
            self.write_bits(0, q as u8);
        }
        self.write_bits(1, 1);
    }

    fn align_zero(&mut self) {
        if self.bits > 0 {
            self.write_bits(0, 8 - self.bits);
        }
    }

    fn finish_bytes(&mut self) -> &[u8] {
        self.align_zero();
        &self.buf
    }

    #[allow(dead_code)]
    fn finish(mut self) -> Vec<u8> {
        self.align_zero();
        self.buf
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    /// Next unread byte index in `data`.
    byte_pos: usize,
    /// Left-aligned reservoir holding `avail` valid unread bits from `data[..byte_pos]`.
    /// Bits below `64 - avail` are always zero.
    buf: u64,
    avail: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            byte_pos: pos.min(data.len()),
            buf: 0,
            avail: 0,
        }
    }

    /// Pulls as many complete bytes as fit in `64 - self.avail` so `byte_pos` stays exact.
    #[inline]
    fn refill(&mut self) {
        let avail_bytes = (64 - self.avail) >> 3;
        if avail_bytes == 0 {
            return;
        }
        let cur = self.byte_pos;
        if cur + 8 <= self.data.len() {
            let raw = u64::from_be_bytes(*self.data[cur..].first_chunk::<8>().unwrap());
            let keep = avail_bytes << 3;
            let masked = raw & (!0u64 << (64 - keep));
            self.buf |= masked >> self.avail;
            self.byte_pos = cur + avail_bytes as usize;
            self.avail += keep;
        } else {
            let mut n = avail_bytes as usize;
            while n > 0 && self.byte_pos < self.data.len() {
                let b = u64::from(self.data[self.byte_pos]);
                self.buf |= b << (56 - self.avail);
                self.byte_pos += 1;
                self.avail += 8;
                n -= 1;
            }
        }
    }

    #[inline]
    fn consume_fast(&mut self, count: u32) {
        debug_assert!(count <= self.avail);
        self.buf = if count >= 64 { 0 } else { self.buf << count };
        self.avail -= count;
    }

    #[allow(dead_code)]
    fn skip(&mut self, count: u32) -> Result<(), FlacError> {
        if count <= self.avail {
            self.consume_fast(count);
            return Ok(());
        }
        let rem = count - self.avail;
        self.buf = 0;
        self.avail = 0;
        let advance_bytes = (rem / 8) as usize;
        let rem_bits = rem % 8;
        let needed_bytes = advance_bytes + usize::from(rem_bits > 0);
        if needed_bytes > self.data.len().saturating_sub(self.byte_pos) {
            self.byte_pos = self.data.len();
            return Err(FlacError::Truncated);
        }
        self.byte_pos += advance_bytes;
        if rem_bits > 0 {
            let b = u64::from(self.data[self.byte_pos]);
            self.byte_pos += 1;
            self.buf = b << (56 + rem_bits);
            self.avail = 8 - rem_bits;
        }
        Ok(())
    }

    /// At most 56 bits.
    #[inline]
    fn read_bits(&mut self, count: u8) -> Result<u64, FlacError> {
        if count == 0 {
            return Ok(0);
        }
        if count > 56 {
            return Err(FlacError::BadSubframe("bit count exceeds 56"));
        }
        let c = u32::from(count);
        if self.avail < c {
            self.refill();
            if self.avail < c {
                return Err(FlacError::Truncated);
            }
        }
        let out = self.buf >> (64 - c);
        self.consume_fast(c);
        Ok(out)
    }

    #[inline]
    fn read_signed(&mut self, bits: u32) -> Result<i64, FlacError> {
        if bits == 0 || bits > 33 {
            return Err(FlacError::BadSubframe("invalid signed bit width"));
        }
        let raw = self.read_bits(bits as u8)?;
        let shift = 64 - bits;
        Ok((raw << shift) as i64 >> shift)
    }

    fn read_unary(&mut self) -> Result<u32, FlacError> {
        let mut zeros: u32 = 0;
        loop {
            if self.avail < 57 {
                self.refill();
            }
            if self.avail == 0 {
                return Err(FlacError::Truncated);
            }
            let run = self.buf.leading_zeros().min(self.avail);
            zeros += run;
            if run < self.avail {
                self.consume_fast(run + 1);
                return Ok(zeros);
            }
            self.buf = 0;
            self.avail = 0;
            if zeros > 1_000_000 {
                return Err(FlacError::BadSubframe("unary runaway"));
            }
        }
    }

    /// A Rice code of parameter `k`, at most 30: the folded residual.
    #[inline]
    fn read_rice(&mut self, k: u8) -> Result<u64, FlacError> {
        if self.avail < 32 {
            self.refill();
        }
        let zeros = self.buf.leading_zeros();
        let need = zeros + 1 + u32::from(k);
        if need <= self.avail {
            let rem = if k == 0 {
                0
            } else {
                (self.buf << (zeros + 1)) >> (64 - u32::from(k))
            };
            self.consume_fast(need);
            return Ok((u64::from(zeros) << k) | rem);
        }
        let high = u64::from(self.read_unary()?);
        Ok((high << k) | self.read_bits(k)?)
    }

    fn align_byte(&mut self) {
        let drop_bits = self.avail & 7;
        self.buf <<= drop_bits;
        self.avail -= drop_bits;
    }

    fn byte_pos(&self) -> usize {
        debug_assert!(self.avail.is_multiple_of(8));
        self.byte_pos - (self.avail / 8) as usize
    }
}

fn encode_utf8_number(mut n: u64, out: &mut Vec<u8>) {
    if n < 0x80 {
        out.push(n as u8);
        return;
    }
    let len = if n < 0x800 {
        2
    } else if n < 0x10000 {
        3
    } else if n < 0x200000 {
        4
    } else if n < 0x4000000 {
        5
    } else if n < 0x80000000 {
        6
    } else {
        7
    };
    let mut tmp = vec![0u8; len];
    for i in (1..len).rev() {
        tmp[i] = 0x80 | ((n & 0x3F) as u8);
        n >>= 6;
    }
    let lead_mask = (0xFFu8) << (8 - len);
    tmp[0] = lead_mask | (n as u8);
    out.extend_from_slice(&tmp);
}

fn decode_utf8_number(data: &[u8], pos: &mut usize) -> Result<u64, FlacError> {
    if *pos >= data.len() {
        return Err(FlacError::Truncated);
    }
    let first = data[*pos];
    *pos += 1;
    if first & 0x80 == 0 {
        return Ok(first as u64);
    }
    let ones = first.leading_ones() as usize;
    if !(2..=7).contains(&ones) {
        return Err(FlacError::BadSync);
    }
    let mask = if ones == 7 {
        0x00u8
    } else {
        (1u8 << (7 - ones)) - 1
    };
    let mut val = (first & mask) as u64;
    for _ in 1..ones {
        if *pos >= data.len() {
            return Err(FlacError::Truncated);
        }
        let b = data[*pos];
        if b & 0xC0 != 0x80 {
            return Err(FlacError::BadSync);
        }
        val = (val << 6) | ((b & 0x3F) as u64);
        *pos += 1;
    }
    Ok(val)
}

fn check_samples_range(samples: &[i32], bps: u8) -> Result<(), FlacError> {
    if bps >= 32 {
        return Ok(());
    }
    let min = -(1i32 << (bps - 1));
    let max = (1i32 << (bps - 1)) - 1;
    if samples.iter().any(|&s| s < min || s > max) {
        return Err(FlacError::InvalidInput("sample out of bit-depth range"));
    }
    Ok(())
}

/// A residual as Rice codes want it: 0, -1, 1, -2, 2 … become 0, 1, 2, 3, 4 …
#[inline]
fn fold_residual(r: i32) -> u32 {
    ((r << 1) ^ (r >> 31)) as u32
}

#[derive(Clone, Copy)]
struct RicePlan {
    method: u8,
    p_order: u8,
    ks: [u8; 1 << MOST_SPLITS],
    ks_len: u8,
    total_bits: u64,
}

/// The largest partition order that is tried.
const MOST_SPLITS: usize = 4;
/// The largest Rice parameter that is tried.
const MOST_K: usize = 30;

/// What the choice of a Rice parameter needs to know of a run of folded residuals. Two neighbours add up to the run of both.
#[derive(Clone, Copy)]
struct Run {
    count: u64,
    sum: u64,
    most: u32,
    /// For each parameter `k`, the sum of `residual >> k`. Only those that some run may ask for are filled.
    quotients: [u64; MOST_K + 1],
}

impl Run {
    const EMPTY: Run = Run {
        count: 0,
        sum: 0,
        most: 0,
        quotients: [0; MOST_K + 1],
    };

    fn and(&self, other: &Run) -> Run {
        let mut both = *self;
        both.count += other.count;
        both.sum += other.sum;
        both.most = both.most.max(other.most);
        for (sum, more) in both.quotients.iter_mut().zip(other.quotients) {
            *sum += more;
        }
        both
    }

    /// The parameters that are tried: two to each side of the mean's size.
    fn tried(&self) -> core::ops::RangeInclusive<usize> {
        let mean = self.sum / self.count.max(1);
        let size = mean.checked_ilog2().unwrap_or(0) as usize;
        size.saturating_sub(2)..=(size + 2).min(MOST_K)
    }

    /// The best parameter and the bits it takes.
    fn best(&self) -> Option<(u8, u64)> {
        let mut best: Option<(u8, u64)> = None;
        for k in self.tried() {
            // A quotient beyond this is not written.
            if self.most >> k > 65_535 {
                continue;
            }
            let bits = self.quotients[k] + self.count * (1 + k as u64);
            if best.is_none_or(|(_, least)| bits < least) {
                best = Some((k as u8, bits));
            }
        }
        best
    }
}

/// Choose optimal RFC 9639 partitioned Rice plan (partition order 0..=4) for `folded` residuals.
///
/// The residuals are summed once, in the smallest partitions. The larger ones are sums of those.
fn best_rice_for_residuals(
    folded: &[u32],
    block_size: usize,
    pred_order: usize,
) -> Option<RicePlan> {
    if folded.is_empty() || block_size != folded.len() + pred_order {
        return None;
    }
    let splits = (0..=MOST_SPLITS)
        .take_while(|&order| {
            block_size.is_multiple_of(1 << order) && block_size >> order > pred_order
        })
        .last()?;
    let mut runs = [Run::EMPTY; 1 << MOST_SPLITS];
    let mut from = 0;
    for (at, run) in runs[..1 << splits].iter_mut().enumerate() {
        let to = (at + 1) * (block_size >> splits) - pred_order;
        let part = &folded[from..to];
        let mut sum = 0u64;
        let mut most = 0u32;
        for &v in part {
            sum += u64::from(v);
            if v > most {
                most = v;
            }
        }
        run.count = part.len() as u64;
        run.sum = sum;
        run.most = most;
        from = to;
    }
    // The mean of a run lies between the means of its halves, so these are all the parameters that any run asks for.
    let asked = runs[..1 << splits].iter().map(Run::tried);
    let (low, high) = asked.fold((MOST_K, 0), |(low, high), k| {
        (low.min(*k.start()), high.max(*k.end()))
    });
    let span = high - low + 1;
    from = 0;
    for run in &mut runs[..1 << splits] {
        let part = &folded[from..from + run.count as usize];
        // Sums of 32 bits are twice as fast, and nearly always enough. Accumulate up to 9 adjacent k in one pass.
        if span <= 9 && u64::from(run.most >> low) * run.count <= u64::from(u32::MAX) {
            let mut acc = [0u32; 9];
            for &v in part {
                let base = v >> low;
                acc[0] += base;
                acc[1] += base >> 1;
                acc[2] += base >> 2;
                acc[3] += base >> 3;
                acc[4] += base >> 4;
                acc[5] += base >> 5;
                acc[6] += base >> 6;
                acc[7] += base >> 7;
                acc[8] += base >> 8;
            }
            for (j, slot) in run.quotients[low..=high].iter_mut().enumerate() {
                *slot = u64::from(acc[j]);
            }
        } else {
            for (k, sum) in (low..=high).zip(&mut run.quotients[low..=high]) {
                *sum = if u64::from(run.most >> k) * run.count <= u64::from(u32::MAX) {
                    u64::from(part.iter().map(|&v| v >> k).sum::<u32>())
                } else {
                    part.iter().map(|&v| u64::from(v >> k)).sum()
                };
            }
        }
        from += part.len();
    }

    let mut best: Option<RicePlan> = None;
    for order in (0..=splits).rev() {
        let parts = 1usize << order;
        let mut ks = [0u8; 1 << MOST_SPLITS];
        let mut any_high = false;
        let mut body = 0u64;
        let mut valid = true;
        for (i, run) in runs[..parts].iter().enumerate() {
            let Some((k, bits)) = run.best() else {
                valid = false;
                break;
            };
            ks[i] = k;
            any_high |= k > 14;
            body += bits;
        }
        if valid {
            let method = u8::from(any_high);
            let total_bits = 2 + 4 + parts as u64 * (4 + u64::from(method)) + body;
            // Of two that take the same, the one with fewer partitions.
            if best.as_ref().is_none_or(|b| total_bits <= b.total_bits) {
                best = Some(RicePlan {
                    method,
                    p_order: order as u8,
                    ks,
                    ks_len: parts as u8,
                    total_bits,
                });
            }
        }
        for at in 0..parts / 2 {
            runs[at] = runs[2 * at].and(&runs[2 * at + 1]);
        }
    }
    best
}

fn write_rice_residual(
    bw: &mut BitWriter,
    folded: &[u32],
    block_size: usize,
    pred_order: usize,
    plan: &RicePlan,
) {
    bw.write_bits(plan.method as u64, 2);
    bw.write_bits(plan.p_order as u64, 4);
    let param_bits = if plan.method == 0 { 4u8 } else { 5u8 };
    let parts = 1usize << plan.p_order;
    let part_size = block_size / parts;
    let mut cursor = 0usize;
    for (p, &k) in plan.ks[..usize::from(plan.ks_len)].iter().enumerate() {
        let count = if p == 0 {
            part_size - pred_order
        } else {
            part_size
        };
        bw.write_bits(k as u64, param_bits);
        let rem_mask = if k == 0 { 0u64 } else { (1u64 << k) - 1 };
        for &u in &folded[cursor..cursor + count] {
            let u = u64::from(u);
            bw.write_unary(u >> k);
            if k > 0 {
                bw.write_bits(u & rem_mask, k);
            }
        }
        cursor += count;
    }
}

struct SubframeScratch {
    diff_i32: Vec<i32>,
    diff_i64: Vec<i64>,
    cand_folded: Vec<u32>,
}

impl SubframeScratch {
    fn with_capacity(block_size: usize) -> Self {
        Self {
            diff_i32: Vec::with_capacity(block_size),
            diff_i64: Vec::with_capacity(block_size),
            cand_folded: Vec::with_capacity(block_size),
        }
    }
}

enum CodingKind {
    Constant,
    Verbatim,
    Fixed {
        order: usize,
        rice: RicePlan,
    },
    Lpc {
        order: usize,
        qcoeffs: [i32; 4],
        precision: u8,
        shift: u8,
        rice: RicePlan,
    },
}

struct ChosenCoding {
    kind: CodingKind,
    folded: Vec<u32>,
    bits: u64,
}

impl ChosenCoding {
    fn with_capacity(block_size: usize) -> Self {
        Self {
            kind: CodingKind::Verbatim,
            folded: Vec::with_capacity(block_size),
            bits: 0,
        }
    }
}

/// What the predictor of `N` coefficients leaves over, folded into `out`. `false` when some residual does not fit 32 bits.
fn lpc_residuals_into<const N: usize>(
    samples: &[i32],
    coeffs: &[i32],
    shift: u8,
    out: &mut Vec<u32>,
) -> bool {
    out.clear();
    // The coefficients in the order of the samples they stand for, the oldest first.
    let coeffs: [i64; N] = core::array::from_fn(|at| i64::from(coeffs[N - 1 - at]));
    let mut wide = false;
    for (before, &sample) in samples.array_windows::<N>().zip(&samples[N..]) {
        let sum: i64 = (0..N).map(|at| coeffs[at] * i64::from(before[at])).sum();
        let left = i64::from(sample) - (sum >> shift);
        wide |= left != i64::from(left as i32);
        out.push(fold_residual(left as i32));
    }
    !wide
}

/// How a block resembles itself 0 to 4 samples later, in a single pass with exact left-to-right addition order.
fn autocorrelation(samples: &[i32]) -> [f64; 5] {
    let mut r = [0.0f64; 5];
    let n = samples.len();
    let head = n.min(4);
    for i in 0..head {
        let x0 = f64::from(samples[i]);
        r[0] += x0 * x0;
        if i >= 1 {
            r[1] += x0 * f64::from(samples[i - 1]);
        }
        if i >= 2 {
            r[2] += x0 * f64::from(samples[i - 2]);
        }
        if i >= 3 {
            r[3] += x0 * f64::from(samples[i - 3]);
        }
    }
    if n > 4 {
        let mut x1 = f64::from(samples[3]);
        let mut x2 = f64::from(samples[2]);
        let mut x3 = f64::from(samples[1]);
        let mut x4 = f64::from(samples[0]);
        for &s in &samples[4..] {
            let x0 = f64::from(s);
            r[0] += x0 * x0;
            r[1] += x0 * x1;
            r[2] += x0 * x2;
            r[3] += x0 * x3;
            r[4] += x0 * x4;
            x4 = x3;
            x3 = x2;
            x2 = x1;
            x1 = x0;
        }
    }
    r
}

/// Compute quantized RFC 9639 LPC coefficients for orders 1..=4 using Levinson-Durbin on the block's autocorrelation `r`.
fn try_lpc_candidate_into(
    samples: &[i32],
    r: &[f64; 5],
    order: usize,
    bps: u8,
    cand_folded: &mut Vec<u32>,
    best: &mut ChosenCoding,
) {
    let n = samples.len();
    if n <= order + 4 || !(1..=4).contains(&order) || r[0] <= 1.0 {
        return;
    }
    // Levinson-Durbin recursion for exact Yule-Walker coefficients of order 1..=4.
    let mut a = [0.0f64; 5];
    let mut err = r[0];
    for m in 1..=order {
        let mut acc = r[m];
        for j in 1..m {
            acc -= a[j] * r[m - j];
        }
        if err.abs() <= 1e-6 {
            return;
        }
        let k = acc / err;
        if !k.is_finite() || k.abs() >= 1.0 {
            return;
        }
        let prev = a;
        a[m] = k;
        for j in 1..m {
            a[j] = prev[j] - k * prev[m - j];
        }
        err *= 1.0 - k * k;
    }
    let max_abs = a[1..=order].iter().map(|c| c.abs()).fold(0.0f64, f64::max);
    if !max_abs.is_finite() || max_abs == 0.0 {
        return;
    }
    let precision = 12u8; // 12-bit signed coeffs: [-2048, 2047]
    let max_q = (1i32 << (precision - 1)) - 1;
    let min_q = -(1i32 << (precision - 1));
    // Choose right-shift so largest |coeff * 2^shift| fits cleanly in 12-bit signed.
    let mut shift = 10u8;
    while shift > 0 && (max_abs * ((1u64 << shift) as f64)) > (max_q as f64) {
        shift -= 1;
    }
    let scale = (1u64 << shift) as f64;
    let mut qcoeffs = [0i32; 4];
    for i in 0..order {
        qcoeffs[i] = (round_f64(a[1 + i] * scale) as i32).clamp(min_q, max_q);
    }

    let ok = match order {
        1 => lpc_residuals_into::<1>(samples, &qcoeffs[..1], shift, cand_folded),
        2 => lpc_residuals_into::<2>(samples, &qcoeffs[..2], shift, cand_folded),
        3 => lpc_residuals_into::<3>(samples, &qcoeffs[..3], shift, cand_folded),
        _ => lpc_residuals_into::<4>(samples, &qcoeffs[..4], shift, cand_folded),
    };
    if !ok {
        return;
    }
    let Some(rice) = best_rice_for_residuals(cand_folded, n, order) else {
        return;
    };
    // Subframe header (8) + warmup (order*bps) + precision(4) + shift(5) + coeffs(order*precision) + residual.
    let total_bits = 8u64
        + (order as u64) * (bps as u64)
        + 4u64
        + 5u64
        + (order as u64) * (precision as u64)
        + rice.total_bits;
    if total_bits < best.bits {
        best.kind = CodingKind::Lpc {
            order,
            qcoeffs,
            precision,
            shift,
            rice,
        };
        best.bits = total_bits;
        core::mem::swap(&mut best.folded, cand_folded);
    }
}

/// Choose the subframe coding that takes the fewest bits into `best`, reusing `scratch` buffers.
fn choose_coding_into(
    samples: &[i32],
    bps: u8,
    scratch: &mut SubframeScratch,
    best: &mut ChosenCoding,
) {
    let first = samples[0];
    if samples.iter().all(|&s| s == first) {
        best.kind = CodingKind::Constant;
        best.bits = 8 + u64::from(bps);
        return;
    }

    best.kind = CodingKind::Verbatim;
    best.bits = 8u64 + (samples.len() as u64) * (bps as u64);
    let max_order = 4usize.min(samples.len().saturating_sub(1));

    // What the predictor of each order leaves over is the difference between neighbours in what the one before left. The
    // samples have 25 bits at most, so there is room for four differences.
    scratch.diff_i32.clear();
    scratch.diff_i32.extend_from_slice(samples);
    for order in 0..=max_order {
        if order > 0 {
            for at in 1..scratch.diff_i32.len() {
                scratch.diff_i32[at - 1] = scratch.diff_i32[at] - scratch.diff_i32[at - 1];
            }
            scratch.diff_i32.pop();
        }
        scratch.cand_folded.clear();
        scratch
            .cand_folded
            .extend(scratch.diff_i32.iter().map(|&r| fold_residual(r)));
        if let Some(rice) = best_rice_for_residuals(&scratch.cand_folded, samples.len(), order) {
            let total_bits = 8u64 + (order as u64) * (bps as u64) + rice.total_bits;
            if total_bits < best.bits {
                best.kind = CodingKind::Fixed { order, rice };
                best.bits = total_bits;
                core::mem::swap(&mut best.folded, &mut scratch.cand_folded);
            }
        }
    }

    let r = autocorrelation(samples);
    for order in 1..=4usize {
        try_lpc_candidate_into(samples, &r, order, bps, &mut scratch.cand_folded, best);
    }
}

fn write_subframe(bw: &mut BitWriter, samples: &[i32], bps: u8, coding: &ChosenCoding) {
    match coding.kind {
        CodingKind::Constant => {
            // CONSTANT subframe: type 000000, wasted 0
            bw.write_bits(0x00, 8);
            bw.write_signed(samples[0], bps);
        }
        CodingKind::Lpc {
            order,
            qcoeffs,
            precision,
            shift,
            rice,
        } => {
            // LPC subframe: type 100000 | (order - 1), wasted 0
            let stype = (32 + order - 1) as u64;
            bw.write_bits(stype << 1, 8);
            for &s in &samples[..order] {
                bw.write_signed(s, bps);
            }
            bw.write_bits((precision - 1) as u64, 4);
            bw.write_signed(shift as i32, 5);
            for &c in &qcoeffs[..order] {
                bw.write_signed(c, precision);
            }
            write_rice_residual(bw, &coding.folded, samples.len(), order, &rice);
        }
        CodingKind::Fixed { order, rice } => {
            // FIXED subframe: type 001xxx (8..=12), wasted 0
            let stype = (8 + order) as u64;
            bw.write_bits(stype << 1, 8);
            for &s in &samples[..order] {
                bw.write_signed(s, bps);
            }
            write_rice_residual(bw, &coding.folded, samples.len(), order, &rice);
        }
        CodingKind::Verbatim => {
            // VERBATIM subframe: type 000001, wasted 0
            bw.write_bits(0x02, 8);
            for &s in samples {
                bw.write_signed(s, bps);
            }
        }
    }
}

fn lpc_residuals_64_into<const N: usize>(
    samples: &[i64],
    coeffs: &[i32],
    shift: u8,
    out: &mut Vec<u32>,
) -> bool {
    out.clear();
    let coeffs: [i128; N] = core::array::from_fn(|at| i128::from(coeffs[N - 1 - at]));
    let mut wide = false;
    for (before, &sample) in samples.array_windows::<N>().zip(&samples[N..]) {
        let sum: i128 = (0..N).map(|at| coeffs[at] * i128::from(before[at])).sum();
        let left = i128::from(sample) - (sum >> shift);
        let fits = i128::from(left as i32) == left;
        wide |= !fits;
        out.push(if fits { fold_residual(left as i32) } else { 0 });
    }
    !wide
}

fn autocorrelation_64(samples: &[i64]) -> [f64; 5] {
    let mut r = [0.0f64; 5];
    let n = samples.len();
    let head = n.min(4);
    for i in 0..head {
        let x0 = samples[i] as f64;
        r[0] += x0 * x0;
        if i >= 1 {
            r[1] += x0 * (samples[i - 1] as f64);
        }
        if i >= 2 {
            r[2] += x0 * (samples[i - 2] as f64);
        }
        if i >= 3 {
            r[3] += x0 * (samples[i - 3] as f64);
        }
    }
    if n > 4 {
        let mut x1 = samples[3] as f64;
        let mut x2 = samples[2] as f64;
        let mut x3 = samples[1] as f64;
        let mut x4 = samples[0] as f64;
        for &s in &samples[4..] {
            let x0 = s as f64;
            r[0] += x0 * x0;
            r[1] += x0 * x1;
            r[2] += x0 * x2;
            r[3] += x0 * x3;
            r[4] += x0 * x4;
            x4 = x3;
            x3 = x2;
            x2 = x1;
            x1 = x0;
        }
    }
    r
}

fn try_lpc_candidate_64_into(
    samples: &[i64],
    r: &[f64; 5],
    order: usize,
    bps: u8,
    cand_folded: &mut Vec<u32>,
    best: &mut ChosenCoding,
) {
    let n = samples.len();
    if n <= order + 4 || !(1..=4).contains(&order) || r[0] <= 1.0 {
        return;
    }
    let mut a = [0.0f64; 5];
    let mut err = r[0];
    for m in 1..=order {
        let mut acc = r[m];
        for j in 1..m {
            acc -= a[j] * r[m - j];
        }
        if err.abs() <= 1e-6 {
            return;
        }
        let k = acc / err;
        if !k.is_finite() || k.abs() >= 1.0 {
            return;
        }
        let prev = a;
        a[m] = k;
        for j in 1..m {
            a[j] = prev[j] - k * prev[m - j];
        }
        err *= 1.0 - k * k;
    }
    let max_abs = a[1..=order].iter().map(|c| c.abs()).fold(0.0f64, f64::max);
    if !max_abs.is_finite() || max_abs == 0.0 {
        return;
    }
    let precision = 12u8;
    let max_q = (1i32 << (precision - 1)) - 1;
    let min_q = -(1i32 << (precision - 1));
    let mut shift = 10u8;
    while shift > 0 && (max_abs * ((1u64 << shift) as f64)) > (max_q as f64) {
        shift -= 1;
    }
    let scale = (1u64 << shift) as f64;
    let mut qcoeffs = [0i32; 4];
    for i in 0..order {
        qcoeffs[i] = (round_f64(a[1 + i] * scale) as i32).clamp(min_q, max_q);
    }

    let ok = match order {
        1 => lpc_residuals_64_into::<1>(samples, &qcoeffs[..1], shift, cand_folded),
        2 => lpc_residuals_64_into::<2>(samples, &qcoeffs[..2], shift, cand_folded),
        3 => lpc_residuals_64_into::<3>(samples, &qcoeffs[..3], shift, cand_folded),
        _ => lpc_residuals_64_into::<4>(samples, &qcoeffs[..4], shift, cand_folded),
    };
    if !ok {
        return;
    }
    let Some(rice) = best_rice_for_residuals(cand_folded, n, order) else {
        return;
    };
    let total_bits = 8u64
        + (order as u64) * (bps as u64)
        + 4u64
        + 5u64
        + (order as u64) * (precision as u64)
        + rice.total_bits;
    if total_bits < best.bits {
        best.kind = CodingKind::Lpc {
            order,
            qcoeffs,
            precision,
            shift,
            rice,
        };
        best.bits = total_bits;
        core::mem::swap(&mut best.folded, cand_folded);
    }
}

fn choose_coding_64_into(
    samples: &[i64],
    bps: u8,
    scratch: &mut SubframeScratch,
    best: &mut ChosenCoding,
) {
    let first = samples[0];
    if samples.iter().all(|&s| s == first) {
        best.kind = CodingKind::Constant;
        best.bits = 8 + u64::from(bps);
        return;
    }

    best.kind = CodingKind::Verbatim;
    best.bits = 8u64 + (samples.len() as u64) * (bps as u64);
    let max_order = 4usize.min(samples.len().saturating_sub(1));

    // Samples have up to 33 bits (for 32-bit stereo side channels), so 4 differences
    // fit in 37 bits without overflow in `i64`. RFC 9639 §9.2.7 requires coded
    // residuals to fit in 32-bit signed integers.
    scratch.diff_i64.clear();
    scratch.diff_i64.extend_from_slice(samples);
    for order in 0..=max_order {
        if order > 0 {
            for at in 1..scratch.diff_i64.len() {
                scratch.diff_i64[at - 1] = scratch.diff_i64[at] - scratch.diff_i64[at - 1];
            }
            scratch.diff_i64.pop();
        }
        if scratch.diff_i64.iter().all(|&r| i64::from(r as i32) == r) {
            scratch.cand_folded.clear();
            scratch
                .cand_folded
                .extend(scratch.diff_i64.iter().map(|&r| fold_residual(r as i32)));
            if let Some(rice) = best_rice_for_residuals(&scratch.cand_folded, samples.len(), order)
            {
                let total_bits = 8u64 + (order as u64) * (bps as u64) + rice.total_bits;
                if total_bits < best.bits {
                    best.kind = CodingKind::Fixed { order, rice };
                    best.bits = total_bits;
                    core::mem::swap(&mut best.folded, &mut scratch.cand_folded);
                }
            }
        }
    }

    let r = autocorrelation_64(samples);
    for order in 1..=4usize {
        try_lpc_candidate_64_into(samples, &r, order, bps, &mut scratch.cand_folded, best);
    }
}

fn write_subframe_64(bw: &mut BitWriter, samples: &[i64], bps: u8, coding: &ChosenCoding) {
    match coding.kind {
        CodingKind::Constant => {
            bw.write_bits(0x00, 8);
            bw.write_signed64(samples[0], bps);
        }
        CodingKind::Lpc {
            order,
            qcoeffs,
            precision,
            shift,
            rice,
        } => {
            let stype = (32 + order - 1) as u64;
            bw.write_bits(stype << 1, 8);
            for &s in &samples[..order] {
                bw.write_signed64(s, bps);
            }
            bw.write_bits((precision - 1) as u64, 4);
            bw.write_signed(shift as i32, 5);
            for &c in &qcoeffs[..order] {
                bw.write_signed(c, precision);
            }
            write_rice_residual(bw, &coding.folded, samples.len(), order, &rice);
        }
        CodingKind::Fixed { order, rice } => {
            let stype = (8 + order) as u64;
            bw.write_bits(stype << 1, 8);
            for &s in &samples[..order] {
                bw.write_signed64(s, bps);
            }
            write_rice_residual(bw, &coding.folded, samples.len(), order, &rice);
        }
        CodingKind::Verbatim => {
            bw.write_bits(0x02, 8);
            for &s in samples {
                bw.write_signed64(s, bps);
            }
        }
    }
}

/// Return `true` when an audio tail is shorter than 48 frames or its peak is below -80 dBFS.
pub fn is_silent_tail(interleaved: &[i32], channels: usize, bits_per_sample: u8) -> bool {
    if channels == 0 || interleaved.is_empty() {
        return true;
    }
    let frames = interleaved.len() / channels;
    if frames < 48 {
        return true;
    }
    let full_scale: u64 = match bits_per_sample {
        8 => 128,
        12 => 2_048,
        16 => 32_768,
        20 => 524_288,
        24 => 8_388_608,
        32 => 2_147_483_648,
        _ => return false,
    };
    let max_abs = interleaved
        .iter()
        .map(|s| u64::from(s.unsigned_abs()))
        .max()
        .unwrap_or(0);
    // 20 * log10(max_abs / full_scale) < -80.0  <=>  max_abs / full_scale < 10^-4
    max_abs.saturating_mul(10_000) < full_scale
}

/// How a frame names its sample rate (RFC 9639, sections 9.1.2 and 9.1.7): the four bits in its third byte, and for
/// a rate outside table 15 a number of one or two bytes, which stands after the block's length. Such a rate is
/// written as whole kHz in one byte if it is that and at most 255 kHz; else in Hz if it is at most 65 535; else in
/// tens of Hz if it is that and at most 655 350. This order is part of what makes the same sound the same bytes.
/// A rate that none of the three can hold gets 0: only the stream's head has it.
fn sample_rate_code(sample_rate: u32) -> (u8, u16, usize) {
    let common = common_rate_code(sample_rate);
    if common != 0 {
        (common, 0, 0)
    } else if sample_rate.is_multiple_of(1_000) && sample_rate <= 255_000 {
        (12, (sample_rate / 1_000) as u16, 1)
    } else if sample_rate <= 65_535 {
        (13, sample_rate as u16, 2)
    } else if sample_rate.is_multiple_of(10) && sample_rate <= 655_350 {
        (14, (sample_rate / 10) as u16, 2)
    } else {
        (0, 0, 0)
    }
}

/// The code of a rate that table 15 of RFC 9639 has, or 0.
fn common_rate_code(sample_rate: u32) -> u8 {
    match sample_rate {
        88_200 => 1,
        176_400 => 2,
        192_000 => 3,
        8_000 => 4,
        16_000 => 5,
        22_050 => 6,
        24_000 => 7,
        32_000 => 8,
        44_100 => 9,
        48_000 => 10,
        96_000 => 11,
        _ => 0,
    }
}

/// Encode interleaved 16-bit or 24-bit signed stereo PCM samples into an RFC 9639 FLAC stream, with their MD5.
///
/// Every frame names its sample size and its sample rate. A decoder that reads a frame without the stream's head
/// needs that, and Apple's decoder asks for it in every frame. The eleven rates that RFC 9639 has a code for (8, 16,
/// 22.05, 24, 32, 44.1, 48, 88.2, 96, 176.4 and 192 kHz) take no room. Another rate is written into the frame: as
/// whole kHz in one byte if it is that and at most 255 kHz, else in Hz in two bytes if it is at most 65 535, else
/// in tens of Hz in two bytes if it is that and at most 655 350. Only a rate that none of these can hold, such as
/// 700 001 Hz, is left to the stream's head.
pub fn encode_stereo(
    interleaved: &[i32],
    sample_rate: u32,
    bits_per_sample: u8,
    block_size: usize,
) -> Result<Vec<u8>, FlacError> {
    if bits_per_sample != 16 && bits_per_sample != 24 {
        return Err(FlacError::UnsupportedFormat(
            "only 16-bit and 24-bit stereo supported",
        ));
    }
    if sample_rate == 0 || sample_rate > 0xFFFFF {
        return Err(FlacError::InvalidInput("invalid sample rate"));
    }
    if !(16..=65535).contains(&block_size) {
        return Err(FlacError::InvalidInput("block size must be in 16..=65535"));
    }
    if !interleaved.len().is_multiple_of(2) {
        return Err(FlacError::InvalidInput(
            "stereo interleaved length must be even",
        ));
    }
    check_samples_range(interleaved, bits_per_sample)?;

    let total_samples = (interleaved.len() / 2) as u64;
    let mut frames_bytes: Vec<u8> = Vec::with_capacity(interleaved.len());
    let mut min_frame: u32 = u32::MAX;
    let mut max_frame: u32 = 0;

    let mut frame_idx: u64 = 0;
    let mut sample_pos: usize = 0;
    let total = interleaved.len() / 2;

    let mut left = Vec::with_capacity(block_size);
    let mut right = Vec::with_capacity(block_size);
    let mut mid = Vec::with_capacity(block_size);
    let mut side = Vec::with_capacity(block_size);
    let mut scratch = SubframeScratch::with_capacity(block_size);
    let mut c_l = ChosenCoding::with_capacity(block_size);
    let mut c_r = ChosenCoding::with_capacity(block_size);
    let mut c_m = ChosenCoding::with_capacity(block_size);
    let mut c_s = ChosenCoding::with_capacity(block_size);
    let mut payload = BitWriter::new();
    let mut header = Vec::with_capacity(16);

    while sample_pos < total {
        let count = (total - sample_pos).min(block_size);
        left.clear();
        right.clear();
        mid.clear();
        side.clear();
        for pair in interleaved[sample_pos * 2..(sample_pos + count) * 2]
            .as_chunks::<2>()
            .0
        {
            let l = pair[0];
            let r = pair[1];
            left.push(l);
            right.push(r);
            // RFC 9639 mid-side stereo: mid is bps bits, side is bps + 1 bits.
            mid.push(((l as i64 + r as i64) >> 1) as i32);
            side.push((l as i64 - r as i64) as i32);
        }

        // Independent L/R (ch=0x1) or mid/side (ch=0xA): the one that takes fewer bytes, L/R if they take the same.
        choose_coding_into(&left, bits_per_sample, &mut scratch, &mut c_l);
        choose_coding_into(&right, bits_per_sample, &mut scratch, &mut c_r);
        choose_coding_into(&mid, bits_per_sample, &mut scratch, &mut c_m);
        choose_coding_into(&side, bits_per_sample + 1, &mut scratch, &mut c_s);
        let lr_bytes = (c_l.bits + c_r.bits).div_ceil(8);
        let ms_bytes = (c_m.bits + c_s.bits).div_ceil(8);
        payload.clear();
        let ch_byte = if ms_bytes < lr_bytes {
            write_subframe(&mut payload, &mid, bits_per_sample, &c_m);
            write_subframe(&mut payload, &side, bits_per_sample + 1, &c_s);
            0xA0u8 // mid/side (0b1010)
        } else {
            write_subframe(&mut payload, &left, bits_per_sample, &c_l);
            write_subframe(&mut payload, &right, bits_per_sample, &c_r);
            0x10u8 // independent stereo (0b0001)
        };
        let chosen_payload = payload.finish_bytes();

        header.clear();
        // Sync 0x3FFE, reserved 0, fixed blocking 0 -> 0xFF 0xF8
        header.push(0xFF);
        header.push(0xF8);
        // Block size code: 0b0111 = 16-bit (n-1); then the sample rate's code, 0 for a rate that has none.
        let (rate_code, rate_number, rate_bytes) = sample_rate_code(sample_rate);
        header.push(0x70 | rate_code);
        // Channel assignment: 0b0001 (independent) or 0b1010 (mid/side); then the sample size, 0b100 for 16 bits
        // and 0b110 for 24 (RFC 9639, section 9.1.4), and a bit that is always 0.
        let size_bits = if bits_per_sample == 16 { 0x08u8 } else { 0x0C };
        header.push(ch_byte | size_bits);
        encode_utf8_number(frame_idx, &mut header);
        let bs_minus_1 = (count - 1) as u16;
        header.push((bs_minus_1 >> 8) as u8);
        header.push((bs_minus_1 & 0xFF) as u8);
        // A rate outside the table follows the block's length (RFC 9639, section 9.1.7).
        header.extend_from_slice(&rate_number.to_be_bytes()[2 - rate_bytes..]);
        let h_crc = crc8(&header);
        header.push(h_crc);

        let frame_start = frames_bytes.len();
        frames_bytes.extend_from_slice(&header);
        frames_bytes.extend_from_slice(chosen_payload);
        let f_crc = crc16(&frames_bytes[frame_start..]);
        frames_bytes.push((f_crc >> 8) as u8);
        frames_bytes.push((f_crc & 0xFF) as u8);

        let flen = (frames_bytes.len() - frame_start) as u32;
        if flen < min_frame {
            min_frame = flen;
        }
        if flen > max_frame {
            max_frame = flen;
        }

        sample_pos += count;
        frame_idx += 1;
    }

    if total == 0 {
        min_frame = 0;
    }

    let min_bs = (total.min(block_size)) as u16;
    let max_bs = min_bs;

    let mut out = Vec::with_capacity(42 + frames_bytes.len());
    out.extend_from_slice(b"fLaC");
    // STREAMINFO block: last=1 (0x80), type=0, length=34 (0x000022)
    out.extend_from_slice(&[0x80, 0x00, 0x00, 34]);
    out.extend_from_slice(&min_bs.to_be_bytes());
    out.extend_from_slice(&max_bs.to_be_bytes());
    out.extend_from_slice(&min_frame.to_be_bytes()[1..4]);
    out.extend_from_slice(&max_frame.to_be_bytes()[1..4]);
    // 20-bit sample_rate | 3-bit (channels-1) | 5-bit (bps-1) | 36-bit total_samples = 64 bits
    let packed: u64 = ((sample_rate as u64) << 44)
        | (((2u64 - 1) & 0x7) << 41)
        | ((((bits_per_sample as u64) - 1) & 0x1F) << 36)
        | (total_samples & ((1u64 << 36) - 1));
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&md5::of_wide_samples(interleaved, bits_per_sample));
    out.extend_from_slice(&frames_bytes);
    Ok(out)
}

/// Encode planar 1..=8 channel signed PCM samples (`bits_per_sample` in `[8, 12, 16, 20, 24, 32]`)
/// into an RFC 9639 FLAC stream with full `STREAMINFO` MD5 integrity signature.
///
/// Stereo streams evaluate all four RFC 9639 stereo channel assignments (independent, left-side,
/// right-side, and mid-side, including 33-bit side subframes for 32-bit audio) and pick the most
/// compact mode per frame.
pub fn encode_pcm(
    channels: &[&[i32]],
    sample_rate: u32,
    bits_per_sample: u8,
    block_size: usize,
) -> Result<Vec<u8>, FlacError> {
    encode_pcm_inner(channels, sample_rate, bits_per_sample, block_size, None)
}

/// Encode planar 1..=8 channel signed PCM samples (`bits_per_sample` in `[8, 12, 16, 20, 24, 32]`)
/// into an RFC 9639 FLAC stream with both `STREAMINFO` (including MD5) and a `SEEKTABLE` metadata
/// block (block type `3`) spaced at most `seek_interval_samples` apart (`0` or `<= block_size`
/// writes one seek point per frame).
pub fn encode_pcm_with_seektable(
    channels: &[&[i32]],
    sample_rate: u32,
    bits_per_sample: u8,
    block_size: usize,
    seek_interval_samples: usize,
) -> Result<Vec<u8>, FlacError> {
    encode_pcm_inner(
        channels,
        sample_rate,
        bits_per_sample,
        block_size,
        Some(seek_interval_samples.max(1) as u64),
    )
}

fn encode_pcm_inner(
    channels: &[&[i32]],
    sample_rate: u32,
    bits_per_sample: u8,
    block_size: usize,
    seek_interval: Option<u64>,
) -> Result<Vec<u8>, FlacError> {
    if !(1..=8).contains(&channels.len()) {
        return Err(FlacError::InvalidInput("channels must be in 1..=8"));
    }
    let size_bits: u8 = match bits_per_sample {
        8 => 0x02,
        12 => 0x04,
        16 => 0x08,
        20 => 0x0A,
        24 => 0x0C,
        32 => 0x0E,
        _ => {
            return Err(FlacError::UnsupportedFormat(
                "bits_per_sample must be 8, 12, 16, 20, 24, or 32",
            ));
        }
    };
    if sample_rate == 0 || sample_rate > 0xFFFFF {
        return Err(FlacError::InvalidInput("invalid sample rate"));
    }
    if !(16..=65535).contains(&block_size) {
        return Err(FlacError::InvalidInput("block size must be in 16..=65535"));
    }
    let total = channels[0].len();
    if channels.iter().any(|c| c.len() != total) {
        return Err(FlacError::InvalidInput("channel lengths must match"));
    }
    let total_samples = total as u64;
    if total_samples >= (1u64 << 36) {
        return Err(FlacError::InvalidInput("too many samples for STREAMINFO"));
    }
    for ch in channels {
        check_samples_range(ch, bits_per_sample)?;
    }

    let num_channels = channels.len();
    let mut frames_bytes: Vec<u8> = Vec::with_capacity(total.saturating_mul(num_channels));
    let mut seek_points: Vec<SeekPoint> = Vec::new();
    let mut next_seek_sample: u64 = 0;
    let mut min_frame: u32 = u32::MAX;
    let mut max_frame: u32 = 0;

    let mut frame_idx: u64 = 0;
    let mut sample_pos: usize = 0;

    let mut left = Vec::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut right = Vec::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut mid = Vec::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut side = Vec::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut mono_buf = Vec::with_capacity(if num_channels != 2 { block_size } else { 0 });
    let mut scratch = SubframeScratch::with_capacity(block_size);
    let mut c_l = ChosenCoding::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut c_r = ChosenCoding::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut c_m = ChosenCoding::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut c_s = ChosenCoding::with_capacity(if num_channels == 2 { block_size } else { 0 });
    let mut c_mono = ChosenCoding::with_capacity(if num_channels != 2 { block_size } else { 0 });
    let mut payload = BitWriter::new();
    let mut header = Vec::with_capacity(16);

    while sample_pos < total {
        let count = (total - sample_pos).min(block_size);
        let frame_byte_offset = frames_bytes.len() as u64;
        if let Some(interval) = seek_interval
            && (sample_pos as u64) >= next_seek_sample
        {
            seek_points.push(SeekPoint {
                sample_number: sample_pos as u64,
                byte_offset: frame_byte_offset,
                frame_samples: count as u16,
            });
            next_seek_sample = (sample_pos as u64).saturating_add(interval);
        }

        payload.clear();
        let ch_byte = if num_channels == 2 {
            left.clear();
            right.clear();
            mid.clear();
            side.clear();
            let ch0 = &channels[0][sample_pos..sample_pos + count];
            let ch1 = &channels[1][sample_pos..sample_pos + count];
            for (&l32, &r32) in ch0.iter().zip(ch1) {
                let l = i64::from(l32);
                let r = i64::from(r32);
                left.push(l);
                right.push(r);
                mid.push((l + r) >> 1);
                side.push(l - r);
            }

            choose_coding_64_into(&left, bits_per_sample, &mut scratch, &mut c_l);
            choose_coding_64_into(&right, bits_per_sample, &mut scratch, &mut c_r);
            choose_coding_64_into(&mid, bits_per_sample, &mut scratch, &mut c_m);
            choose_coding_64_into(&side, bits_per_sample + 1, &mut scratch, &mut c_s);

            let bytes_lr = (c_l.bits + c_r.bits).div_ceil(8);
            let bytes_ls = (c_l.bits + c_s.bits).div_ceil(8);
            let bytes_sr = (c_s.bits + c_r.bits).div_ceil(8);
            let bytes_ms = (c_m.bits + c_s.bits).div_ceil(8);

            let mut best_mode = 0x10u8;
            let mut best_bytes = bytes_lr;
            for (mode, bytes) in [(0x80u8, bytes_ls), (0x90, bytes_sr), (0xA0, bytes_ms)] {
                if bytes < best_bytes {
                    best_bytes = bytes;
                    best_mode = mode;
                }
            }

            match best_mode {
                0x80 => {
                    write_subframe_64(&mut payload, &left, bits_per_sample, &c_l);
                    write_subframe_64(&mut payload, &side, bits_per_sample + 1, &c_s);
                }
                0x90 => {
                    write_subframe_64(&mut payload, &side, bits_per_sample + 1, &c_s);
                    write_subframe_64(&mut payload, &right, bits_per_sample, &c_r);
                }
                0xA0 => {
                    write_subframe_64(&mut payload, &mid, bits_per_sample, &c_m);
                    write_subframe_64(&mut payload, &side, bits_per_sample + 1, &c_s);
                }
                _ => {
                    write_subframe_64(&mut payload, &left, bits_per_sample, &c_l);
                    write_subframe_64(&mut payload, &right, bits_per_sample, &c_r);
                }
            }
            best_mode
        } else {
            for ch in channels {
                mono_buf.clear();
                mono_buf.extend(
                    ch[sample_pos..sample_pos + count]
                        .iter()
                        .map(|&s| i64::from(s)),
                );
                choose_coding_64_into(&mono_buf, bits_per_sample, &mut scratch, &mut c_mono);
                write_subframe_64(&mut payload, &mono_buf, bits_per_sample, &c_mono);
            }
            ((num_channels as u8) - 1) << 4
        };
        let chosen_payload = payload.finish_bytes();

        header.clear();
        header.push(0xFF);
        header.push(0xF8);
        let (rate_code, rate_number, rate_bytes) = sample_rate_code(sample_rate);
        header.push(0x70 | rate_code);
        header.push(ch_byte | size_bits);
        encode_utf8_number(frame_idx, &mut header);
        let bs_minus_1 = (count - 1) as u16;
        header.push((bs_minus_1 >> 8) as u8);
        header.push((bs_minus_1 & 0xFF) as u8);
        header.extend_from_slice(&rate_number.to_be_bytes()[2 - rate_bytes..]);
        let h_crc = crc8(&header);
        header.push(h_crc);

        let frame_start = frames_bytes.len();
        frames_bytes.extend_from_slice(&header);
        frames_bytes.extend_from_slice(chosen_payload);
        let f_crc = crc16(&frames_bytes[frame_start..]);
        frames_bytes.push((f_crc >> 8) as u8);
        frames_bytes.push((f_crc & 0xFF) as u8);

        let flen = (frames_bytes.len() - frame_start) as u32;
        if flen < min_frame {
            min_frame = flen;
        }
        if flen > max_frame {
            max_frame = flen;
        }

        sample_pos += count;
        frame_idx += 1;
    }

    if total == 0 {
        min_frame = 0;
    }

    let min_bs = block_size as u16;
    let max_bs = block_size as u16;

    let seek_block_bytes = if seek_interval.is_some() {
        let body_len = seek_points
            .len()
            .checked_mul(18)
            .filter(|&n| n <= 0xFF_FFFF)
            .ok_or(FlacError::InvalidInput(
                "SEEKTABLE exceeds 24-bit block length",
            ))?;
        4 + body_len
    } else {
        0
    };

    let mut out = Vec::with_capacity(42 + seek_block_bytes + frames_bytes.len());
    out.extend_from_slice(b"fLaC");
    let si_header = if seek_interval.is_some() { 0x00 } else { 0x80 };
    out.extend_from_slice(&[si_header, 0x00, 0x00, 34]);
    out.extend_from_slice(&min_bs.to_be_bytes());
    out.extend_from_slice(&max_bs.to_be_bytes());
    out.extend_from_slice(&min_frame.to_be_bytes()[1..4]);
    out.extend_from_slice(&max_frame.to_be_bytes()[1..4]);
    let packed: u64 = ((sample_rate as u64) << 44)
        | ((((num_channels as u64) - 1) & 0x7) << 41)
        | ((((bits_per_sample as u64) - 1) & 0x1F) << 36)
        | (total_samples & ((1u64 << 36) - 1));
    out.extend_from_slice(&packed.to_be_bytes());
    out.extend_from_slice(&md5::of_planar_samples(channels, bits_per_sample));
    if seek_interval.is_some() {
        let body_len = (seek_points.len() * 18) as u32;
        let len_be = body_len.to_be_bytes();
        out.extend_from_slice(&[0x83, len_be[1], len_be[2], len_be[3]]);
        for sp in &seek_points {
            out.extend_from_slice(&sp.sample_number.to_be_bytes());
            out.extend_from_slice(&sp.byte_offset.to_be_bytes());
            out.extend_from_slice(&sp.frame_samples.to_be_bytes());
        }
    }
    out.extend_from_slice(&frames_bytes);
    Ok(out)
}

/// Parse the payload of a FLAC `SEEKTABLE` metadata block (type `3`, RFC 9639 §8.5).
///
/// Placeholder points (`sample_number == 0xFFFF_FFFF_FFFF_FFFF`) are ignored.
/// Non-placeholder points must have strictly ascending `sample_number` and non-decreasing `byte_offset`.
pub fn parse_seek_table_block(block: &[u8]) -> Result<Vec<SeekPoint>, FlacError> {
    if !block.len().is_multiple_of(18) {
        return Err(FlacError::InvalidInput(
            "SEEKTABLE length must be a multiple of 18",
        ));
    }
    let entries = block.as_chunks::<18>().0;
    let mut points = Vec::new();
    let mut prev_sample: Option<u64> = None;
    let mut prev_byte: Option<u64> = None;
    for entry in entries {
        let sample_number = u64::from_be_bytes([
            entry[0], entry[1], entry[2], entry[3], entry[4], entry[5], entry[6], entry[7],
        ]);
        if sample_number == SEEKPOINT_PLACEHOLDER {
            continue;
        }
        let byte_offset = u64::from_be_bytes([
            entry[8], entry[9], entry[10], entry[11], entry[12], entry[13], entry[14], entry[15],
        ]);
        let frame_samples = u16::from_be_bytes([entry[16], entry[17]]);
        if let Some(prev) = prev_sample
            && sample_number <= prev
        {
            return Err(FlacError::InvalidInput(
                "non-monotonic SEEKTABLE sample_number",
            ));
        }
        if let Some(prev_b) = prev_byte
            && byte_offset < prev_b
        {
            return Err(FlacError::InvalidInput("decreasing SEEKTABLE byte_offset"));
        }
        prev_sample = Some(sample_number);
        prev_byte = Some(byte_offset);
        points.push(SeekPoint {
            sample_number,
            byte_offset,
            frame_samples,
        });
    }
    Ok(points)
}

/// Parse FLAC metadata blocks (`STREAMINFO` and optional `SEEKTABLE`, block type `3`) and return
/// `(stream_info, seek_points, audio_data_offset)`.
///
/// Placeholder seek points (`0xFFFF_FFFF_FFFF_FFFF`) are ignored.
pub fn parse_seek_table(bytes: &[u8]) -> Result<(StreamInfo, Vec<SeekPoint>, usize), FlacError> {
    if bytes.len() < 4 || &bytes[0..4] != b"fLaC" {
        return Err(FlacError::BadMagic);
    }
    let mut pos = 4usize;
    let mut info: Option<StreamInfo> = None;
    let mut seek_table: Option<Vec<SeekPoint>> = None;
    let mut blocks = 0usize;
    const MAX_METADATA_BLOCKS: usize = 64;
    loop {
        blocks += 1;
        if blocks > MAX_METADATA_BLOCKS {
            return Err(FlacError::UnsupportedFormat("too many metadata blocks"));
        }
        if pos + 4 > bytes.len() {
            return Err(FlacError::Truncated);
        }
        let header = bytes[pos];
        let is_last = (header & 0x80) != 0;
        let block_type = header & 0x7F;
        if block_type == 127 {
            return Err(FlacError::InvalidInput("invalid metadata block type 127"));
        }
        if blocks == 1 && block_type != 0 {
            return Err(FlacError::MissingStreamInfo);
        }
        if block_type == 0 && info.is_some() {
            return Err(FlacError::InvalidInput(
                "duplicate STREAMINFO metadata block",
            ));
        }
        let len = ((bytes[pos + 1] as usize) << 16)
            | ((bytes[pos + 2] as usize) << 8)
            | (bytes[pos + 3] as usize);
        pos += 4;
        if pos + len > bytes.len() {
            return Err(FlacError::Truncated);
        }
        if block_type == 0 {
            if len != 34 {
                return Err(FlacError::UnsupportedFormat("STREAMINFO must be 34 bytes"));
            }
            let b = &bytes[pos..pos + 34];
            let min_block_size = u16::from_be_bytes([b[0], b[1]]);
            let max_block_size = u16::from_be_bytes([b[2], b[3]]);
            let min_frame_size = ((b[4] as u32) << 16) | ((b[5] as u32) << 8) | (b[6] as u32);
            let max_frame_size = ((b[7] as u32) << 16) | ((b[8] as u32) << 8) | (b[9] as u32);
            let packed =
                u64::from_be_bytes([b[10], b[11], b[12], b[13], b[14], b[15], b[16], b[17]]);
            let sample_rate = (packed >> 44) as u32;
            let channels = (((packed >> 41) & 0x7) as u8) + 1;
            let bits_per_sample = (((packed >> 36) & 0x1F) as u8) + 1;
            let total_samples = packed & ((1u64 << 36) - 1);
            let mut md5 = [0u8; 16];
            md5.copy_from_slice(&b[18..34]);
            info = Some(StreamInfo {
                min_block_size,
                max_block_size,
                min_frame_size,
                max_frame_size,
                sample_rate,
                channels,
                bits_per_sample,
                total_samples,
                md5,
            });
        } else if block_type == 3 {
            if seek_table.is_some() {
                return Err(FlacError::InvalidInput(
                    "duplicate SEEKTABLE metadata block",
                ));
            }
            seek_table = Some(parse_seek_table_block(&bytes[pos..pos + len])?);
        }
        pos += len;
        if is_last {
            break;
        }
    }
    let si = info.ok_or(FlacError::MissingStreamInfo)?;
    if si.sample_rate == 0 {
        return Err(FlacError::InvalidInput("sample rate must be > 0"));
    }
    let points = seek_table.unwrap_or_default();
    if si.total_samples > 0 && points.iter().any(|p| p.sample_number >= si.total_samples) {
        return Err(FlacError::InvalidInput(
            "SEEKTABLE sample_number exceeds total_samples",
        ));
    }
    Ok((si, points, pos))
}

/// Parse STREAMINFO and return `(info, audio_data_offset)`. Stereo of 16 or 24 bits only: [`Reader`] takes the rest.
pub fn parse_stream_info(bytes: &[u8]) -> Result<(StreamInfo, usize), FlacError> {
    let (si, pos) = any_stream_info(bytes)?;
    if si.channels != 2 || (si.bits_per_sample != 16 && si.bits_per_sample != 24) {
        return Err(FlacError::UnsupportedFormat(
            "only 16/24-bit stereo supported",
        ));
    }
    Ok((si, pos))
}

/// STREAMINFO, whatever it says, and where the audio begins.
fn any_stream_info(bytes: &[u8]) -> Result<(StreamInfo, usize), FlacError> {
    if bytes.len() < 4 || &bytes[0..4] != b"fLaC" {
        return Err(FlacError::BadMagic);
    }
    let mut pos = 4usize;
    let mut info: Option<StreamInfo> = None;
    let mut blocks = 0usize;
    const MAX_METADATA_BLOCKS: usize = 64;
    loop {
        blocks += 1;
        if blocks > MAX_METADATA_BLOCKS {
            return Err(FlacError::UnsupportedFormat("too many metadata blocks"));
        }
        if pos + 4 > bytes.len() {
            return Err(FlacError::Truncated);
        }
        let header = bytes[pos];
        let is_last = (header & 0x80) != 0;
        let block_type = header & 0x7F;
        if block_type == 127 {
            return Err(FlacError::InvalidInput("invalid metadata block type 127"));
        }
        if blocks == 1 && block_type != 0 {
            return Err(FlacError::MissingStreamInfo);
        }
        if block_type == 0 && info.is_some() {
            return Err(FlacError::InvalidInput(
                "duplicate STREAMINFO metadata block",
            ));
        }
        let len = ((bytes[pos + 1] as usize) << 16)
            | ((bytes[pos + 2] as usize) << 8)
            | (bytes[pos + 3] as usize);
        pos += 4;
        if pos + len > bytes.len() {
            return Err(FlacError::Truncated);
        }
        if block_type == 0 {
            if len != 34 {
                return Err(FlacError::UnsupportedFormat("STREAMINFO must be 34 bytes"));
            }
            let b = &bytes[pos..pos + 34];
            let min_block_size = u16::from_be_bytes([b[0], b[1]]);
            let max_block_size = u16::from_be_bytes([b[2], b[3]]);
            let min_frame_size = ((b[4] as u32) << 16) | ((b[5] as u32) << 8) | (b[6] as u32);
            let max_frame_size = ((b[7] as u32) << 16) | ((b[8] as u32) << 8) | (b[9] as u32);
            let packed =
                u64::from_be_bytes([b[10], b[11], b[12], b[13], b[14], b[15], b[16], b[17]]);
            let sample_rate = (packed >> 44) as u32;
            let channels = (((packed >> 41) & 0x7) as u8) + 1;
            let bits_per_sample = (((packed >> 36) & 0x1F) as u8) + 1;
            let total_samples = packed & ((1u64 << 36) - 1);
            let mut md5 = [0u8; 16];
            md5.copy_from_slice(&b[18..34]);
            info = Some(StreamInfo {
                min_block_size,
                max_block_size,
                min_frame_size,
                max_frame_size,
                sample_rate,
                channels,
                bits_per_sample,
                total_samples,
                md5,
            });
        }
        pos += len;
        if is_last {
            break;
        }
    }
    let si = info.ok_or(FlacError::MissingStreamInfo)?;
    if si.sample_rate == 0 {
        return Err(FlacError::InvalidInput("sample rate must be > 0"));
    }
    Ok((si, pos))
}

fn decode_rice_residual(
    br: &mut BitReader<'_>,
    n: usize,
    out: &mut Vec<i64>,
) -> Result<(), FlacError> {
    let method = br.read_bits(2)?;
    let param_bits = match method {
        0 => 4u8,
        1 => 5u8,
        _ => return Err(FlacError::BadSubframe("unsupported residual coding method")),
    };
    let esc_param = (1u64 << param_bits) - 1;
    let p_order = br.read_bits(4)?;
    let parts = 1usize << p_order;
    let part_size = n / parts;
    // The partitions must fill the block: each has the same length, the first one with the warm-up samples in it.
    if part_size * parts != n || part_size < out.len() {
        return Err(FlacError::BadSubframe("partitions do not fill the block"));
    }
    for p in 0..parts {
        let param = br.read_bits(param_bits)?;
        let count = if p == 0 {
            part_size - out.len()
        } else {
            part_size
        };
        if param == esc_param {
            let bits = br.read_bits(5)? as u32;
            for _ in 0..count {
                let r = if bits == 0 { 0 } else { br.read_signed(bits)? };
                out.push(r);
            }
        } else {
            let k = param as u8;
            for _ in 0..count {
                let folded = br.read_rice(k)?;
                let val = ((folded >> 1) as i64) ^ -((folded & 1) as i64);
                out.push(val);
            }
        }
    }
    Ok(())
}

/// Turns residuals into samples. The first `N` are samples already. `coeffs` begins with that of the sample just before.
#[inline]
fn restore<const N: usize>(samples: &mut [i64], coeffs: &[i64; N], shift: u32) {
    if samples.len() <= N {
        return;
    }
    for i in N..samples.len() {
        let mut sum = 0i64;
        for k in 0..N {
            sum = sum.wrapping_add(coeffs[k].wrapping_mul(samples[i - 1 - k]));
        }
        samples[i] = samples[i].wrapping_add(sum >> shift);
    }
}

fn decode_subframe_into(
    br: &mut BitReader<'_>,
    block_size: usize,
    bps: u8,
    samples: &mut Vec<i64>,
    coeffs: &mut [i64; 32],
) -> Result<(), FlacError> {
    let zero_pad = br.read_bits(1)?;
    if zero_pad != 0 {
        return Err(FlacError::BadSubframe("non-zero subframe padding bit"));
    }
    let stype = br.read_bits(6)?;
    let wasted_flag = br.read_bits(1)?;
    let wasted = if wasted_flag != 0 {
        br.read_unary()? + 1
    } else {
        0
    };
    if u64::from(wasted) >= u64::from(bps) {
        return Err(FlacError::BadSubframe("wasted bits leave no sample depth"));
    }
    let eff_bps = u32::from(bps) - wasted;

    samples.clear();
    if samples.capacity() < block_size {
        samples.reserve(block_size - samples.len());
    }
    if stype == 0 {
        // CONSTANT
        let v = br.read_signed(eff_bps)?;
        samples.resize(block_size, v);
    } else if stype == 1 {
        // VERBATIM
        for _ in 0..block_size {
            samples.push(br.read_signed(eff_bps)?);
        }
    } else if (8..=12).contains(&stype) {
        // FIXED order 0..=4
        let order = (stype - 8) as usize;
        if order > block_size {
            return Err(FlacError::BadSubframe("fixed order exceeds block size"));
        }
        for _ in 0..order {
            samples.push(br.read_signed(eff_bps)?);
        }
        decode_rice_residual(br, block_size, samples)?;
        match order {
            1 => restore(samples, &[1], 0),
            2 => restore(samples, &[2, -1], 0),
            3 => restore(samples, &[3, -3, 1], 0),
            4 => restore(samples, &[4, -6, 4, -1], 0),
            _ => {}
        }
    } else if (32..=63).contains(&stype) {
        // LPC order 1..=32 (RFC 9639 §9.2.6)
        let order = (stype - 31) as usize;
        if order > block_size {
            return Err(FlacError::BadSubframe("lpc order exceeds block size"));
        }
        for _ in 0..order {
            samples.push(br.read_signed(eff_bps)?);
        }
        let prec_raw = br.read_bits(4)? as u32;
        if prec_raw == 15 {
            return Err(FlacError::BadSubframe("invalid lpc precision 15"));
        }
        let prec = prec_raw + 1;
        let shift = br.read_signed(5)?;
        if shift < 0 {
            return Err(FlacError::BadSubframe("negative lpc shift unsupported"));
        }
        let shift_u32 = shift as u32;
        for c in &mut coeffs[..order] {
            *c = br.read_signed(prec)?;
        }
        decode_rice_residual(br, block_size, samples)?;
        // Specialize orders 1..=12 (covering standard compression levels 0..=8) so LLVM unrolls without copy_within.
        match &coeffs[..order] {
            &[a] => restore(samples, &[a], shift_u32),
            &[a, b] => restore(samples, &[a, b], shift_u32),
            &[a, b, c] => restore(samples, &[a, b, c], shift_u32),
            &[a, b, c, d] => restore(samples, &[a, b, c, d], shift_u32),
            &[a, b, c, d, e] => restore(samples, &[a, b, c, d, e], shift_u32),
            &[a, b, c, d, e, f] => restore(samples, &[a, b, c, d, e, f], shift_u32),
            &[a, b, c, d, e, f, g] => restore(samples, &[a, b, c, d, e, f, g], shift_u32),
            &[a, b, c, d, e, f, g, h] => restore(samples, &[a, b, c, d, e, f, g, h], shift_u32),
            &[a, b, c, d, e, f, g, h, i] => {
                restore(samples, &[a, b, c, d, e, f, g, h, i], shift_u32)
            }
            &[a, b, c, d, e, f, g, h, i, j] => {
                restore(samples, &[a, b, c, d, e, f, g, h, i, j], shift_u32)
            }
            &[a, b, c, d, e, f, g, h, i, j, k] => {
                restore(samples, &[a, b, c, d, e, f, g, h, i, j, k], shift_u32)
            }
            &[a, b, c, d, e, f, g, h, i, j, k, l] => {
                restore(samples, &[a, b, c, d, e, f, g, h, i, j, k, l], shift_u32)
            }
            cs => {
                for i in order..block_size {
                    let before = samples[i - order..i].iter().rev();
                    let sum: i64 = before
                        .zip(cs)
                        .fold(0i64, |acc, (&s, &c)| acc.wrapping_add(c.wrapping_mul(s)));
                    samples[i] = samples[i].wrapping_add(sum >> shift_u32);
                }
            }
        }
    } else {
        return Err(FlacError::BadSubframe("unsupported subframe type"));
    }

    if wasted > 0 {
        for s in samples.iter_mut() {
            *s = s.wrapping_shl(wasted);
        }
    }
    Ok(())
}

struct DecodeScratch {
    left: Vec<i64>,
    right: Vec<i64>,
    coeffs: [i64; 32],
}

impl DecodeScratch {
    fn new() -> Self {
        Self {
            left: Vec::new(),
            right: Vec::new(),
            coeffs: [0; 32],
        }
    }
}

struct StereoFrameMeta {
    number: u64,
    len: u32,
    byte_len: usize,
    ch_code: u8,
}

fn read_stereo_frame_into_scratch(
    bytes: &[u8],
    info: &StreamInfo,
    start: usize,
    scratch: &mut DecodeScratch,
) -> Result<StereoFrameMeta, FlacError> {
    if start + 6 > bytes.len() {
        return Err(FlacError::Truncated);
    }
    if bytes[start] != 0xFF || (bytes[start + 1] & 0xFC) != 0xF8 {
        return Err(FlacError::BadSync);
    }
    let bs_code = (bytes[start + 2] >> 4) & 0x0F;
    let sr_code = bytes[start + 2] & 0x0F;
    let ch_code = (bytes[start + 3] >> 4) & 0x0F;
    let ss_code = (bytes[start + 3] >> 1) & 0x07;
    if sr_code == 15 || (bytes[start + 3] & 1) != 0 {
        return Err(FlacError::BadSync);
    }

    let mut pos = start + 4;
    let number = decode_utf8_number(bytes, &mut pos)?;

    let block_size: u32 = match bs_code {
        1 => 192,
        2..=5 => 576 << (bs_code - 2),
        6 => {
            if pos >= bytes.len() {
                return Err(FlacError::Truncated);
            }
            let v = bytes[pos] as u32 + 1;
            pos += 1;
            v
        }
        7 => {
            if pos + 2 > bytes.len() {
                return Err(FlacError::Truncated);
            }
            let v = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as u32 + 1;
            pos += 2;
            v
        }
        8..=15 => 256 << (bs_code - 8),
        _ => return Err(FlacError::BadSync),
    };

    if sr_code == 12 {
        pos += 1;
    } else if sr_code == 13 || sr_code == 14 {
        pos += 2;
    }
    if pos >= bytes.len() {
        return Err(FlacError::Truncated);
    }
    if crc8(&bytes[start..pos]) != bytes[pos] {
        return Err(FlacError::BadHeaderCrc);
    }
    pos += 1;

    let bps = match ss_code {
        0 => info.bits_per_sample,
        1 => 8,
        2 => 12,
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => return Err(FlacError::UnsupportedFormat("unsupported frame bit depth")),
    };
    if !(4..=32).contains(&bps) {
        return Err(FlacError::UnsupportedFormat("unsupported frame bit depth"));
    }
    if bps != info.bits_per_sample {
        return Err(FlacError::UnsupportedFormat("the depth changes"));
    }

    let (more_l, more_r) = match ch_code {
        0x1 if info.channels == 2 => (0u8, 0u8),
        0x8 if info.channels == 2 => (0u8, 1u8),
        0x9 if info.channels == 2 => (1u8, 0u8),
        0xA if info.channels == 2 => (0u8, 1u8),
        _ => {
            return Err(FlacError::UnsupportedFormat(
                "unsupported channel assignment",
            ));
        }
    };

    let mut br = BitReader::new(bytes, pos);
    decode_subframe_into(
        &mut br,
        block_size as usize,
        bps + more_l,
        &mut scratch.left,
        &mut scratch.coeffs,
    )?;
    decode_subframe_into(
        &mut br,
        block_size as usize,
        bps + more_r,
        &mut scratch.right,
        &mut scratch.coeffs,
    )?;
    br.align_byte();
    let crc_pos = br.byte_pos();
    if crc_pos + 2 > bytes.len() {
        return Err(FlacError::Truncated);
    }
    let expected_crc16 = crc16(&bytes[start..crc_pos]);
    let actual_crc16 = u16::from_be_bytes([bytes[crc_pos], bytes[crc_pos + 1]]);
    if expected_crc16 != actual_crc16 {
        return Err(FlacError::BadFrameCrc);
    }

    Ok(StereoFrameMeta {
        number,
        len: block_size,
        byte_len: crc_pos + 2 - start,
        ch_code,
    })
}

fn decode_subframe(
    br: &mut BitReader<'_>,
    block_size: usize,
    bps: u8,
) -> Result<Vec<i64>, FlacError> {
    let mut samples = Vec::new();
    let mut coeffs = [0i64; 32];
    decode_subframe_into(br, block_size, bps, &mut samples, &mut coeffs)?;
    Ok(samples)
}

/// One frame, decoded.
struct Frame {
    /// The frame's number, or that of its first sample if `by_sample`.
    number: u64,
    by_sample: bool,
    /// Samples in each channel.
    len: u32,
    byte_len: usize,
    bits_per_sample: u8,
    out_of_range: bool,
    channels: Vec<Vec<i32>>,
}

impl Frame {
    fn stereo(&self) -> Result<(&[i32], &[i32]), FlacError> {
        match &self.channels[..] {
            [left, right] => Ok((left, right)),
            _ => Err(FlacError::UnsupportedFormat(
                "unsupported channel assignment",
            )),
        }
    }
}

/// Decode a single FLAC audio frame (1 to 8 channels, 4 to 32 bits) starting at `bytes[byte_offset..]`.
///
/// Pass `&window[..]` with `byte_offset = 0` when decoding from a streaming byte window,
/// or `(full_file_bytes, frame_offset)` when decoding in memory.
/// Verifies header CRC-8, footer CRC-16, bit-depth consistency, and sample range.
pub fn decode_frame_at(
    bytes: &[u8],
    info: &StreamInfo,
    byte_offset: usize,
) -> Result<DecodedFrame, FlacError> {
    if !(4..=32).contains(&info.bits_per_sample) {
        return Err(FlacError::UnsupportedFormat(
            "sample depth must be 4 to 32 bits",
        ));
    }
    let frame = read_frame(bytes, info, byte_offset)?;
    if frame.bits_per_sample != info.bits_per_sample {
        return Err(FlacError::UnsupportedFormat("the depth changes"));
    }
    if frame.out_of_range {
        return Err(FlacError::SampleRange);
    }
    Ok(DecodedFrame {
        number: frame.number,
        by_sample: frame.by_sample,
        frame_samples: frame.len,
        byte_len: frame.byte_len,
        channels: frame.channels,
    })
}

/// A stereo frame as `(number, samples, bytes, interleaved)`.
fn decode_stereo_frame_at(
    bytes: &[u8],
    info: &StreamInfo,
    start: usize,
) -> Result<(u64, u32, usize, Vec<i32>), FlacError> {
    let frame = read_frame(bytes, info, start)?;
    let (left, right) = frame.stereo()?;
    if frame.bits_per_sample != info.bits_per_sample {
        return Err(FlacError::UnsupportedFormat("the depth changes"));
    }
    if frame.out_of_range {
        return Err(FlacError::SampleRange);
    }
    let interleaved = left.iter().zip(right).flat_map(|(l, r)| [*l, *r]).collect();
    Ok((frame.number, frame.len, frame.byte_len, interleaved))
}

fn read_frame(bytes: &[u8], info: &StreamInfo, start: usize) -> Result<Frame, FlacError> {
    if start + 6 > bytes.len() {
        return Err(FlacError::Truncated);
    }
    if bytes[start] != 0xFF || (bytes[start + 1] & 0xFC) != 0xF8 {
        return Err(FlacError::BadSync);
    }
    let bs_code = (bytes[start + 2] >> 4) & 0x0F;
    let sr_code = bytes[start + 2] & 0x0F;
    let ch_code = (bytes[start + 3] >> 4) & 0x0F;
    let ss_code = (bytes[start + 3] >> 1) & 0x07;
    if sr_code == 15 || (bytes[start + 3] & 1) != 0 {
        return Err(FlacError::BadSync);
    }

    let mut pos = start + 4;
    let number = decode_utf8_number(bytes, &mut pos)?;

    let block_size: u32 = match bs_code {
        1 => 192,
        2..=5 => 576 << (bs_code - 2),
        6 => {
            if pos >= bytes.len() {
                return Err(FlacError::Truncated);
            }
            let v = bytes[pos] as u32 + 1;
            pos += 1;
            v
        }
        7 => {
            if pos + 2 > bytes.len() {
                return Err(FlacError::Truncated);
            }
            let v = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as u32 + 1;
            pos += 2;
            v
        }
        8..=15 => 256 << (bs_code - 8),
        _ => return Err(FlacError::BadSync),
    };

    if sr_code == 12 {
        pos += 1;
    } else if sr_code == 13 || sr_code == 14 {
        pos += 2;
    }
    if pos >= bytes.len() {
        return Err(FlacError::Truncated);
    }
    let expected_crc8 = crc8(&bytes[start..pos]);
    let actual_crc8 = bytes[pos];
    if expected_crc8 != actual_crc8 {
        return Err(FlacError::BadHeaderCrc);
    }
    pos += 1;

    let bps = match ss_code {
        0 => info.bits_per_sample,
        1 => 8,
        2 => 12,
        4 => 16,
        5 => 20,
        6 => 24,
        7 => 32,
        _ => return Err(FlacError::UnsupportedFormat("unsupported frame bit depth")),
    };
    if !(4..=32).contains(&bps) {
        return Err(FlacError::UnsupportedFormat("unsupported frame bit depth"));
    }

    let mut br = BitReader::new(bytes, pos);
    // How much deeper each channel is than the sound: the difference of two channels needs one bit more.
    let deeper: &[u8] = match ch_code {
        0x0..=0x7 => &[0; 8][..usize::from(ch_code) + 1], // each on its own
        0x8 => &[0, 1],                                   // left/side
        0x9 => &[1, 0],                                   // right/side
        0xA => &[0, 1],                                   // mid/side
        _ => &[],
    };
    if deeper.len() != usize::from(info.channels) {
        return Err(FlacError::UnsupportedFormat(
            "unsupported channel assignment",
        ));
    }
    let mut raw_channels = Vec::with_capacity(deeper.len());
    for more in deeper {
        raw_channels.push(decode_subframe(&mut br, block_size as usize, bps + more)?);
    }
    br.align_byte();
    let crc_pos = br.byte_pos();
    if crc_pos + 2 > bytes.len() {
        return Err(FlacError::Truncated);
    }
    let expected_crc16 = crc16(&bytes[start..crc_pos]);
    let actual_crc16 = u16::from_be_bytes([bytes[crc_pos], bytes[crc_pos + 1]]);
    if expected_crc16 != actual_crc16 {
        return Err(FlacError::BadFrameCrc);
    }

    if let [left, right] = &mut raw_channels[..] {
        for (l, r) in left.iter_mut().zip(right) {
            match ch_code {
                0x8 => *r = l.wrapping_sub(*r),
                0x9 => *l = l.wrapping_add(*r),
                0xA => {
                    let side = *r;
                    let mid = l.wrapping_shl(1) | (side & 1);
                    *l = mid.wrapping_add(side) >> 1;
                    *r = mid.wrapping_sub(side) >> 1;
                }
                _ => break,
            }
        }
    }
    let half = 1i64 << (bps - 1);
    let mut out_of_range = false;
    let channels: Vec<Vec<i32>> = raw_channels
        .into_iter()
        .map(|ch| {
            ch.into_iter()
                .map(|s| {
                    out_of_range |= (s < -half) | (s >= half);
                    s as i32
                })
                .collect()
        })
        .collect();
    Ok(Frame {
        number,
        by_sample: bytes[start + 1] & 1 != 0,
        len: block_size,
        byte_len: crc_pos + 2 - start,
        bits_per_sample: bps,
        out_of_range,
        channels,
    })
}

/// Build a verified frame index over the entire FLAC stream, rejecting CRC/order errors.
pub fn index_flac(bytes: &[u8]) -> Result<(StreamInfo, Vec<FrameIndexEntry>), FlacError> {
    let (info, mut pos) = parse_stream_info(bytes)?;
    let mut entries = Vec::new();
    let mut expected_frame = 0u64;
    let mut sample_offset = 0u64;

    while pos < bytes.len() {
        let (frame_number, frame_samples, byte_len, _) = decode_stereo_frame_at(bytes, &info, pos)?;
        if frame_number != expected_frame {
            return Err(FlacError::FrameOutOfOrder {
                expected: expected_frame,
                got: frame_number,
            });
        }
        entries.push(FrameIndexEntry {
            frame_number,
            sample_offset,
            frame_samples,
            byte_offset: pos,
            byte_len,
        });
        pos += byte_len;
        sample_offset += frame_samples as u64;
        expected_frame += 1;
    }
    Ok((info, entries))
}

/// Decode one indexed frame into interleaved stereo PCM samples.
pub fn decode_frame(
    bytes: &[u8],
    info: &StreamInfo,
    entry: &FrameIndexEntry,
) -> Result<Vec<i32>, FlacError> {
    let (_, _, _, pcm) = decode_stereo_frame_at(bytes, info, entry.byte_offset)?;
    Ok(pcm)
}

/// Decode an entire FLAC stream into `(StreamInfo, interleaved_stereo_samples)` in a single pass.
pub fn decode_stereo(bytes: &[u8]) -> Result<(StreamInfo, Vec<i32>), FlacError> {
    let (info, mut pos) = parse_stream_info(bytes)?;
    if info.channels != 2 {
        return Err(FlacError::UnsupportedFormat(
            "unsupported channel assignment",
        ));
    }
    // Pre-size conservatively from STREAMINFO.total_samples so crafted headers cannot OOM.
    let prealloc_frames = info.total_samples.min(4 * 1024 * 1024) as usize;
    let mut out = Vec::with_capacity(prealloc_frames.saturating_mul(2));
    let mut scratch = DecodeScratch::new();
    let half = 1i64 << (info.bits_per_sample - 1);
    let mut expected_frame = 0u64;
    let mut actual_samples = 0usize;

    while pos < bytes.len() {
        let meta = read_stereo_frame_into_scratch(bytes, &info, pos, &mut scratch)?;
        if meta.number != expected_frame {
            return Err(FlacError::FrameOutOfOrder {
                expected: expected_frame,
                got: meta.number,
            });
        }
        actual_samples = actual_samples
            .checked_add(meta.len as usize)
            .ok_or(FlacError::BadSubframe("total sample count overflow"))?;
        actual_samples
            .checked_mul(2)
            .ok_or(FlacError::BadSubframe("output sample count overflow"))?;
        // Half the depth's range higher, a sample of that depth has no bit above it.
        let mut bits = 0u64;
        let mut pair = |l: i64, r: i64| {
            bits |= (l.wrapping_add(half) | r.wrapping_add(half)) as u64;
            [l as i32, r as i32]
        };
        let coded = scratch.left.iter().zip(&scratch.right);
        match meta.ch_code {
            0x8 => out.extend(coded.flat_map(|(&l, &s)| pair(l, l.wrapping_sub(s)))),
            0x9 => out.extend(coded.flat_map(|(&s, &r)| pair(s.wrapping_add(r), r))),
            0xA => out.extend(coded.flat_map(|(&m, &side)| {
                let mid = m.wrapping_shl(1) | (side & 1);
                pair(mid.wrapping_add(side) >> 1, mid.wrapping_sub(side) >> 1)
            })),
            _ => out.extend(coded.flat_map(|(&l, &r)| pair(l, r))),
        }
        if bits >> info.bits_per_sample != 0 {
            return Err(FlacError::SampleRange);
        }
        pos += meta.byte_len;
        expected_frame += 1;
    }
    Ok((info, out))
}

/// Reads a stream frame by frame, a fraction of a second at a time: 1 to 8 channels of 4 to 32 bits, and blocks of one
/// length or of many.
///
/// Every CRC is checked, and that each frame follows the one before it.
///
/// ```
/// let interleaved: Vec<i32> = (0..2_000).collect();
/// let bytes = scriptorium_flac::encode_stereo(&interleaved, 48_000, 16, 256)?;
/// let mut reader = scriptorium_flac::Reader::new(&bytes)?;
/// let mut left = Vec::new();
/// while let Some(channels) = reader.next_frame()? {
///     left.extend(&channels[0]);
/// }
/// assert_eq!((left.len(), left[999]), (1_000, 1_998));
/// # Ok::<(), scriptorium_flac::FlacError>(())
/// ```
#[derive(Clone, Debug)]
pub struct Reader<B> {
    bytes: B,
    info: StreamInfo,
    audio_offset: usize,
    seek_table: Vec<SeekPoint>,
    at: usize,
    frames: Option<u64>,
    samples: u64,
}

impl<B: AsRef<[u8]>> Reader<B> {
    /// Reads the header (and optional `SEEKTABLE`, if valid).
    pub fn new(bytes: B) -> Result<Self, FlacError> {
        let (info, at) = any_stream_info(bytes.as_ref())?;
        if !(4..=32).contains(&info.bits_per_sample) {
            return Err(FlacError::UnsupportedFormat(
                "sample depth must be 4 to 32 bits",
            ));
        }
        let seek_table = parse_seek_table(&bytes.as_ref()[..at])
            .map(|(_, pts, _)| pts)
            .unwrap_or_default();
        Ok(Self {
            bytes,
            info,
            audio_offset: at,
            seek_table,
            at,
            frames: Some(0),
            samples: 0,
        })
    }

    /// What the header says.
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Byte offset where the first audio frame begins.
    pub fn audio_offset(&self) -> usize {
        self.audio_offset
    }

    /// Parsed `SEEKTABLE` points, if the stream carried a valid `SEEKTABLE` metadata block.
    pub fn seek_table(&self) -> &[SeekPoint] {
        &self.seek_table
    }

    /// Samples of each channel read so far.
    pub fn position(&self) -> u64 {
        self.samples
    }

    /// Repositions the reader to the nearest `SEEKTABLE` anchor at or before `target_sample`
    /// (or frame 0 if no `SEEKTABLE` point precedes `target_sample`) and returns the landed
    /// sample offset (`<= target_sample`).
    pub fn seek_to_anchor(&mut self, target_sample: u64) -> Result<u64, FlacError> {
        if self.info.total_samples > 0 && target_sample > self.info.total_samples {
            return Err(FlacError::InvalidInput("seek past total_samples"));
        }
        let idx = self
            .seek_table
            .partition_point(|sp| sp.sample_number <= target_sample);
        if idx == 0 {
            self.at = self.audio_offset;
            self.samples = 0;
            self.frames = Some(0);
            return Ok(0);
        }
        let sp = self.seek_table[idx - 1];
        let abs_byte = (self.audio_offset as u64)
            .checked_add(sp.byte_offset)
            .and_then(|o| usize::try_from(o).ok())
            .filter(|&o| o <= self.bytes.as_ref().len())
            .ok_or(FlacError::Truncated)?;
        self.at = abs_byte;
        self.samples = sp.sample_number;
        self.frames = if self.info.min_block_size > 0
            && self.info.min_block_size == self.info.max_block_size
        {
            Some(sp.sample_number / u64::from(self.info.min_block_size))
        } else {
            None
        };
        Ok(sp.sample_number)
    }

    /// The next frame's samples, a list for each channel. `None` at the end: after as many samples as the header names,
    /// or at the end of the bytes if it names none. Every sample is within the stream's depth.
    ///
    /// After an error nothing more can be read, and what came before it is good.
    pub fn next_frame(&mut self) -> Result<Option<Vec<Vec<i32>>>, FlacError> {
        let bytes = self.bytes.as_ref();
        let total = self.info.total_samples;
        if self.samples >= total && (total > 0 || self.at >= bytes.len()) {
            return Ok(None);
        }
        let mut frame = read_frame(bytes, &self.info, self.at)?;
        if frame.bits_per_sample != self.info.bits_per_sample {
            return Err(FlacError::UnsupportedFormat("the depth changes"));
        }
        if frame.by_sample {
            if frame.number != self.samples {
                return Err(FlacError::FrameOutOfOrder {
                    expected: self.samples,
                    got: frame.number,
                });
            }
        } else if let Some(expected) = self.frames
            && frame.number != expected
        {
            return Err(FlacError::FrameOutOfOrder {
                expected,
                got: frame.number,
            });
        }
        // A stream made by hand can hold samples that no depth has: as `f32` they would be thousands of times too loud.
        if frame.out_of_range {
            return Err(FlacError::SampleRange);
        }
        self.at += frame.byte_len;
        self.frames = Some(match self.frames {
            Some(f) => f + 1,
            None => frame.number + 1,
        });
        self.samples += u64::from(frame.len);
        if total > 0 && self.samples > total {
            let more = (self.samples - total) as usize;
            for channel in &mut frame.channels {
                channel.truncate(channel.len() - more);
            }
            self.samples = total;
        }
        Ok(Some(frame.channels))
    }
}

/// A whole 16-bit stream decoded once, with where each frame starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded16 {
    pub info: StreamInfo,
    /// Byte offset of the first frame: 42 when STREAMINFO is the only metadata block.
    pub audio_offset: usize,
    /// Interleaved stereo.
    pub samples: Vec<i16>,
    /// Byte offset and first sample of every frame, in stream order.
    pub frame_starts: Vec<(usize, u64)>,
}

impl Decoded16 {
    /// Whether the audio is the audio STREAMINFO describes: its length and its MD5. An all-zero MD5 (an encoder
    /// that did not write one) is a mismatch here.
    pub fn verify(&self) -> Result<(), FlacError> {
        if self.samples.len() as u64 != self.info.total_samples * 2 {
            return Err(FlacError::LengthMismatch);
        }
        if md5::of_samples(&self.samples) != self.info.md5 {
            return Err(FlacError::Md5Mismatch);
        }
        Ok(())
    }
}

/// Decodes a 16-bit stereo stream in one pass, checking every CRC. Frame numbers are not judged:
/// [`Decoded16::verify`] finds a missing, repeated or moved frame. A stream that holds more than `max_frames`
/// sample frames stops there with [`FlacError::LengthMismatch`]: a few bytes of silence can code minutes.
pub fn decode_stereo_16(bytes: &[u8], max_frames: u64) -> Result<Decoded16, FlacError> {
    let (info, audio_offset) = parse_stream_info(bytes)?;
    if info.bits_per_sample != 16 {
        return Err(FlacError::UnsupportedFormat("expected 16-bit audio"));
    }
    let prealloc = info.total_samples.min(max_frames).min(4 * 1024 * 1024) as usize;
    let mut samples = Vec::with_capacity(prealloc.saturating_mul(2));
    let mut frame_starts = Vec::new();
    let mut scratch = DecodeScratch::new();
    let mut at = audio_offset;
    while at < bytes.len() {
        frame_starts.push((at, samples.len() as u64 / 2));
        let meta = read_stereo_frame_into_scratch(bytes, &info, at, &mut scratch)?;
        if samples.len() as u64 / 2 + scratch.left.len() as u64 > max_frames {
            return Err(FlacError::LengthMismatch);
        }
        samples.reserve(scratch.left.len() * 2);
        let mut out_of_range = false;
        let mut push_pair = |l: i64, r: i64| {
            let l16 = l as i16;
            let r16 = r as i16;
            out_of_range |= i64::from(l16) != l || i64::from(r16) != r;
            samples.push(l16);
            samples.push(r16);
        };
        match meta.ch_code {
            0x8 => {
                for (&l, &s) in scratch.left.iter().zip(&scratch.right) {
                    push_pair(l, l.wrapping_sub(s));
                }
            }
            0x9 => {
                for (&s, &r) in scratch.left.iter().zip(&scratch.right) {
                    push_pair(s.wrapping_add(r), r);
                }
            }
            0xA => {
                for (&m, &side) in scratch.left.iter().zip(&scratch.right) {
                    let mid = m.wrapping_shl(1) | (side & 1);
                    push_pair(mid.wrapping_add(side) >> 1, mid.wrapping_sub(side) >> 1);
                }
            }
            _ => {
                for (&l, &r) in scratch.left.iter().zip(&scratch.right) {
                    push_pair(l, r);
                }
            }
        }
        if out_of_range {
            return Err(FlacError::SampleRange);
        }
        at += meta.byte_len;
    }
    Ok(Decoded16 {
        info,
        audio_offset,
        samples,
        frame_starts,
    })
}

#[cfg(test)]
mod tests {
    #[cfg(not(feature = "std"))]
    extern crate std;
    #[cfg(not(feature = "std"))]
    use std::format;

    use super::*;

    #[test]
    fn roundtrip_16bit_stereo_constant_and_verbatim() {
        let mut pcm = Vec::new();
        // Constant silence block + varying stereo ramp
        for _ in 0..4096 {
            pcm.push(0);
            pcm.push(0);
        }
        for i in 0..2048 {
            pcm.push((i * 13) % 32767 - 16000);
            pcm.push(-((i * 7) % 32767 - 12000));
        }
        let encoded = encode_stereo(&pcm, 48_000, 16, 4096).unwrap();
        let (info, index) = index_flac(&encoded).unwrap();
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.total_samples, 6144);
        assert_eq!(index.len(), 2);
        // Random-access second frame only
        let frame1 = decode_frame(&encoded, &info, &index[1]).unwrap();
        assert_eq!(frame1, pcm[4096 * 2..]);
        // Full decode
        let (_, decoded) = decode_stereo(&encoded).unwrap();
        assert_eq!(decoded, pcm);
    }

    #[test]
    fn roundtrip_24bit_stereo() {
        let mut pcm = Vec::new();
        for i in 0..512 {
            pcm.push((i * 10_000) - 2_500_000);
            pcm.push(3_000_000 - (i * 12_345));
        }
        let encoded = encode_stereo(&pcm, 44_100, 24, 256).unwrap();
        let (info, decoded) = decode_stereo(&encoded).unwrap();
        assert_eq!(info.bits_per_sample, 24);
        assert_eq!(info.sample_rate, 44_100);
        assert_eq!(decoded, pcm);
    }

    #[test]
    fn mutants_reject_bad_crc_and_bad_magic() {
        let pcm: Vec<i32> = (0..128).flat_map(|i| [i * 10, -i * 10]).collect();
        let mut encoded = encode_stereo(&pcm, 48_000, 16, 64).unwrap();

        let mut bad_magic = encoded.clone();
        bad_magic[0] = b'X';
        assert_eq!(index_flac(&bad_magic), Err(FlacError::BadMagic));

        let last = encoded.len() - 1;
        encoded[last] ^= 0xFF;
        assert_eq!(index_flac(&encoded), Err(FlacError::BadFrameCrc));
    }

    #[test]
    fn rejects_out_of_range_sample_for_16bit() {
        let pcm = vec![40_000i32, 0];
        assert!(matches!(
            encode_stereo(&pcm, 48_000, 16, 64),
            Err(FlacError::InvalidInput(_))
        ));
    }

    #[test]
    fn bitreader_rejects_invalid_bit_widths() {
        let mut br = BitReader::new(&[0xFF; 6], 0);
        assert!(matches!(br.read_signed(0), Err(FlacError::BadSubframe(_))));
        assert!(matches!(br.read_signed(34), Err(FlacError::BadSubframe(_))));
        assert!(matches!(br.read_bits(57), Err(FlacError::BadSubframe(_))));
        assert_eq!(br.read_signed(8).unwrap(), -1);
        assert_eq!(br.read_signed(33).unwrap(), -1);
    }

    #[test]
    fn one_pass_decode_checks_length_and_md5() {
        let pcm: Vec<i32> = (0..9000).map(|i| (i * 37) % 20_000 - 10_000).collect();
        let mut stream = encode_stereo(&pcm, 48_000, 16, 1024).unwrap();
        let mut decoded = decode_stereo_16(&stream, 4500).unwrap();
        assert_eq!(
            decoded
                .samples
                .iter()
                .map(|&s| i32::from(s))
                .collect::<Vec<_>>(),
            pcm
        );
        assert_eq!(decoded.frame_starts[1].1, 1024);
        assert_eq!(decoded.verify(), Ok(()), "the encoder's own MD5");
        stream[41] ^= 1;
        decoded = decode_stereo_16(&stream, 4500).unwrap();
        assert_eq!(decoded.verify(), Err(FlacError::Md5Mismatch));
        assert_eq!(
            decode_stereo_16(&stream, 4499),
            Err(FlacError::LengthMismatch)
        );
        let cut = decoded.frame_starts[4].0;
        assert_eq!(
            decode_stereo_16(&stream[..cut], 4500).unwrap().verify(),
            Err(FlacError::LengthMismatch)
        );
    }

    /// The sums are Python's hashlib's over the same samples as little-endian numbers of 2 and of 3 bytes.
    #[test]
    fn the_md5_counts_each_sample_with_its_own_bytes() {
        let sum = |pcm: &[i32], bits| {
            let stream = encode_stereo(pcm, 48_000, bits, 16).unwrap();
            let hex = parse_stream_info(&stream).unwrap().0.md5;
            hex.map(|byte| format!("{byte:02x}")).concat()
        };
        let pcm = [1, -2, 32_767, -32_768];
        assert_eq!(sum(&pcm, 16), "1ac15893a0a9ce98101edf2d96b64ab5");
        assert_eq!(sum(&pcm, 24), "27b53d535f8a22ca8ab186ac6d068e1c");
    }

    /// A quiet sound with loud samples in it has codes of every length, also just over what is read in one go.
    #[test]
    fn codes_of_every_length_are_read_back() {
        let sound: Vec<i32> = (0..40_000)
            .map(|at| {
                let quiet = (at * at / 7) % 9 - 4;
                if at % 23 == 0 { at / 23 % 900 } else { quiet }
            })
            .collect();
        let flac = encode_stereo(&sound, 48_000, 16, 4096).unwrap();
        let read = decode_stereo_16(&flac, u64::MAX).unwrap();
        assert!(read.samples.iter().map(|&s| i32::from(s)).eq(sound));
    }

    #[test]
    fn eight_bytes_at_a_time_give_the_same_crc_as_one() {
        let data: Vec<u8> = (0..100u32).map(|i| ((i * i * 37) >> 3) as u8).collect();
        for from in 0..9 {
            for to in from..data.len() {
                let one = data[from..to].iter().fold(0u16, |crc, &b| {
                    (0..8).fold(crc ^ u16::from(b) << 8, |crc, _| {
                        (crc << 1) ^ if crc >> 15 == 1 { 0x8005 } else { 0 }
                    })
                });
                assert_eq!(crc16(&data[from..to]), one, "{from}..{to}");
            }
        }
    }

    #[test]
    fn crc_tables_match_known_values() {
        assert_eq!(crc8(b"123456789"), 0xF4);
        assert_eq!(crc16(b"123456789"), 0xFEE8);
    }

    #[test]
    fn round_f64_matches_std_bit_for_bit_and_silent_tail_boundaries_hold() {
        let edges = [
            0.0_f64,
            -0.0,
            0.499_999_999_999_999_94,
            -0.499_999_999_999_999_94,
            0.5,
            -0.5,
            1.5,
            -1.5,
            2.5,
            -2.5,
            2047.5,
            -2047.5,
            4_503_599_627_370_495.5,
            -4_503_599_627_370_495.5,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        for x in edges {
            let got = round_f64(x);
            let want = x.round();
            if x.is_nan() {
                assert!(got.is_nan());
            } else {
                assert_eq!(got.to_bits(), want.to_bits(), "round_f64({x:e})");
            }
        }
        for i in -5_000..=5_000 {
            for num in [0, 1, 2, 3, 4] {
                let x = f64::from(i) + f64::from(num) * 0.25;
                assert_eq!(round_f64(x).to_bits(), x.round().to_bits(), "{x}");
            }
        }

        // Exact -80 dBFS boundary at every supported bit depth (48 frames).
        for (bps, silent_max, audible_min) in [
            (8u8, 0i32, 1i32),
            (12, 0, 1),
            (16, 3, 4),
            (20, 52, 53),
            (24, 838, 839),
            (32, 214_748, 214_749),
        ] {
            let mut buf = alloc::vec![0i32; 48];
            buf[23] = silent_max;
            assert!(is_silent_tail(&buf, 1, bps), "bps={bps} val={silent_max}");
            buf[23] = -silent_max;
            assert!(is_silent_tail(&buf, 1, bps), "bps={bps} val=-{silent_max}");
            buf[23] = audible_min;
            assert!(!is_silent_tail(&buf, 1, bps), "bps={bps} val={audible_min}");
            buf[23] = -audible_min;
            assert!(
                !is_silent_tail(&buf, 1, bps),
                "bps={bps} val=-{audible_min}"
            );
        }
    }
}
