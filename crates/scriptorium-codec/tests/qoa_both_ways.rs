//! A QOA file read whole and the same file read frame by frame, as a stream does: both give the same samples, or both
//! refuse it. Also when it is damaged: QOA has no checksum that would notice.

use scriptorium_codec::qoa::{QOA_FRAME_LEN, decode_frame, decode_qoa, encode_qoa, parse_header};

fn frame_by_frame(bytes: &[u8]) -> Option<Vec<Vec<f32>>> {
    let header = parse_header(bytes).ok()?;
    let channels = usize::from(header.channels);
    let (mut all, mut piece) = (vec![Vec::new(); channels], vec![Vec::new(); channels]);
    let mut at = 8;
    while at < bytes.len() {
        at += decode_frame(&bytes[at..], &header, &mut piece).ok()?.1;
        for (all, piece) in all.iter_mut().zip(&piece) {
            all.extend(piece);
        }
    }
    Some(all)
}

#[test]
fn whole_and_frame_by_frame_agree_on_every_changed_byte() {
    let wave: Vec<f32> = (0..QOA_FRAME_LEN + 45)
        .map(|n| (n as f32 * 0.2).sin())
        .collect();
    let good = encode_qoa(&[&wave, &wave], 48_000).unwrap();
    let second = scriptorium_codec::qoa::frame_byte_offset(2, QOA_FRAME_LEN as u32).unwrap();
    let mut differ = Vec::new();
    let mut read = 0;
    // The file's header, both frames' headers with the first sounds, and the end.
    let places = (0..56).chain(second..good.len());
    for at in places {
        for flip in [0x01u8, 0x10, 0x80, 0xff] {
            let mut bad = good.clone();
            bad[at] ^= flip;
            let whole = decode_qoa(&bad).ok().map(|d| d.channels);
            read += usize::from(whole.is_some());
            if whole != frame_by_frame(&bad) {
                differ.push((at, flip));
            }
        }
    }
    assert!(read > 100);
    assert!(differ.is_empty(), "{differ:?}");
}
