//! Hardware sampler, game loop, cue-point, and Broadcast Wave Format (`bext`) metadata parsing.

use crate::{
    Chunk, Container, DecodeError, Endian, FIRST_CHUNK, MAX_CHUNKS, Source, Walker, container_end,
    read_ds64, take, u16_at, u32_at,
};
use alloc::{string::String, vec, vec::Vec};

/// Maximum number of loop points or cue points accepted in a single metadata chunk.
const MAX_ITEMS: usize = 65_536;

/// Sampler, cue-point, and broadcast metadata extracted from a WAV or AIFF container.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioMetadata {
    /// Hardware or game sampler root note and loop points (`smpl` in WAV, `INST` + `MARK` in AIFF).
    pub sampler: Option<SamplerInfo>,
    /// Cue or marker points (`cue ` + `LIST`/`adtl` `labl` in WAV, `MARK` in AIFF).
    pub cues: Vec<CuePoint>,
    /// Broadcast Wave Format metadata (`bext` in WAV, RF64, or BW64).
    pub broadcast: Option<BroadcastInfo>,
}

/// Hardware or software sampler pitch and loop metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SamplerInfo {
    /// MIDI root note (`0..=127`, where `60` is Middle C).
    pub midi_unity_note: u8,
    /// Fine pitch tuning upward from `midi_unity_note`, as a `u32` fraction of a semitone (`0x8000_0000` = +50 cents).
    pub midi_pitch_fraction: u32,
    /// SMPTE timecode format (`0`, `24`, `25`, `29`, `30`).
    pub smpte_format: u32,
    /// SMPTE timecode offset.
    pub smpte_offset: u32,
    /// Loop regions defined for this sample.
    pub loops: Vec<SampleLoop>,
}

/// Playback direction of a sampler loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopKind {
    /// Plays start to end, then jumps back to start (WAV `0`, AIFF `1`).
    Forward,
    /// Plays forward then backward (WAV `1`, AIFF `2`).
    PingPong,
    /// Plays end to start in reverse (WAV `2`).
    Backward,
    /// Vendor-specific loop type code.
    Other(u32),
}

/// One loop region inside [`SamplerInfo`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SampleLoop {
    /// Cue or loop identifier.
    pub id: u32,
    /// Playback direction of the loop.
    pub kind: LoopKind,
    /// First sample frame of the loop (0-based).
    pub start_frame: u64,
    /// End sample frame of the loop as stored in the container.
    pub end_frame: u64,
    /// Sub-sample fraction (`0..=u32::MAX`).
    pub fraction: u32,
    /// Number of times to play the loop (`0` means infinite sustain).
    pub play_count: u32,
}

/// A cue or marker point at a sample frame offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuePoint {
    /// Unique cue or marker identifier.
    pub id: u32,
    /// Sample frame offset (0-based).
    pub frame: u64,
    /// Human-readable label attached to this cue point, if present.
    pub label: Option<String>,
}

/// Broadcast Wave Format (`bext`, EBU Tech 3285) metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BroadcastInfo {
    /// Free-text description (up to 256 bytes, NUL-trimmed).
    pub description: String,
    /// Name of the originator or authoring program (up to 32 bytes).
    pub originator: String,
    /// Unique originator reference (up to 32 bytes).
    pub originator_reference: String,
    /// Origination date (`YYYY-MM-DD`, up to 10 bytes).
    pub origination_date: String,
    /// Origination time (`HH:MM:SS`, up to 8 bytes).
    pub origination_time: String,
    /// Sample count since midnight (`TimeReferenceLow | (TimeReferenceHigh << 32)`).
    pub time_reference_samples: u64,
    /// BWF version number.
    pub version: u16,
}

/// Walks all chunks of a RIFF/RF64/BW64 WAVE or FORM/AIFF/AIFC container (including trailing
/// chunks after `data` or `SSND`) to extract sampler loops, cue points, and broadcast metadata.
pub fn parse_metadata(source: &mut impl Source) -> Result<AudioMetadata, DecodeError> {
    if source.len() < FIRST_CHUNK {
        return Err(DecodeError::NotAudio);
    }
    let mut head = [0u8; 12];
    source.read_exact_at(0, &mut head)?;
    let magic: [u8; 4] = take(&head, 0);
    let kind: [u8; 4] = take(&head, 8);
    match (&magic, &kind) {
        (b"RIFF", b"WAVE") => {
            let size = u64::from(u32_at(&head, 4, Endian::Little));
            parse_wav_metadata(source, size, None)
        }
        (b"RF64" | b"BW64", b"WAVE") => {
            let (riff_size, data_size) = read_ds64(source)?;
            parse_wav_metadata(source, riff_size, Some(data_size))
        }
        (b"FORM", b"AIFF") => {
            parse_aiff_metadata(source, Container::Aiff, u32_at(&head, 4, Endian::Big))
        }
        (b"FORM", b"AIFC") => {
            parse_aiff_metadata(source, Container::Aifc, u32_at(&head, 4, Endian::Big))
        }
        _ => Err(DecodeError::NotAudio),
    }
}

fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_wav_metadata(
    src: &mut impl Source,
    declared: u64,
    long_data: Option<u64>,
) -> Result<AudioMetadata, DecodeError> {
    let (end, _) = container_end(declared, src.len());
    let mut walker = Walker::new(end, Endian::Little, long_data);
    let mut meta = AudioMetadata::default();
    let mut labels: Vec<(u32, String)> = Vec::new();

    while let Some(chunk) = walker.step(src)? {
        match &chunk.id {
            b"smpl" => {
                meta.sampler = Some(read_smpl(src, &chunk, end)?);
            }
            b"cue " => {
                meta.cues = read_cue(src, &chunk, end)?;
            }
            b"LIST" => {
                read_list_adtl(src, &chunk, end, &mut labels)?;
            }
            b"bext" => {
                meta.broadcast = Some(read_bext(src, &chunk, end)?);
            }
            _ => {}
        }
    }

    if !labels.is_empty() {
        for cue in &mut meta.cues {
            if cue.label.is_none()
                && let Some((_, text)) = labels.iter().find(|(id, _)| *id == cue.id)
            {
                cue.label = Some(text.clone());
            }
        }
    }

    Ok(meta)
}

fn read_smpl(src: &mut impl Source, chunk: &Chunk, end: u64) -> Result<SamplerInfo, DecodeError> {
    const LE: Endian = Endian::Little;
    if chunk.size < 36 {
        return Err(chunk.bad("smpl is shorter than 36 bytes"));
    }
    let mut head = [0u8; 36];
    chunk.read_start(src, end, &mut head)?;

    let unity_raw = u32_at(&head, 12, LE);
    let midi_unity_note = unity_raw.min(255) as u8;
    let midi_pitch_fraction = u32_at(&head, 16, LE);
    let smpte_format = u32_at(&head, 20, LE);
    let smpte_offset = u32_at(&head, 24, LE);
    let loop_count = u32_at(&head, 28, LE);

    let needed = 36u64
        .checked_add(u64::from(loop_count).saturating_mul(24))
        .ok_or_else(|| chunk.bad("smpl loop count overflows"))?;
    if needed > chunk.size {
        return Err(chunk.bad("smpl loop count exceeds chunk size"));
    }
    let count = usize::try_from(loop_count)
        .ok()
        .filter(|&n| n <= MAX_ITEMS)
        .ok_or_else(|| chunk.bad("too many sample loops"))?;
    let loops_end = chunk
        .body
        .checked_add(needed)
        .ok_or_else(|| chunk.bad("smpl offset overflows"))?;
    if loops_end > end {
        return Err(DecodeError::UnexpectedEof {
            offset: end.max(chunk.body),
        });
    }

    let mut loops = Vec::with_capacity(count);
    let mut rec = [0u8; 24];
    for i in 0..count {
        let offset = chunk.body + 36 + (i as u64) * 24;
        src.read_exact_at(offset, &mut rec)?;
        let id = u32_at(&rec, 0, LE);
        let kind = match u32_at(&rec, 4, LE) {
            0 => LoopKind::Forward,
            1 => LoopKind::PingPong,
            2 => LoopKind::Backward,
            other => LoopKind::Other(other),
        };
        let start_frame = u64::from(u32_at(&rec, 8, LE));
        let end_frame = u64::from(u32_at(&rec, 12, LE));
        let fraction = u32_at(&rec, 16, LE);
        let play_count = u32_at(&rec, 20, LE);
        loops.push(SampleLoop {
            id,
            kind,
            start_frame,
            end_frame,
            fraction,
            play_count,
        });
    }

    Ok(SamplerInfo {
        midi_unity_note,
        midi_pitch_fraction,
        smpte_format,
        smpte_offset,
        loops,
    })
}

fn read_cue(src: &mut impl Source, chunk: &Chunk, end: u64) -> Result<Vec<CuePoint>, DecodeError> {
    const LE: Endian = Endian::Little;
    if chunk.size < 4 {
        return Err(chunk.bad("cue is shorter than 4 bytes"));
    }
    let mut head = [0u8; 4];
    chunk.read_start(src, end, &mut head)?;
    let count_raw = u32_at(&head, 0, LE);
    let needed = 4u64
        .checked_add(u64::from(count_raw).saturating_mul(24))
        .ok_or_else(|| chunk.bad("cue count overflows"))?;
    if needed > chunk.size {
        return Err(chunk.bad("cue count exceeds chunk size"));
    }
    let count = usize::try_from(count_raw)
        .ok()
        .filter(|&n| n <= MAX_ITEMS)
        .ok_or_else(|| chunk.bad("too many cue points"))?;
    let cues_end = chunk
        .body
        .checked_add(needed)
        .ok_or_else(|| chunk.bad("cue offset overflows"))?;
    if cues_end > end {
        return Err(DecodeError::UnexpectedEof {
            offset: end.max(chunk.body),
        });
    }

    let mut cues = Vec::with_capacity(count);
    let mut rec = [0u8; 24];
    for i in 0..count {
        let offset = chunk.body + 4 + (i as u64) * 24;
        src.read_exact_at(offset, &mut rec)?;
        let id = u32_at(&rec, 0, LE);
        let frame = u64::from(u32_at(&rec, 20, LE));
        cues.push(CuePoint {
            id,
            frame,
            label: None,
        });
    }
    Ok(cues)
}

fn read_list_adtl(
    src: &mut impl Source,
    chunk: &Chunk,
    end: u64,
    labels: &mut Vec<(u32, String)>,
) -> Result<(), DecodeError> {
    const LE: Endian = Endian::Little;
    if chunk.size < 4 {
        return Ok(());
    }
    let list_end = chunk.body.saturating_add(chunk.size).min(end);
    if list_end.saturating_sub(chunk.body) < 4 {
        return Err(DecodeError::UnexpectedEof { offset: chunk.body });
    }
    let mut kind = [0u8; 4];
    src.read_exact_at(chunk.body, &mut kind)?;
    if &kind != b"adtl" {
        return Ok(());
    }

    let mut pos = chunk.body + 4;
    let mut subchunks = 0usize;
    while let Some(sub_body) = pos.checked_add(8) {
        if sub_body > list_end {
            break;
        }
        if subchunks == MAX_CHUNKS {
            return Err(DecodeError::TooManyChunks);
        }
        subchunks += 1;

        let mut head = [0u8; 8];
        src.read_exact_at(pos, &mut head)?;
        let sub_id: [u8; 4] = take(&head, 0);
        let sub_size = u64::from(u32_at(&head, 4, LE));
        if &sub_id == b"labl" && sub_size >= 4 {
            let sub_end = sub_body
                .checked_add(sub_size)
                .ok_or_else(|| chunk.bad("labl size overflows"))?;
            if sub_end > list_end {
                return Err(DecodeError::UnexpectedEof { offset: sub_body });
            }
            let mut id_bytes = [0u8; 4];
            src.read_exact_at(sub_body, &mut id_bytes)?;
            let cue_id = u32::from_le_bytes(id_bytes);
            let text_len = usize::try_from(sub_size - 4)
                .ok()
                .filter(|&n| n <= 65_536)
                .ok_or_else(|| chunk.bad("labl text is too long"))?;
            let mut buf = vec![0u8; text_len];
            src.read_exact_at(sub_body + 4, &mut buf)?;
            let text = c_string(&buf);
            if !text.is_empty() && !labels.iter().any(|(id, _)| *id == cue_id) {
                labels.push((cue_id, text));
            }
        }
        pos = sub_body
            .checked_add(sub_size)
            .and_then(|at| at.checked_add(sub_size & 1))
            .unwrap_or(u64::MAX);
    }
    Ok(())
}

fn read_bext(src: &mut impl Source, chunk: &Chunk, end: u64) -> Result<BroadcastInfo, DecodeError> {
    const LE: Endian = Endian::Little;
    if chunk.size < 348 {
        return Err(chunk.bad("bext is shorter than 348 bytes"));
    }
    let mut raw = [0u8; 348];
    chunk.read_start(src, end, &mut raw)?;

    let description = c_string(&raw[0..256]);
    let originator = c_string(&raw[256..288]);
    let originator_reference = c_string(&raw[288..320]);
    let origination_date = c_string(&raw[320..330]);
    let origination_time = c_string(&raw[330..338]);
    let time_reference_samples = u64::from_le_bytes(take(&raw, 338));
    let version = u16_at(&raw, 346, LE);

    Ok(BroadcastInfo {
        description,
        originator,
        originator_reference,
        origination_date,
        origination_time,
        time_reference_samples,
        version,
    })
}

struct RawAiffInst {
    base_note: u8,
    detune: i8,
    sustain: (u16, u16, u16),
    release: (u16, u16, u16),
}

fn parse_aiff_metadata(
    src: &mut impl Source,
    _container: Container,
    declared: u32,
) -> Result<AudioMetadata, DecodeError> {
    let (end, _) = container_end(u64::from(declared), src.len());
    let mut walker = Walker::new(end, Endian::Big, None);
    let mut meta = AudioMetadata::default();
    let mut inst: Option<RawAiffInst> = None;

    while let Some(chunk) = walker.step(src)? {
        match &chunk.id {
            b"MARK" => {
                meta.cues = read_mark(src, &chunk, end)?;
            }
            b"INST" => {
                inst = Some(read_inst(src, &chunk, end)?);
            }
            _ => {}
        }
    }

    if let Some(inst) = inst {
        let (midi_unity_note, midi_pitch_fraction) = aiff_pitch(inst.base_note, inst.detune);
        let mut loops = Vec::new();
        for (idx, (mode, begin_id, end_id)) in [inst.sustain, inst.release].into_iter().enumerate()
        {
            if mode == 0 {
                continue;
            }
            let kind = match mode {
                1 => LoopKind::Forward,
                2 => LoopKind::PingPong,
                other => LoopKind::Other(u32::from(other)),
            };
            let begin = meta.cues.iter().find(|c| c.id == u32::from(begin_id));
            let finish = meta.cues.iter().find(|c| c.id == u32::from(end_id));
            if let (Some(b), Some(e)) = (begin, finish) {
                loops.push(SampleLoop {
                    id: idx as u32,
                    kind,
                    start_frame: b.frame,
                    end_frame: e.frame,
                    fraction: 0,
                    play_count: 0,
                });
            }
        }
        meta.sampler = Some(SamplerInfo {
            midi_unity_note,
            midi_pitch_fraction,
            smpte_format: 0,
            smpte_offset: 0,
            loops,
        });
    }

    Ok(meta)
}

fn aiff_pitch(base_note: u8, detune: i8) -> (u8, u32) {
    if detune == 0 {
        return (base_note, 0);
    }
    if detune > 0 {
        let cents = (detune as u64).min(100);
        let frac = (((cents << 32) + 50) / 100).min(u64::from(u32::MAX)) as u32;
        (base_note, frac)
    } else if base_note > 0 {
        let down = (-i32::from(detune)).min(100);
        if down == 100 {
            (base_note - 1, 0)
        } else {
            let cents_up = (100 - down) as u64;
            let frac = (((cents_up << 32) + 50) / 100) as u32;
            (base_note - 1, frac)
        }
    } else {
        (0, 0)
    }
}

fn read_mark(src: &mut impl Source, chunk: &Chunk, end: u64) -> Result<Vec<CuePoint>, DecodeError> {
    const BE: Endian = Endian::Big;
    if chunk.size < 2 {
        return Err(chunk.bad("MARK is shorter than 2 bytes"));
    }
    let chunk_end = chunk
        .body
        .checked_add(chunk.size)
        .ok_or_else(|| chunk.bad("MARK offset overflows"))?;
    if chunk_end > end {
        return Err(DecodeError::UnexpectedEof {
            offset: end.max(chunk.body),
        });
    }

    let mut head = [0u8; 2];
    src.read_exact_at(chunk.body, &mut head)?;
    let count = usize::from(u16_at(&head, 0, BE));
    // Each marker is at least 8 bytes (2-byte id + 4-byte position + 2-byte even-padded pstring).
    if (count as u64) * 8 > chunk.size - 2 {
        return Err(chunk.bad("MARK marker count exceeds chunk size"));
    }

    let mut cues = Vec::with_capacity(count);
    let mut pos = chunk.body + 2;
    let mut fixed_part = [0u8; 7];
    let mut name_buf = [0u8; 255];

    for _ in 0..count {
        if pos.checked_add(7).is_none_or(|p| p > chunk_end) {
            return Err(chunk.bad("MARK truncated inside marker"));
        }
        src.read_exact_at(pos, &mut fixed_part)?;
        let id = u32::from(u16_at(&fixed_part, 0, BE));
        let frame = u64::from(u32_at(&fixed_part, 2, BE));
        let name_len = usize::from(fixed_part[6]);
        let pstring_bytes = (1 + name_len) + ((1 + name_len) & 1);
        let next_pos = pos
            .checked_add(6 + pstring_bytes as u64)
            .ok_or_else(|| chunk.bad("MARK marker overflows"))?;
        if next_pos > chunk_end {
            return Err(chunk.bad("MARK marker name exceeds chunk size"));
        }
        let label = if name_len > 0 {
            src.read_exact_at(pos + 7, &mut name_buf[..name_len])?;
            let text = c_string(&name_buf[..name_len]);
            (!text.is_empty()).then_some(text)
        } else {
            None
        };
        cues.push(CuePoint { id, frame, label });
        pos = next_pos;
    }

    Ok(cues)
}

fn read_inst(src: &mut impl Source, chunk: &Chunk, end: u64) -> Result<RawAiffInst, DecodeError> {
    const BE: Endian = Endian::Big;
    if chunk.size < 20 {
        return Err(chunk.bad("INST is shorter than 20 bytes"));
    }
    let mut raw = [0u8; 20];
    chunk.read_start(src, end, &mut raw)?;
    Ok(RawAiffInst {
        base_note: raw[0],
        detune: raw[1] as i8,
        sustain: (
            u16_at(&raw, 8, BE),
            u16_at(&raw, 10, BE),
            u16_at(&raw, 12, BE),
        ),
        release: (
            u16_at(&raw, 14, BE),
            u16_at(&raw, 16, BE),
            u16_at(&raw, 18, BE),
        ),
    })
}
