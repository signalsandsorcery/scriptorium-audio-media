//! Records an input device to a WAV file that survives a crash.
//!
//! ```sh
//! cargo run --release --manifest-path examples/record-device/Cargo.toml -- take 10
//! cargo run --release --manifest-path examples/record-device/Cargo.toml -- --list
//! ```
//!
//! The first argument is the take's name, the second its length in seconds, a third names the device. Aethergate opens
//! the device; Scriptorium writes the take. What the device lost becomes silence of the same length, so the rest of the
//! take stays in time, and the report says where.

use std::error::Error;
use std::path::PathBuf;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::sleep;
use std::time::Duration;

use aethergate::{DeviceChoice, DeviceId, Direction, Granted, Host, Io, OpenRequest, Process};
use scriptorium_record::{
    Disk, Ended, Origin, Report, StartError, Step, TakeOptions, Tap, Writer, recover, start,
};

#[cfg(target_os = "macos")]
use aethergate_coreaudio::CoreAudioHost as DeviceHost;
#[cfg(not(target_os = "macos"))]
use aethergate_cpal::CpalHost as DeviceHost;

/// The most channels a take holds.
const CHANNELS: usize = 8;

/// Where the take goes, and what the device's thread needs to fill it.
struct Recorder {
    folder: PathBuf,
    name: String,
    origin: Origin,
    seconds: u64,
    /// The writing half, handed out once the device's rate is known.
    writer: SyncSender<Result<Writer<Disk>, StartError>>,
    tap: Option<Tap>,
    /// One buffer a channel: a device gives its channels interleaved, a take holds them apart.
    planar: Vec<Vec<f32>>,
}

impl Process for Recorder {
    /// Before the first call, on the thread that opens the device: it may allocate and touch the disk.
    fn prepare(&mut self, granted: &Granted) {
        let block = granted.max_frames_per_call as usize;
        self.planar = vec![vec![0.0; block]; usize::from(granted.channels)];
        let mut take = TakeOptions::new(
            &self.folder,
            &self.name,
            self.origin,
            granted.channels,
            granted.rate,
        );
        take.max_block = block;
        let writer = match start(Disk, &take) {
            Ok((mut tap, writer)) => {
                tap.stop_after(self.seconds * u64::from(granted.rate));
                self.tap = Some(tap);
                Ok(writer)
            }
            Err(e) => Err(e),
        };
        let _ = self.writer.try_send(writer);
    }

    /// On the audio thread: no allocation, lock or system call.
    fn process(&mut self, io: &mut Io<'_>) {
        let Some(tap) = &mut self.tap else {
            return;
        };
        if io.time.lost_frames > 0 {
            tap.lost(io.time.lost_frames);
        }
        for (c, channel) in self.planar.iter_mut().enumerate() {
            for (to, frame) in channel.iter_mut().zip(io.input.chunks_exact(io.channels)) {
                *to = frame[c];
            }
        }
        let mut block: [&[f32]; CHANNELS] = [&[]; CHANNELS];
        for (part, channel) in block.iter_mut().zip(&self.planar) {
            *part = &channel[..io.frames];
        }
        // A full buffer is counted by the tap and told in the report.
        let _ = tap.push(&block[..self.planar.len()]);
    }
}

/// The device's side is thrown away before the app closes it only when the device is gone. A take that has its seconds has
/// ended already, and this changes nothing.
impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(tap) = &mut self.tap {
            tap.end(Ended::DeviceLost);
        }
    }
}

/// Records `seconds` from `device` into `folder`. The device is closed and the take is on the disk when this returns.
fn record(
    host: &dyn Host,
    device: DeviceChoice,
    folder: PathBuf,
    name: &str,
    origin: Origin,
    seconds: u64,
) -> Result<Report, Box<dyn Error>> {
    let (writer, started) = sync_channel(1);
    let recorder = Recorder {
        folder,
        name: name.into(),
        origin,
        seconds,
        writer,
        tap: None,
        planar: Vec::new(),
    };
    let mut request = OpenRequest::new(Direction::Input);
    request.device = device;
    let stream = host.open(&request, Box::new(recorder))?;
    let mut writer = started.recv()??;
    let monitor = writer.monitor();
    loop {
        // A device that went away calls no more. What it gave is kept.
        if stream.is_stopped() {
            monitor.stop(Ended::DeviceLost);
        }
        match writer.poll() {
            Step::Finished(report) => return Ok(report),
            Step::Unfinished(error) => return Err(error.into()),
            Step::Idle => sleep(Duration::from_millis(20)),
            Step::Busy | Step::Stopping(_) => {}
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let host = DeviceHost::new();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (name, seconds) = match args.as_slice() {
        [list] if list == "--list" => {
            for d in host.devices()? {
                if d.directions.contains(&Direction::Input) {
                    println!("{}\t{}", d.id.0, d.name);
                }
            }
            return Ok(());
        }
        [name, seconds, ..] => (name, seconds.parse()?),
        _ => return Err("usage: record-device <name> <seconds> [device id] | --list".into()),
    };
    // A real app makes this once, at random, and keeps it in unsynced settings.
    let origin = Origin(*b"record-device-01");
    let folder = PathBuf::from(".");
    for found in recover(&Disk, &folder, origin)? {
        println!("From an earlier run: {found:?}");
    }
    let device = args.get(2).map_or(DeviceChoice::Default, |id| {
        DeviceChoice::Id(DeviceId(id.clone()))
    });
    let report = record(&host, device, folder, name, origin, seconds)?;
    println!(
        "{}: {:.2} s, {:?}",
        report.path.display(),
        report.frames as f64 / f64::from(report.sample_rate),
        report.ended
    );
    for gap in &report.gaps {
        println!(
            "  {} frames lost at {} ({:?})",
            gap.frames, gap.at, gap.cause
        );
    }
    report.acknowledge(&Disk)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aethergate::runner::Runner;
    use aethergate::{
        DeviceInfo, EventSink, FakeHost, HostError, IoTime, OpenError, Script, Stream, Watch,
    };
    use scriptorium_record::{Gap, GapCause};

    const ORIGIN: Origin = Origin(*b"record-device-ts");

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("record-device-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The take's frames, two channels of 24 bits: the end of the file.
    fn sound(report: &Report) -> Vec<[i32; 2]> {
        let bytes = std::fs::read(&report.path).unwrap();
        let sound = &bytes[bytes.len() - report.frames as usize * 6..];
        let one = |b: &[u8]| i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8;
        sound
            .as_chunks::<6>()
            .0
            .iter()
            .map(|f| [one(&f[..3]), one(&f[3..])])
            .collect()
    }

    /// A device whose calls come from a list: how many frames were lost before it, and its frames.
    struct Scripted(Vec<(u64, usize)>);

    /// A sample no two places share: the frame's number on the left, its negative on the right, in 24-bit steps.
    fn at(frame: u64) -> [i32; 2] {
        [frame as i32 + 1, -(frame as i32) - 1]
    }

    impl Host for Scripted {
        fn name(&self) -> &str {
            "scripted"
        }
        fn devices(&self) -> Result<Vec<DeviceInfo>, HostError> {
            Ok(Vec::new())
        }
        fn watch(&self, _: EventSink) -> Result<Watch, HostError> {
            Ok(Watch::new(|| {}))
        }
        /// Every call at once, then the device is lost.
        fn open(&self, req: &OpenRequest, process: Box<dyn Process>) -> Result<Stream, OpenError> {
            let (keep, kept) = sync_channel(1);
            let (stream, mut driver) = FakeHost::new(Script::default()).open_manual(
                req,
                Box::new(Relay {
                    process: Some(process),
                    keep,
                }),
            )?;
            let (process, granted) = kept.recv().unwrap();
            let mut runner = Runner::new(process, &granted, None);
            let mut frame = 0;
            for &(lost, frames) in &self.0 {
                frame += lost;
                let input: Vec<f32> = (frame..frame + frames as u64)
                    .flat_map(|f| at(f).map(|v| v as f32 / 8_388_608.0))
                    .collect();
                let time = IoTime::new(frame, 0, 0).after_losing(lost);
                runner.run(frames, &mut [], &input, time);
                frame += frames as u64;
            }
            driver.lose();
            Ok(stream)
        }
    }

    /// Gives the app's process back with the grant, so that the test can call it with times of its own.
    struct Relay {
        process: Option<Box<dyn Process>>,
        keep: SyncSender<(Box<dyn Process>, Granted)>,
    }

    impl Process for Relay {
        fn prepare(&mut self, granted: &Granted) {
            if let Some(p) = self.process.take() {
                let _ = self.keep.try_send((p, granted.clone()));
            }
        }
        fn process(&mut self, _: &mut Io<'_>) {}
    }

    #[test]
    fn what_the_device_lost_is_silence_in_its_place_and_a_lost_device_keeps_the_take() {
        let dir = folder("lost");
        let host = Scripted(vec![(0, 256), (0, 100), (1_000, 256), (0, 7)]);
        let r = record(&host, DeviceChoice::Default, dir.clone(), "t", ORIGIN, 60).unwrap();
        assert_eq!(r.ended, Ended::DeviceLost);
        assert_eq!(r.frames, 1_619);
        assert_eq!(
            r.gaps,
            [Gap {
                at: 356,
                frames: 1_000,
                cause: GapCause::Device
            }]
        );
        for (n, got) in sound(&r).into_iter().enumerate() {
            let want = if (356..1_356).contains(&n) {
                [0, 0]
            } else {
                at(n as u64)
            };
            assert_eq!(got, want, "frame {n}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_take_ends_by_itself_after_its_seconds() {
        let dir = folder("ends");
        let host = FakeHost::new(Script::default());
        let r = record(&host, DeviceChoice::Default, dir.clone(), "t", ORIGIN, 1).unwrap();
        assert_eq!((r.ended, r.frames), (Ended::Normal, 48_000));
        assert!(r.gaps.is_empty(), "{:?}", r.gaps);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_take_that_cannot_start_says_why() {
        let dir = folder("missing");
        let host = FakeHost::new(Script::default());
        let gone = dir.join("no-such-folder");
        let e = record(&host, DeviceChoice::Default, gone, "t", ORIGIN, 1).unwrap_err();
        assert!(!e.to_string().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
