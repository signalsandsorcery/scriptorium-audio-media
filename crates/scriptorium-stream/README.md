# scriptorium-stream

Plays audio files that are too long to keep in memory. One half plays on the audio thread and never waits. The other loads ahead, on a
thread you run. This reads `tone.wav` at a steady pace, without an audio device:

```rust,no_run
use scriptorium_stream::{Again, Config, DEFAULT_READ_BYTES, FileFrames, FsSource, State, stream};
use std::{error::Error, thread, time::Duration};

fn main() -> Result<(), Box<dyn Error>> {
    let file = FsSource::open("tone.wav")?;
    let source = FileFrames::open(file, 2, DEFAULT_READ_BYTES).map_err(|(_, e)| e)?;
    let (mut reader, mut feeder) = stream(source, Config::default())?;
    let feeding = thread::spawn(move || {
        while !feeder.reader_gone() {
            match feeder.fill() {
                Ok(need) if need.again == Again::Now => {}
                Ok(_) => thread::sleep(Duration::from_millis(2)),
                Err(e) => eprintln!("tone.wav: {e}"),
            }
        }
    });
    while !reader.is_ready() && reader.state() == State::Loading {
        thread::sleep(Duration::from_millis(1));
    }
    let (mut left, mut right) = ([0.0f32; 480], [0.0f32; 480]);
    let (mut frames, mut peak) = (0, 0.0f32);
    while !matches!(reader.state(), State::Ended | State::Failed(_)) {
        frames += reader.read(&mut [&mut left[..], &mut right[..]]).played;
        peak = left.iter().chain(&right).fold(peak, |p, s| p.max(s.abs()));
        thread::sleep(Duration::from_millis(1)); // an audio device sets the pace here
    }
    println!("{frames} frames, peak {peak}, {:?}, {:?}", reader.state(), reader.counters());
    drop(reader);
    feeding.join().map_err(|_| "the feeder thread panicked")?;
    Ok(())
}
```

- **Seek, loop and prepared starts** on exact frames, with no gap.
- **When the disk is late,** the sound fades out over 5 ms and comes back where it should be by then, so tracks stay in time.
- **One thread can feed a hundred streams.** `next_up` picks the one that needs data most.
- **In a web page,** `Pieces` takes bytes as they arrive from the network. Turn the feature `fs` off there.
- It reads what [`scriptorium-codec`](https://crates.io/crates/scriptorium-codec) reads; FLAC with the feature `flac`, on by default.

A stream of one second in stereo at 48 kHz takes 768 kB. A plug-in should call `collect()` until it returns 0 before it unloads.

## Licence

MIT. See [LICENSE](LICENSE).
