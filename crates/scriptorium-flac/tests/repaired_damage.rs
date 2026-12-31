//! Damage whose checksums are right: a frame made by hand, or by another encoder. The checksums stop plain damage before
//! the decoder's inner parts see it, so here they are repaired after it. The decoder never panics, no sample is outside
//! the stream's depth, and every way to decode the same frame gives the same samples or refuses it too.

use scriptorium_flac::{
    FlacError, Reader, crc8, crc16, decode_frame, decode_frame_at, decode_stereo, decode_stereo_16,
    encode_pcm, index_flac,
};

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A stream of one frame, as its header and the frame. The header names no length, so any frame may follow it.
fn one_frame(channels: usize, bits: u8, random: &mut Random) -> (Vec<u8>, Vec<u8>) {
    let loud = (1i64 << (bits - 1)) as f64 * 0.99;
    let len = 16 + random.below(60);
    let noise = random.below(3) == 0;
    let sound: Vec<Vec<i32>> = (0..channels)
        .map(|c| {
            let at = |i: usize| (i as f64 * 0.2 + c as f64 * 0.1).sin();
            (0..len)
                .map(|i| match noise {
                    true => (random.next() as i32) >> (32 - bits),
                    false => (at(i) * loud) as i32,
                })
                .collect()
        })
        .collect();
    let sound: Vec<&[i32]> = sound.iter().map(|c| &c[..]).collect();
    let mut stream = encode_pcm(&sound, 48_000, bits, len).unwrap();
    let from = Reader::new(&stream[..]).unwrap().audio_offset();
    let frame = stream.split_off(from);
    stream[21] &= 0xf0;
    stream[22..26].fill(0);
    (stream, frame)
}

/// The length of the frame's header without its checksum. The frame's number is 0, which takes one byte.
fn header_len(frame: &[u8]) -> usize {
    let size = match frame[2] >> 4 {
        6 => 1,
        7 => 2,
        _ => 0,
    };
    let rate = match frame[2] & 15 {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    5 + size + rate
}

/// Damages `frame` and repairs its header's checksum. What follows it is noise, for a frame that has grown.
fn damage(frame: &[u8], random: &mut Random) -> Vec<u8> {
    let mut bad = frame.to_vec();
    if random.below(4) == 0 {
        bad[2] = random.next() as u8;
    }
    if random.below(4) == 0 {
        bad[3] = random.next() as u8 & 0xfe;
    }
    let header = header_len(&bad);
    let body = header + 1;
    for _ in 0..random.below(4) {
        // Most of what can go wrong is in the first bytes: the kind, the order, the precision, the shift.
        let within = if random.below(2) == 0 { 12 } else { bad.len() };
        let at = (body + random.below(within)).min(bad.len() - 1);
        bad[at] = match random.below(3) {
            0 => 0xff,
            1 => bad[at] ^ (1 << random.below(8)),
            _ => random.next() as u8,
        };
    }
    bad.extend((0..64).map(|_| random.next() as u8));
    bad[header] = crc8(&bad[..header]);
    bad
}

/// The frame as the decoder sees it when its last checksum is right, wherever the decoder finds its end.
fn repaired(head: &[u8], bad: &[u8]) -> Option<Vec<u8>> {
    let info = Reader::new(head).unwrap().info().clone();
    for end in header_len(bad) + 1..bad.len() - 2 {
        let mut frame = bad[..end].to_vec();
        frame.extend(crc16(&bad[..end]).to_be_bytes());
        match decode_frame_at(&frame, &info, 0) {
            Ok(_)
            | Err(FlacError::SampleRange | FlacError::UnsupportedFormat("the depth changes")) => {
                return Some(frame);
            }
            Err(_) => {}
        }
    }
    None
}

#[test]
fn every_way_to_decode_a_repaired_frame_agrees() {
    let rounds = std::env::var("DAMAGE_ROUNDS").map_or(60, |n| n.parse().unwrap());
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let (mut whole, mut refused) = (0, 0);
    for bits in [8u8, 12, 16, 20, 24, 32] {
        for channels in [1usize, 2, 2, 2, 3, 8] {
            let mut good = 0;
            for _ in 0..rounds {
                let (head, frame) = one_frame(channels, bits, &mut random);
                let bad = damage(&frame, &mut random);
                let Some(frame) = repaired(&head, &bad) else {
                    continue;
                };
                good += 1;
                let mut reader = Reader::new(&head[..]).unwrap();
                let info = reader.info().clone();
                assert_eq!(reader.next_frame(), Ok(None));
                let stream = [&head[..], &frame].concat();
                let told = format!("{bits} bits, {channels} channels: {frame:02x?}");

                let one = decode_frame_at(&frame, &info, 0);
                let mut reader = Reader::new(&stream[..]).unwrap();
                let read = reader.next_frame();
                match (&one, read) {
                    (Ok(one), Ok(Some(read))) => assert!(one.channels == read, "Reader, {told}"),
                    (Err(a), Err(b)) => assert_eq!(*a, b, "{told}"),
                    (a, b) => panic!("{a:?} and {b:?}, {told}"),
                }
                if let Ok(one) = &one {
                    let half = 1i64 << (bits - 1);
                    let fits = |s: &i32| (-half..half).contains(&i64::from(*s));
                    assert!(one.channels.iter().flatten().all(fits), "{told}");
                    whole += 1;
                } else {
                    refused += 1;
                }
                // The functions for stereo take the two common depths only.
                if channels != 2 || !matches!(bits, 16 | 24) {
                    continue;
                }
                let want = one.map(|f| {
                    let [left, right] = &f.channels[..] else {
                        panic!("{told}")
                    };
                    left.iter().zip(right).flat_map(|(l, r)| [*l, *r]).collect()
                });
                let stereo: Result<Vec<i32>, _> = decode_stereo(&stream).map(|(_, s)| s);
                assert!(
                    stereo == want,
                    "decode_stereo: {stereo:?}, not {want:?}, {told}"
                );
                let indexed = index_flac(&stream)
                    .and_then(|(info, index)| decode_frame(&stream, &info, &index[0]));
                assert!(
                    indexed == want,
                    "decode_frame: {indexed:?}, not {want:?}, {told}"
                );
                if bits == 16 {
                    let short = decode_stereo_16(&stream, u64::MAX)
                        .map(|d| d.samples.iter().map(|s| i32::from(*s)).collect());
                    assert!(
                        short == want,
                        "decode_stereo_16: {short:?}, not {want:?}, {told}"
                    );
                }
            }
            assert!(
                good > 0,
                "{bits} bits, {channels} channels: nothing was decoded"
            );
        }
    }
    assert!(
        whole > 0 && refused > 0,
        "{whole} decoded, {refused} refused"
    );
    println!("{whole} decoded, {refused} refused");
}

/// A frame of 16 bits in a stream of 24, and the other way round: every sample fits, and is 256 times too quiet or loud.
#[test]
fn a_frame_of_another_depth_is_refused_everywhere() {
    let quiet: Vec<i32> = (0..64).collect();
    let coded = |bits| encode_pcm(&[&quiet, &quiet], 48_000, bits, 64).unwrap();
    let (short, long) = (coded(16), coded(24));
    let at = Reader::new(&short[..]).unwrap().audio_offset();
    for (head, frame) in [(&short, &long), (&long, &short)] {
        let mixed = [&head[..at], &frame[at..]].concat();
        let refused = FlacError::UnsupportedFormat("the depth changes");
        let mut reader = Reader::new(&mixed[..]).unwrap();
        assert_eq!(reader.next_frame().unwrap_err(), refused);
        assert_eq!(decode_stereo(&mixed).unwrap_err(), refused);
        assert_eq!(index_flac(&mixed).unwrap_err(), refused);
    }
    assert!(decode_stereo(&short).is_ok() && decode_stereo(&long).is_ok());
}
