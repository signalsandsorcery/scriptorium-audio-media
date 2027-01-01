# scriptorium-record

A crash-safe audio recorder. **What you played is on the disk, and you are told if something went wrong.**

One half takes samples in the audio callback and never waits. The other writes them, on a thread you run.

```rust,no_run
use scriptorium_record::{Disk, Origin, Step, TakeOptions, recover, start};
use std::{f32::consts::TAU, path::Path, thread::sleep, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A real app makes this once, at random, and keeps it in unsynced settings.
    let origin = Origin(*b"readme-example-1");
    for found in recover(&Disk, Path::new("."), origin)? {
        println!("From an earlier run: {found:?}");
    }

    let options = TakeOptions::new(".", "take", origin, 1, 48_000);
    let (mut tap, mut writer) = start(Disk, &options)?;

    // In an app, this part is in the audio callback.
    tap.stop_after(48_000);
    for start in (0..48_000).step_by(480) {
        let block: [f32; 480] =
            std::array::from_fn(|i| 0.5 * (TAU * 440.0 * (start + i) as f32 / 48_000.0).sin());
        let _ = tap.push(&[block]);
    }

    // And this part is on a thread of its own.
    loop {
        match writer.poll() {
            Step::Finished(report) => {
                println!("{report:#?}");
                report.acknowledge(&Disk)?;
                return Ok(());
            }
            Step::Unfinished(error) => return Err(error.into()),
            Step::Idle => sleep(Duration::from_millis(50)),
            Step::Busy | Step::Stopping(_) => {}
        }
    }
}
```

- **A crash or a power cut** loses at most about a second, while the disk keeps up. `recover` finishes the take the next time the app
  starts.
- **A full disk** stops the take by itself and leaves a good file.
- **Lost input** becomes silence of the same length, so the rest of the take stays in time. The report lists each gap.
- **Nothing is replaced.** If `take.wav` exists, the take becomes `take (2).wav`.

The feature `sim` has the simulated disk of this crate's own tests: pull the plug at any operation, and see what your app does at the next
start. How it was tested is in the [repository](https://github.com/signalsandsorcery/scriptorium-audio-media#record-without-losing-a-take).

## Licence

MIT. See [LICENSE](LICENSE).
