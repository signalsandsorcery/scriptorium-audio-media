//! Real processes, killed while recording, and recoveries that race.
#![cfg(not(target_family = "wasm"))]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use scriptorium_record::{
    Disk, Ended, Found, Origin, Report, Step, TakeFormat, TakeOptions, recover, start,
};

const ORIGIN: Origin = Origin(*b"kill-test-origin");
const FOLDER: &str = "SCRIPTORIUM_KILL_TEST";

fn sample(frame: usize) -> f32 {
    (frame % 1000) as f32 / 1000.0
}

fn options(folder: &Path) -> TakeOptions {
    let mut options = TakeOptions::new(folder, "Take", ORIGIN, 1, 48_000);
    options.format = TakeFormat::F32;
    options.at_risk = Duration::from_millis(500);
    options
}

fn new_folder(name: &str) -> PathBuf {
    let name = format!("scriptorium-{}-{name}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    fs::create_dir_all(&folder).expect("a temporary folder");
    folder
}

fn block(from: usize) -> Vec<f32> {
    (from..from + 480).map(sample).collect()
}

/// Compares the file's sound with what was played.
fn check(report: &Report) {
    let bytes = fs::read(&report.path).expect("the finished file");
    let data = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("a data chunk");
    let (samples, _) = bytes[data + 8..].as_chunks::<4>();
    assert!(samples.len() as u64 >= report.frames);
    for (i, bytes) in samples.iter().take(report.frames as usize).enumerate() {
        assert_eq!(f32::from_le_bytes(*bytes), sample(i), "frame {i}");
    }
}

/// Not a test of its own: the process that gets killed.
#[test]
fn child() {
    let Some(folder) = std::env::var_os(FOLDER) else {
        return;
    };
    let (mut tap, mut writer) = start(Disk, &options(Path::new(&folder))).expect("start");
    let monitor = writer.monitor();
    println!();
    for n in 0..50_000 {
        let _ = tap.push(&[block(n * 480)]);
        while matches!(writer.poll(), Step::Busy) {}
        println!("safe {}", monitor.status().safe_frames);
        let _ = std::io::stdout().flush();
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_killed_recorder_loses_nothing_it_called_safe() {
    for round in 0..12 {
        let folder = new_folder(&format!("kill-{round}"));
        let mut process = Command::new(std::env::current_exe().expect("this test"))
            .args(["--exact", "child", "--nocapture"])
            .env(FOLDER, &folder)
            .stdout(Stdio::piped())
            .spawn()
            .expect("a child process");
        let output = BufReader::new(process.stdout.take().expect("its output"));
        let mut lines = output.lines().map_while(Result::ok).filter_map(|line| {
            let number = line.strip_prefix("safe ")?;
            number.parse::<u64>().ok()
        });
        let mut safe = lines.nth(40 + round * 17).expect("the child recorded");
        let found = recover(&Disk, &folder, ORIGIN).expect("recover");
        assert!(matches!(found.as_slice(), [Found::InUse(_)]), "{found:?}");

        process.kill().expect("kill");
        process.wait().expect("wait");
        safe = lines.last().unwrap_or(safe);
        let found = recover(&Disk, &folder, ORIGIN).expect("recover");
        let [Found::Recovered(report)] = found.as_slice() else {
            panic!("{found:?}");
        };
        assert!(report.frames >= safe, "{} < {safe}", report.frames);
        assert_eq!(report.ended, Ended::Interrupted);
        check(report);
        let _ = fs::remove_dir_all(folder);
    }
}

#[test]
fn recovery_beside_a_live_recorder_never_touches_it() {
    let folder = new_folder("live");
    let (mut tap, mut writer) = start(Disk, &options(&folder)).expect("start");
    let other = {
        let folder = folder.clone();
        thread::spawn(move || {
            for _ in 0..300 {
                for found in recover(&Disk, &folder, ORIGIN).expect("recover") {
                    assert!(matches!(found, Found::InUse(_)), "{found:?}");
                }
            }
        })
    };
    let mut frames = 0;
    while !other.is_finished() {
        let _ = tap.push(&[block(frames)]);
        frames += 480;
        while matches!(writer.poll(), Step::Busy) {}
    }
    other.join().expect("only live takes were seen");
    tap.end(Ended::Normal);
    let report = loop {
        match writer.poll() {
            Step::Finished(report) => break report,
            Step::Unfinished(error) => panic!("{error}"),
            _ => {}
        }
    };
    assert_eq!(report.frames, frames as u64);
    check(&report);
    let _ = fs::remove_dir_all(folder);
}

/// Recovers as an app does: what somebody else holds is asked for again.
fn recover_when_free(folder: &Path) -> Vec<Found> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let found = recover(&Disk, folder, ORIGIN).expect("recover");
        let in_use = found.iter().any(|f| matches!(f, Found::InUse(_)));
        if !in_use || Instant::now() > end {
            return found;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Keeps everybody else from claiming a file.
#[cfg(not(windows))]
fn hold(path: &Path) -> File {
    let file = File::open(path).expect("open");
    file.lock().expect("lock");
    file
}

/// As above. Here a file is held by not sharing it: one that is only locked can still be opened.
#[cfg(windows)]
fn hold(path: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = File::options();
    options.read(true).share_mode(0).open(path).expect("open")
}

/// Every second round a stranger holds the files for a moment. That happens by itself where a program is started: until
/// it runs, it has a copy of every open file, and of its lock.
#[test]
fn racing_recoveries_finish_a_take_once() {
    for round in 0..30 {
        let folder = new_folder(&format!("race-{round}"));
        let (mut tap, mut writer) = start(Disk, &options(&folder)).expect("start");
        for n in 0..100 {
            let _ = tap.push(&[block(n * 480)]);
        }
        while matches!(writer.poll(), Step::Busy) {}
        drop(writer);

        let stranger: Vec<File> = fs::read_dir(&folder)
            .expect("list")
            .filter(|_| round % 2 == 1)
            .map(|file| hold(&file.expect("a file").path()))
            .collect();
        let racers: Vec<_> = (0..4)
            .map(|_| {
                let folder = folder.clone();
                thread::spawn(move || recover_when_free(&folder))
            })
            .collect();
        thread::sleep(Duration::from_millis(5));
        drop(stranger);
        let recovered = racers
            .into_iter()
            .flat_map(|racer| racer.join().expect("no panic"))
            .filter(|found| matches!(found, Found::Recovered(_)))
            .count();
        assert_eq!(recovered, 1);
        let files = fs::read_dir(&folder)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|file| file.path().extension().is_some_and(|e| e == "wav"))
            .count();
        assert_eq!(files, 1);
        let _ = fs::remove_dir_all(folder);
    }
}

/// A virus scanner or a backup can lock a file that it lets others open. Then it cannot be read for a moment, and a take
/// that was finished without its log would have lost its gaps for good.
#[cfg(windows)]
#[test]
fn a_take_waits_for_a_log_that_is_locked_for_a_moment() {
    for held in ["the log", "the sound"] {
        let folder = new_folder(&held.replace(' ', "-"));
        let (mut tap, mut writer) = start(Disk, &options(&folder)).expect("start");
        for n in 0..100 {
            if n == 50 {
                tap.lost(960);
            }
            let _ = tap.push(&[block(n * 480)]);
        }
        while matches!(writer.poll(), Step::Busy) {}
        drop(writer);

        let stranger = fs::read_dir(&folder)
            .expect("list")
            .map(|file| file.expect("a file").path())
            .find(|path| path.to_string_lossy().ends_with(".wavpart") == (held == "the sound"))
            .map(|path| File::open(path).expect("open"))
            .expect("the held file");
        stranger.lock().expect("lock");
        let found = recover(&Disk, &folder, ORIGIN).expect("recover");
        assert!(
            matches!(found.as_slice(), [Found::InUse(_)]),
            "{held}: {found:?}"
        );

        drop(stranger);
        let found = recover(&Disk, &folder, ORIGIN).expect("recover");
        let [Found::Recovered(report)] = found.as_slice() else {
            panic!("{held}: {found:?}");
        };
        assert_eq!(report.gaps.len(), 1, "{held}");
        assert_eq!((report.gaps[0].at, report.gaps[0].frames), (24_000, 960));
        assert!(report.gaps_complete && report.log_ok);
        let _ = fs::remove_dir_all(folder);
    }
}
