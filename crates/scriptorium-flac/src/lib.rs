//! Clean-room MIT 16/24-bit stereo FLAC encoder and frame-indexed decoder (RFC 9639).
//! Zero dependencies, `#![forbid(unsafe_code)]`, native and `wasm32-unknown-unknown` ready.
#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/crest.svg",
    html_favicon_url = "https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/favicon.svg"
)]

mod md5;

use std::fmt;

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

impl std::error::Error for FlacError {}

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

const CRC16: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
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

/// CRC-8 (polynomial 0x07, init 0x00) used in FLAC frame headers.
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, &b| CRC8[usize::from(crc ^ b)])
}

/// CRC-16 (polynomial 0x8005, init 0x0000) used in FLAC frame footers.
pub fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, &b| {
        (crc << 8) ^ CRC16[usize::from((crc >> 8) as u8 ^ b)]
    })
}

struct BitWriter {
    buf: Vec<u8>,
    cur: u8,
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

    fn write_bits(&mut self, value: u64, mut count: u8) {
        while count > 0 {
            let take = count.min(8 - self.bits);
            let shift = count - take;
            let chunk = ((value >> shift) & ((1u64 << take) - 1)) as u8;
            self.cur = if take == 8 {
                chunk
            } else {
                (self.cur << take) | chunk
            };
            self.bits += take;
            count -= take;
            if self.bits == 8 {
                self.buf.push(self.cur);
                self.cur = 0;
                self.bits = 0;
            }
        }
    }

    fn write_signed(&mut self, value: i32, bits: u8) {
        let mask = if bits == 32 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        self.write_bits((value as i64 as u64) & mask, bits);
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
            self.cur <<= 8 - self.bits;
            self.buf.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align_zero();
        self.buf
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    /// Bits read, from the start of `data`.
    at: u64,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            at: pos as u64 * 8,
        }
    }

    /// The next bits, from the top. At least 57 of them are the stream's; past its end they are 0.
    fn peek(&self) -> u64 {
        let pos = usize::try_from(self.at / 8).unwrap_or(usize::MAX);
        let rest = self.data.get(pos..).unwrap_or_default();
        let word = match rest.first_chunk::<8>() {
            Some(bytes) => u64::from_be_bytes(*bytes),
            None => {
                let mut bytes = [0; 8];
                bytes[..rest.len()].copy_from_slice(rest);
                u64::from_be_bytes(bytes)
            }
        };
        word << (self.at % 8)
    }

    fn skip(&mut self, count: u32) -> Result<(), FlacError> {
        self.at += u64::from(count);
        if self.at > self.data.len() as u64 * 8 {
            return Err(FlacError::Truncated);
        }
        Ok(())
    }

    /// At most 32 bits.
    fn read_bits(&mut self, count: u8) -> Result<u64, FlacError> {
        if count == 0 {
            return Ok(0);
        }
        if count > 32 {
            return Err(FlacError::BadSubframe("bit count exceeds 32"));
        }
        let out = self.peek() >> (64 - u32::from(count));
        self.skip(u32::from(count))?;
        Ok(out)
    }

    fn read_signed(&mut self, bits: u8) -> Result<i32, FlacError> {
        if bits == 0 || bits > 32 {
            return Err(FlacError::BadSubframe("invalid signed bit width"));
        }
        let raw = self.read_bits(bits)?;
        let shift = 64 - bits;
        Ok(((raw << shift) as i64 >> shift) as i32)
    }

    fn read_unary(&mut self) -> Result<u32, FlacError> {
        let mut zeros: u32 = 0;
        loop {
            // 57 bits are sure to be there, or the stream ends in them, which `skip` finds.
            let run = self.peek().leading_zeros().min(57);
            zeros += run;
            if run < 57 {
                self.skip(run + 1)?;
                return Ok(zeros);
            }
            self.skip(run)?;
            if zeros > 1_000_000 {
                return Err(FlacError::BadSubframe("unary runaway"));
            }
        }
    }

    fn align_byte(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }

    fn byte_pos(&self) -> usize {
        (self.at / 8) as usize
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

fn check_sample_range(sample: i32, bps: u8) -> Result<(), FlacError> {
    let min = -(1i64 << (bps - 1));
    let max = (1i64 << (bps - 1)) - 1;
    let v = sample as i64;
    if v < min || v > max {
        return Err(FlacError::InvalidInput("sample out of bit-depth range"));
    }
    Ok(())
}

#[inline]
fn fixed_predict(samples: &[i32], i: usize, order: usize) -> i64 {
    match order {
        0 => 0,
        1 => samples[i - 1] as i64,
        2 => 2 * samples[i - 1] as i64 - samples[i - 2] as i64,
        3 => 3 * samples[i - 1] as i64 - 3 * samples[i - 2] as i64 + samples[i - 3] as i64,
        4 => {
            4 * samples[i - 1] as i64 - 6 * samples[i - 2] as i64 + 4 * samples[i - 3] as i64
                - samples[i - 4] as i64
        }
        _ => unreachable!(),
    }
}

#[inline]
fn fold_residual(r: i32) -> u64 {
    if r >= 0 {
        (r as u64) << 1
    } else {
        (((-(r as i64)) - 1) as u64) << 1 | 1
    }
}

struct RicePlan {
    method: u8,
    p_order: u8,
    ks: Vec<u8>,
    total_bits: u64,
}

fn best_rice_for_slice(folded: &[u64]) -> Option<(u8, u64)> {
    if folded.is_empty() {
        return None;
    }
    let sum: u128 = folded.iter().map(|&v| v as u128).sum();
    let mean = (sum / (folded.len() as u128)) as u64;
    let base_k = if mean == 0 {
        0u8
    } else {
        (63 - mean.leading_zeros()) as u8
    };
    let start_k = base_k.saturating_sub(2);
    let end_k = base_k.saturating_add(2).min(30);

    let mut best: Option<(u8, u64)> = None;
    for k in start_k..=end_k {
        let mut bits = 0u64;
        let mut valid = true;
        for &u in folded {
            let q = u >> k;
            if q > 65_535 {
                valid = false;
                break;
            }
            bits = bits.saturating_add(q + 1 + k as u64);
        }
        if valid && best.is_none_or(|(_, b)| bits < b) {
            best = Some((k, bits));
        }
    }
    best
}

/// Choose optimal RFC 9639 partitioned Rice plan (partition order 0..=4) for `folded` residuals.
fn best_rice_for_residuals(
    folded: &[u64],
    block_size: usize,
    pred_order: usize,
) -> Option<RicePlan> {
    if folded.is_empty() {
        return None;
    }
    let mut best: Option<RicePlan> = None;
    for p_order in 0..=4u8 {
        let parts = 1usize << p_order;
        if !block_size.is_multiple_of(parts) {
            continue;
        }
        let part_size = block_size / parts;
        if part_size <= pred_order {
            continue;
        }
        let mut ks = Vec::with_capacity(parts);
        let mut max_k = 0u8;
        let mut body_bits = 0u64;
        let mut cursor = 0usize;
        let mut ok = true;
        for p in 0..parts {
            let count = if p == 0 {
                part_size - pred_order
            } else {
                part_size
            };
            let end = cursor + count;
            if end > folded.len() {
                ok = false;
                break;
            }
            if let Some((k, bits)) = best_rice_for_slice(&folded[cursor..end]) {
                ks.push(k);
                max_k = max_k.max(k);
                body_bits = body_bits.saturating_add(bits);
            } else {
                ok = false;
                break;
            }
            cursor = end;
        }
        if !ok || cursor != folded.len() {
            continue;
        }
        let method = if max_k <= 14 { 0u8 } else { 1u8 };
        let param_bits = if method == 0 { 4u64 } else { 5u64 };
        let total_bits = 2u64 + 4u64 + (parts as u64) * param_bits + body_bits;
        if best.as_ref().is_none_or(|b| total_bits < b.total_bits) {
            best = Some(RicePlan {
                method,
                p_order,
                ks,
                total_bits,
            });
        }
    }
    best
}

fn write_rice_residual(
    bw: &mut BitWriter,
    folded: &[u64],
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
    for (p, &k) in plan.ks.iter().enumerate() {
        let count = if p == 0 {
            part_size - pred_order
        } else {
            part_size
        };
        bw.write_bits(k as u64, param_bits);
        let rem_mask = if k == 0 { 0u64 } else { (1u64 << k) - 1 };
        for &u in &folded[cursor..cursor + count] {
            bw.write_unary(u >> k);
            if k > 0 {
                bw.write_bits(u & rem_mask, k);
            }
        }
        cursor += count;
    }
}

struct LpcCandidate {
    order: usize,
    qcoeffs: Vec<i32>,
    precision: u8,
    shift: u8,
    rice: RicePlan,
    total_bits: u64,
    folded: Vec<u64>,
}

/// Compute quantized RFC 9639 LPC coefficients for orders 1..=4 using Levinson-Durbin autocorrelation.
fn compute_lpc_candidate(samples: &[i32], order: usize, bps: u8) -> Option<LpcCandidate> {
    let n = samples.len();
    if n <= order + 4 || !(1..=4).contains(&order) {
        return None;
    }
    let mut r = [0.0f64; 5];
    for lag in 0..=order {
        let mut sum = 0.0f64;
        for i in lag..n {
            sum += (samples[i] as f64) * (samples[i - lag] as f64);
        }
        r[lag] = sum;
    }
    if r[0] <= 1.0 {
        return None;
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
            return None;
        }
        let k = acc / err;
        if !k.is_finite() || k.abs() >= 1.0 {
            return None;
        }
        let prev = a;
        a[m] = k;
        for j in 1..m {
            a[j] = prev[j] - k * prev[m - j];
        }
        err *= 1.0 - k * k;
    }
    let float_coeffs: Vec<f64> = a[1..=order].to_vec();

    let max_abs = float_coeffs.iter().map(|c| c.abs()).fold(0.0f64, f64::max);
    if !max_abs.is_finite() || max_abs == 0.0 {
        return None;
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
    let qcoeffs: Vec<i32> = float_coeffs
        .iter()
        .map(|&c| ((c * scale).round() as i32).clamp(min_q, max_q))
        .collect();

    let mut folded = Vec::with_capacity(n - order);
    for i in order..n {
        let mut sum: i64 = 0;
        for (j, &qc) in qcoeffs.iter().enumerate() {
            sum += (qc as i64) * (samples[i - j - 1] as i64);
        }
        let pred = sum >> shift;
        let r = (samples[i] as i64) - pred;
        if r < i32::MIN as i64 || r > i32::MAX as i64 {
            return None;
        }
        folded.push(fold_residual(r as i32));
    }
    let rice = best_rice_for_residuals(&folded, n, order)?;
    // Subframe header (8) + warmup (order*bps) + precision(4) + shift(5) + coeffs(order*precision) + residual.
    let total_bits = 8u64
        + (order as u64) * (bps as u64)
        + 4u64
        + 5u64
        + (order as u64) * (precision as u64)
        + rice.total_bits;
    Some(LpcCandidate {
        order,
        qcoeffs,
        precision,
        shift,
        rice,
        total_bits,
        folded,
    })
}

fn write_subframe(bw: &mut BitWriter, samples: &[i32], bps: u8) {
    let first = samples[0];
    if samples.iter().all(|&s| s == first) {
        // CONSTANT subframe: type 000000, wasted 0
        bw.write_bits(0x00, 8);
        bw.write_signed(first, bps);
        return;
    }

    let verbatim_bits = 8u64 + (samples.len() as u64) * (bps as u64);
    let mut best_fixed: Option<(usize, RicePlan, u64, Vec<u64>)> = None;
    let max_order = 4usize.min(samples.len().saturating_sub(1));

    for order in 0..=max_order {
        let mut folded = Vec::with_capacity(samples.len() - order);
        let mut fits_i32 = true;
        for i in order..samples.len() {
            let r = samples[i] as i64 - fixed_predict(samples, i, order);
            if r < i32::MIN as i64 || r > i32::MAX as i64 {
                fits_i32 = false;
                break;
            }
            folded.push(fold_residual(r as i32));
        }
        if !fits_i32 {
            continue;
        }
        if let Some(rice) = best_rice_for_residuals(&folded, samples.len(), order) {
            let total_bits = 8u64 + (order as u64) * (bps as u64) + rice.total_bits;
            if total_bits < verbatim_bits && best_fixed.as_ref().is_none_or(|b| total_bits < b.2) {
                best_fixed = Some((order, rice, total_bits, folded));
            }
        }
    }

    let mut best_lpc: Option<LpcCandidate> = None;
    for order in 1..=4usize {
        if let Some(cand) = compute_lpc_candidate(samples, order, bps)
            && cand.total_bits < verbatim_bits
            && best_lpc
                .as_ref()
                .is_none_or(|b| cand.total_bits < b.total_bits)
        {
            best_lpc = Some(cand);
        }
    }

    let fixed_cost = best_fixed.as_ref().map_or(u64::MAX, |b| b.2);
    let lpc_cost = best_lpc.as_ref().map_or(u64::MAX, |b| b.total_bits);

    if let Some(lpc) = best_lpc
        && lpc_cost < fixed_cost
    {
        // LPC subframe: type 100000 | (order - 1), wasted 0
        let stype = (32 + lpc.order - 1) as u64;
        bw.write_bits(stype << 1, 8);
        for &s in &samples[..lpc.order] {
            bw.write_signed(s, bps);
        }
        bw.write_bits((lpc.precision - 1) as u64, 4);
        bw.write_signed(lpc.shift as i32, 5);
        for &c in &lpc.qcoeffs {
            bw.write_signed(c, lpc.precision);
        }
        write_rice_residual(bw, &lpc.folded, samples.len(), lpc.order, &lpc.rice);
    } else if let Some((order, rice, _, folded)) = best_fixed {
        // FIXED subframe: type 001xxx (8..=12), wasted 0
        let stype = (8 + order) as u64;
        bw.write_bits(stype << 1, 8);
        for &s in &samples[..order] {
            bw.write_signed(s, bps);
        }
        write_rice_residual(bw, &folded, samples.len(), order, &rice);
    } else {
        // VERBATIM subframe: type 000001, wasted 0
        bw.write_bits(0x02, 8);
        for &s in samples {
            bw.write_signed(s, bps);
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
    let full_scale = match bits_per_sample {
        16 => 32_768.0_f64,
        24 => 8_388_608.0_f64,
        _ => return false,
    };
    let max_abs = interleaved
        .iter()
        .map(|s| s.unsigned_abs() as f64)
        .fold(0.0_f64, f64::max);
    if max_abs == 0.0 {
        return true;
    }
    let db = 20.0 * (max_abs / full_scale).log10();
    db < -80.0
}

/// Encode interleaved 16-bit or 24-bit signed stereo PCM samples into an RFC 9639 FLAC stream, with their MD5.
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
    for &s in interleaved {
        check_sample_range(s, bits_per_sample)?;
    }

    let total_samples = (interleaved.len() / 2) as u64;
    let mut frames_bytes: Vec<u8> = Vec::new();
    let mut min_frame: u32 = u32::MAX;
    let mut max_frame: u32 = 0;

    let mut frame_idx: u64 = 0;
    let mut sample_pos: usize = 0;
    let total = interleaved.len() / 2;

    let mut left = Vec::with_capacity(block_size);
    let mut right = Vec::with_capacity(block_size);
    let mut mid = Vec::with_capacity(block_size);
    let mut side = Vec::with_capacity(block_size);

    while sample_pos < total {
        let count = (total - sample_pos).min(block_size);
        left.clear();
        right.clear();
        mid.clear();
        side.clear();
        for i in 0..count {
            let base = (sample_pos + i) * 2;
            let l = interleaved[base];
            let r = interleaved[base + 1];
            left.push(l);
            right.push(r);
            // RFC 9639 mid-side stereo: mid is bps bits, side is bps + 1 bits.
            mid.push(((l as i64 + r as i64) >> 1) as i32);
            side.push((l as i64 - r as i64) as i32);
        }

        // Encode both independent L/R (ch=0x1) and mid/side (ch=0xA); pick strictly smaller per frame.
        let mut bw_lr = BitWriter::new();
        write_subframe(&mut bw_lr, &left, bits_per_sample);
        write_subframe(&mut bw_lr, &right, bits_per_sample);
        let payload_lr = bw_lr.finish();

        let mut bw_ms = BitWriter::new();
        write_subframe(&mut bw_ms, &mid, bits_per_sample);
        write_subframe(&mut bw_ms, &side, bits_per_sample + 1);
        let payload_ms = bw_ms.finish();

        let (ch_byte, chosen_payload) = if payload_ms.len() < payload_lr.len() {
            (0xA0u8, payload_ms) // mid/side (0b1010)
        } else {
            (0x10u8, payload_lr) // independent stereo (0b0001)
        };

        let mut header = Vec::with_capacity(16);
        // Sync 0x3FFE, reserved 0, fixed blocking 0 -> 0xFF 0xF8
        header.push(0xFF);
        header.push(0xF8);
        // Block size code: 0b0111 = 16-bit (n-1); sample rate code: 0b0000 = from STREAMINFO
        header.push(0x70);
        // Channel assignment: 0b0001 (independent) or 0b1010 (mid/side); sample size from STREAMINFO
        header.push(ch_byte);
        encode_utf8_number(frame_idx, &mut header);
        let bs_minus_1 = (count - 1) as u16;
        header.push((bs_minus_1 >> 8) as u8);
        header.push((bs_minus_1 & 0xFF) as u8);
        let h_crc = crc8(&header);
        header.push(h_crc);

        let mut frame = Vec::with_capacity(header.len() + chosen_payload.len() + 2);
        frame.extend_from_slice(&header);
        frame.extend_from_slice(&chosen_payload);
        let f_crc = crc16(&frame);
        frame.push((f_crc >> 8) as u8);
        frame.push((f_crc & 0xFF) as u8);

        let flen = frame.len() as u32;
        if flen < min_frame {
            min_frame = flen;
        }
        if flen > max_frame {
            max_frame = flen;
        }
        frames_bytes.extend_from_slice(&frame);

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
    out: &mut Vec<i32>,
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
            let bits = br.read_bits(5)? as u8;
            for _ in 0..count {
                let r = if bits == 0 { 0 } else { br.read_signed(bits)? };
                out.push(r);
            }
        } else {
            let k = param as u8;
            for _ in 0..count {
                let q = br.read_unary()?;
                let rem = if k == 0 { 0 } else { br.read_bits(k)? as u32 };
                let shifted_q = q
                    .checked_shl(k as u32)
                    .ok_or(FlacError::BadSubframe("rice quotient shift overflow"))?;
                let folded = shifted_q | rem;
                let val = if folded & 1 == 0 {
                    (folded >> 1) as i32
                } else {
                    -((folded >> 1) as i32) - 1
                };
                out.push(val);
            }
        }
    }
    Ok(())
}

fn decode_subframe(
    br: &mut BitReader<'_>,
    block_size: usize,
    bps: u8,
) -> Result<Vec<i32>, FlacError> {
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
    let eff_bps = bps - wasted as u8;

    let mut samples = Vec::with_capacity(block_size);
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
        decode_rice_residual(br, block_size, &mut samples)?;
        for i in order..block_size {
            let pred: i64 = match order {
                0 => 0,
                1 => samples[i - 1] as i64,
                2 => 2 * samples[i - 1] as i64 - samples[i - 2] as i64,
                3 => 3 * samples[i - 1] as i64 - 3 * samples[i - 2] as i64 + samples[i - 3] as i64,
                4 => {
                    4 * samples[i - 1] as i64 - 6 * samples[i - 2] as i64
                        + 4 * samples[i - 3] as i64
                        - samples[i - 4] as i64
                }
                _ => unreachable!(),
            };
            samples[i] = (samples[i] as i64 + pred) as i32;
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
        let prec_raw = br.read_bits(4)? as u8;
        if prec_raw == 15 {
            return Err(FlacError::BadSubframe("invalid lpc precision 15"));
        }
        let prec = prec_raw + 1;
        let shift = br.read_signed(5)?;
        if shift < 0 {
            return Err(FlacError::BadSubframe("negative lpc shift unsupported"));
        }
        let mut coeffs = Vec::with_capacity(order);
        for _ in 0..order {
            coeffs.push(br.read_signed(prec)?);
        }
        decode_rice_residual(br, block_size, &mut samples)?;
        for i in order..block_size {
            let mut sum: i64 = 0;
            for (j, &c) in coeffs.iter().enumerate() {
                sum += (c as i64) * (samples[i - j - 1] as i64);
            }
            samples[i] = (samples[i] as i64 + (sum >> shift)) as i32;
        }
    } else {
        return Err(FlacError::BadSubframe("unsupported subframe type"));
    }

    if wasted > 0 {
        for s in &mut samples {
            *s <<= wasted;
        }
    }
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
    channels: Vec<Vec<i32>>,
}

/// A stereo frame as `(number, samples, bytes, interleaved)`.
fn decode_frame_at(
    bytes: &[u8],
    info: &StreamInfo,
    start: usize,
) -> Result<(u64, u32, usize, Vec<i32>), FlacError> {
    let frame = read_frame(bytes, info, start)?;
    let [left, right] = &frame.channels[..] else {
        return Err(FlacError::UnsupportedFormat(
            "unsupported channel assignment",
        ));
    };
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
    if (bytes[start + 3] & 1) != 0 {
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
        _ => return Err(FlacError::UnsupportedFormat("unsupported frame bit depth")),
    };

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
    let mut channels = Vec::with_capacity(deeper.len());
    for more in deeper {
        channels.push(decode_subframe(&mut br, block_size as usize, bps + more)?);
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

    if let [left, right] = &mut channels[..] {
        for (l, r) in left.iter_mut().zip(right) {
            match ch_code {
                0x8 => *r = l.wrapping_sub(*r),
                0x9 => *l = l.wrapping_add(*r),
                0xA => {
                    let side = *r;
                    let mid = (*l << 1) | (side & 1);
                    *l = mid.wrapping_add(side) >> 1;
                    *r = mid.wrapping_sub(side) >> 1;
                }
                _ => break,
            }
        }
    }
    Ok(Frame {
        number,
        by_sample: bytes[start + 1] & 1 != 0,
        len: block_size,
        byte_len: crc_pos + 2 - start,
        bits_per_sample: bps,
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
        let (frame_number, frame_samples, byte_len, _) = decode_frame_at(bytes, &info, pos)?;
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
    let (_, _, _, pcm) = decode_frame_at(bytes, info, entry.byte_offset)?;
    Ok(pcm)
}

/// Decode an entire FLAC stream into `(StreamInfo, interleaved_stereo_samples)`.
pub fn decode_stereo(bytes: &[u8]) -> Result<(StreamInfo, Vec<i32>), FlacError> {
    let (info, index) = index_flac(bytes)?;
    // Preallocate from the verified frame index instead of untrusted STREAMINFO.total_samples
    // to prevent OOM aborts on corrupted headers.
    let actual_samples = index
        .iter()
        .try_fold(0usize, |acc, e| acc.checked_add(e.frame_samples as usize))
        .ok_or(FlacError::BadSubframe("total sample count overflow"))?;
    let cap = actual_samples
        .checked_mul(2)
        .ok_or(FlacError::BadSubframe("output sample count overflow"))?;
    let mut out = Vec::with_capacity(cap);
    for entry in &index {
        out.extend_from_slice(&decode_frame(bytes, &info, entry)?);
    }
    Ok((info, out))
}

/// Reads a stream frame by frame, a fraction of a second at a time: 1 to 8 channels of 4 to 24 bits, and blocks of one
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
    at: usize,
    frames: u64,
    samples: u64,
}

impl<B: AsRef<[u8]>> Reader<B> {
    /// Reads the header.
    pub fn new(bytes: B) -> Result<Self, FlacError> {
        let (info, at) = any_stream_info(bytes.as_ref())?;
        if !(4..=24).contains(&info.bits_per_sample) {
            return Err(FlacError::UnsupportedFormat(
                "more than 24 bits a sample are not supported",
            ));
        }
        Ok(Self {
            bytes,
            info,
            at,
            frames: 0,
            samples: 0,
        })
    }

    /// What the header says.
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Samples of each channel read so far.
    pub fn position(&self) -> u64 {
        self.samples
    }

    /// The next frame's samples, a list for each channel. `None` at the end: after as many samples as the header names,
    /// or at the end of the bytes if it names none.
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
        let expected = if frame.by_sample {
            self.samples
        } else {
            self.frames
        };
        if frame.number != expected {
            return Err(FlacError::FrameOutOfOrder {
                expected,
                got: frame.number,
            });
        }
        self.at += frame.byte_len;
        self.frames += 1;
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
    let mut samples = Vec::new();
    let mut frame_starts = Vec::new();
    let mut at = audio_offset;
    while at < bytes.len() {
        frame_starts.push((at, samples.len() as u64 / 2));
        let (_, _, len, pcm) = decode_frame_at(bytes, &info, at)?;
        if (samples.len() + pcm.len()) as u64 / 2 > max_frames {
            return Err(FlacError::LengthMismatch);
        }
        samples.reserve(pcm.len());
        for value in pcm {
            samples.push(i16::try_from(value).map_err(|_| FlacError::SampleRange)?);
        }
        at += len;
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
        let mut br = BitReader::new(&[0xFF, 0x00, 0xAA, 0x55], 0);
        assert!(matches!(br.read_signed(0), Err(FlacError::BadSubframe(_))));
        assert!(matches!(br.read_signed(33), Err(FlacError::BadSubframe(_))));
        assert!(matches!(br.read_bits(65), Err(FlacError::BadSubframe(_))));
        assert_eq!(br.read_signed(8).unwrap(), -1);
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

    #[test]
    fn crc_tables_match_known_values() {
        assert_eq!(crc8(b"123456789"), 0xF4);
        assert_eq!(crc16(b"123456789"), 0xFEE8);
    }
}
