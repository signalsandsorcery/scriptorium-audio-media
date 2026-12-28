use alloc::vec::Vec;

/// Adds samples to the outline of a sound, for drawing its wave: the lowest and the highest sample of every
/// `frames_per_point` frames, as `[low, high]`.
///
/// `before` is the number of frames that came before `samples`, so a file can be added in pieces of any size, as
/// [`DataDecoder`](crate::DataDecoder) gives them. Every range has 0 in it, so a drawing starts from the middle line.
/// Samples that are not a number are left out, and a `frames_per_point` of 0 counts as 1.
///
/// Give each channel an outline of its own, or add all channels to one with the same `before`:
///
/// ```
/// use scriptorium_codec::extend_outline;
///
/// let (left, right) = ([0.5, -0.25, 0.75], [0.0, -1.0, 0.0]);
/// let mut outline = Vec::new();
/// for channel in [&left, &right] {
///     extend_outline(&mut outline, 2, 0, channel);
/// }
/// assert_eq!(outline, [[-1.0, 0.5], [0.0, 0.75]]);
/// ```
pub fn extend_outline(
    outline: &mut Vec<[f32; 2]>,
    frames_per_point: usize,
    before: usize,
    samples: &[f32],
) {
    let per = frames_per_point.max(1);
    // The first point may have been begun by the piece before this one.
    let room = per - before % per;
    let (begun, rest) = samples.split_at(room.min(samples.len()));
    let first = before / per;
    let points = first + usize::from(!begun.is_empty()) + rest.len().div_ceil(per);
    if outline.len() < points {
        outline.resize(points, [0.0; 2]);
    }
    let pieces = core::iter::once(begun).chain(rest.chunks(per));
    for (point, piece) in outline.iter_mut().skip(first).zip(pieces) {
        *point = piece
            .iter()
            .fold(*point, |[low, high], x| [low.min(*x), high.max(*x)]);
    }
}
