//! The outline for drawing, against a plain scan of the same samples.

use scriptorium_codec::extend_outline;

/// The lowest and highest sample of each stretch of `per` frames over `channels`, looked up one by one.
fn plain_scan(channels: &[&[f32]], per: usize) -> Vec<[f32; 2]> {
    let frames = channels[0].len();
    (0..frames.div_ceil(per))
        .map(|point| {
            let mut range = [0.0f32; 2];
            for frame in point * per..((point + 1) * per).min(frames) {
                for channel in channels {
                    if channel[frame] < range[0] {
                        range[0] = channel[frame];
                    }
                    if channel[frame] > range[1] {
                        range[1] = channel[frame];
                    }
                }
            }
            range
        })
        .collect()
}

#[test]
fn an_outline_is_a_plain_scan_however_the_file_comes_in() {
    let mut state = 1u32;
    let mut noise = |n: usize| -> Vec<f32> {
        (0..n)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Mostly on one side of 0, so that the 0 in every range is seen too.
                (state >> 8) as f32 / 16_777_216.0 * 1.2 - 0.2
            })
            .collect()
    };
    for frames in [0, 1, 255, 256, 257, 10_000] {
        let (mut left, right) = (noise(frames), noise(frames));
        if frames > 300 {
            left[300] = f32::NAN;
        }
        for per in [1, 7, 256, 20_000] {
            for piece in [1, 100, 256, 1_000, 10_000] {
                let (mut one, mut both) = (Vec::new(), Vec::new());
                for (n, (l, r)) in left.chunks(piece).zip(right.chunks(piece)).enumerate() {
                    extend_outline(&mut one, per, n * piece, l);
                    extend_outline(&mut both, per, n * piece, l);
                    extend_outline(&mut both, per, n * piece, r);
                }
                let case = format!("{frames} frames, {per} for a point, in pieces of {piece}");
                assert_eq!(one, plain_scan(&[&left], per), "{case}");
                assert_eq!(both, plain_scan(&[&left, &right], per), "{case}");
            }
        }
    }
}
