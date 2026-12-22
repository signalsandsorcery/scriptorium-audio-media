#[derive(Debug, Clone, PartialEq, Eq)]
struct HardDrop {
    start_sample: usize,
    zero_len: usize,
}

/// Detect sudden offline-render hard drops: previous sample magnitude > -6 dBFS (0.501187)
/// followed immediately by `>= min_zero_run` consecutive exact-zero samples.
fn detect_hard_drops(pcm: &[f32], min_zero_run: usize) -> Vec<HardDrop> {
    const THRESH_MINUS_6_DBFS: f32 = 0.501_187_2;
    let mut drops = Vec::new();
    let mut i = 1usize;
    while i < pcm.len() {
        if pcm[i - 1].abs() > THRESH_MINUS_6_DBFS && pcm[i] == 0.0 {
            let start = i;
            let mut end = i;
            while end < pcm.len() && pcm[end] == 0.0 {
                end += 1;
            }
            let run = end - start;
            if run >= min_zero_run {
                drops.push(HardDrop {
                    start_sample: start,
                    zero_len: run,
                });
            }
            i = end;
        } else {
            i += 1;
        }
    }
    drops
}

#[test]
fn detects_hard_drop_above_minus_6_dbfs_and_ignores_clean_audio() {
    // 1. Clean 1.0 s tone -> zero drops.
    let clean: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.05).sin() * 0.7).collect();
    assert!(detect_hard_drops(&clean, 64).is_empty());

    // 2. Sudden drop from 0.8 (> -6 dBFS) to 0.0 for 80 consecutive samples -> detected cleanly.
    let mut dropped = clean.clone();
    dropped[200] = 0.8;
    for s in &mut dropped[201..281] {
        *s = 0.0;
    }
    assert_eq!(
        detect_hard_drops(&dropped, 64),
        vec![HardDrop {
            start_sample: 201,
            zero_len: 80
        }]
    );

    // 3. Short zero run (32 samples < 64) -> not flagged as hard drop.
    let mut short_zero = clean;
    short_zero[100] = 0.8;
    for s in &mut short_zero[101..133] {
        *s = 0.0;
    }
    assert!(detect_hard_drops(&short_zero, 64).is_empty());
}
