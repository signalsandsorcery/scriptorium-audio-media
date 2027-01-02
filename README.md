![Scriptorium](docs/images/audio-media.png)

# Scriptorium

**Audio files in and out: crash-safe recording, long files played from disk, and a shared store for sounds in memory.**

Part of [Signals & Sorcery](https://signalsandsorcery.com/), a platform for creating and playing interactive music. Scriptorium is one of
the open-source audio components its apps are built from, and it works on its own in your application.

**Status: [Ready to use](https://signalsandsorcery.com/components/#what-the-status-means).** Version 0.3.0 in this repository, tested automatically on macOS, Windows and Linux and in Chrome, and at work in more than 20 of our [example apps](https://signalsandsorcery.com/examples/). The workspace reads WAV, AIFF and FLAC, writes WAV and FLAC, reads and writes MIDI files, and supports recording, disk streaming and a sample store.

[Scriptorium docs](https://signalsandsorcery.com/components/scriptorium-audio-media/) · [Grimoire](https://github.com/signalsandsorcery/grimoire-daw-engine) · [Lab](https://github.com/signalsandsorcery/studio) · [All components](https://signalsandsorcery.com/components/) · [For agents](https://signalsandsorcery.com/#for-agents) · [llms.txt](https://signalsandsorcery.com/llms.txt)

## Start

You need [Rust](https://rustup.rs) 1.99.1 or later. On Windows, its installer also offers the C++ build tools that it needs. On a new Linux
machine, also install a C linker (`sudo apt install build-essential` on Ubuntu). Then, in your project's folder (`cargo new my-app` makes one):

```sh
cargo add scriptorium-codec
```

Releases are on crates.io: [`scriptorium-codec`](https://crates.io/crates/scriptorium-codec), from 0.3.0 also `scriptorium-midi`, and `scriptorium-flac` from 0.3.1
on. The other crates are added from this repository, as their sections say. This page describes the main branch, which can be
ahead of the latest release: "from 0.3.0" marks what version 0.1.0 of the codec does not have.

Each example below is a whole `src/main.rs`.

## Write a WAV file

```rust,no_run
use scriptorium_codec::{SampleFormat, encode_wav};
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    // One second of a 440 Hz tone, the same on both sides.
    let tone: Vec<f32> = (0..48_000)
        .map(|n| 0.5 * (n as f32 * 440.0 / 48_000.0 * std::f32::consts::TAU).sin())
        .collect();
    let file = encode_wav(&[&tone, &tone], 48_000, SampleFormat::I24)?;
    std::fs::write("tone.wav", file)?;
    Ok(())
}
```

- **8, 16 and 24-bit, or 32-bit float,** with 1 to 8 channels. Whole numbers are rounded to the nearest value, without dither.
- **Recordings:** `WavStream` writes a file whose length isn't known yet. Its header can be updated as you go, so a crash
  loses little.
- **Over 4 GB,** the file becomes RF64 by itself. The sound already written never moves.

## Read it back

```rust,no_run
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let bytes = std::fs::read("tone.wav")?;
    let sound = scriptorium_codec::decode(&bytes, 2)?; // keep at most 2 channels

    let left: &[f32] = sound.channel(0);
    let peak = left.iter().fold(0.0_f32, |p, x| p.max(x.abs()));
    println!("{} Hz, {} frames, peak {peak:.2}", sound.header.format.sample_rate, sound.frames);
    Ok(())
}
```

From a clone, `cargo run -p scriptorium-codec --example wav_info -- song.wav` describes any WAV or AIFF file you have.

To load a whole file piece by piece, within limits of your own, use `Loader` (after 0.3.0).
To draw a file's wave, `extend_outline` (from 0.3.0) gives the lowest and highest sample of each stretch, piece by piece as the file is read.

`scriptorium-codec` works on bytes and samples. It opens no files and starts no threads, so it also works in a web page.
It has no dependencies and no unsafe code. For files too large for memory, use `parse_header` with `DataDecoder`.

## Share sounds in memory

`scriptorium-store` keeps decoded sounds, so that many voices can play one copy.

```sh
cargo add scriptorium-store --git https://github.com/signalsandsorcery/scriptorium-audio-media
```

```rust,no_run
use scriptorium_store::Store;
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let store = Store::new(Some(64 * 1024 * 1024)); // at most 64 MB of samples

    // Reads and decodes the file only if it is not in the store yet.
    let tone = store.get_or_decode(&"tone", 2, || std::fs::read("tone.wav"))?;
    let same = store.get(&"tone").ok_or("not stored")?;

    println!("{} frames, {} sound stored", tone.frames(), store.stats().sounds);
    drop((tone, same)); // allowed on the audio thread
    Ok(())
}
```

- **Safe on the audio thread.** A handle can be read, cloned and dropped there. It never allocates, locks or frees memory, even
  when it is the last one or the store is already gone. The store frees the memory later, on an ordinary thread.
- **A memory limit.** When a new sound does not fit, sounds that nobody holds are dropped, least recently used first. A sound in
  use is never dropped.
- **Loaded once.** If several threads want the same missing sound, one loads it and the others wait.
- **No unsafe code.** The hand-over between threads is checked with [loom](https://github.com/tokio-rs/loom) and Miri.

A program that only calls `get` should also call `collect` now and then. A plug-in should call `collect_orphans()` before it
unloads.

## Play a long file from disk

`scriptorium-stream` plays a file that is too long to keep in memory. One half plays on the audio thread and never waits. The
other half loads ahead, on a thread you run.

```sh
cargo add scriptorium-stream --git https://github.com/signalsandsorcery/scriptorium-audio-media
```

This reads `tone.wav` at a steady pace, without an audio device:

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

- **Seek, loop and prepared starts.** A prepared place starts on an exact frame, with no gap. Loops join without a missing or
  repeated frame.
- **When the disk is late,** the sound fades out over 5 ms and comes back where it should be by then, so tracks stay in time.
- **One thread can feed a hundred streams.** `next_up` picks the one that needs data most.
- **Match another player exactly.** `Config::play` can decide fades once per block instead of per frame, cut at a seek
  instead of crossfading, keep one ring instead of two (half the memory), and stop at a fault reported at an exact frame.
  `Fade` sets the fade's length and curve. The defaults are the behaviour above.
- **In a web page,** `Pieces` takes bytes as they arrive from the network.
- **One small `unsafe` module.** Samples are plain `f32`, so a block is one copy. The publish protocol keeps the
  audio thread and the loading thread on different samples; `ring.rs`, the only module allowed `unsafe`, states the
  rule it relies on. Loom checks it sample by sample (any access it cannot order fails), Miri checks the copies, and
  a twin plays thousands of random cases bit for bit against the earlier atomic storage. Also checked against a
  simple model with random seeks, loops and late data.

A stream of one second in stereo at 48 kHz takes 768 kB. A plug-in should call `collect()` until it returns 0 before it unloads.

## Record without losing a take

`scriptorium-record` writes takes to disk. **What you played is on the disk, and you are told if something went wrong.**

```sh
cargo add scriptorium-record --git https://github.com/signalsandsorcery/scriptorium-audio-media
```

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

**From a device:** [`examples/record-device`](examples/record-device/src/main.rs) is a small program that records an input
device through [Aethergate](https://signalsandsorcery.com/components/aethergate-audio-platform/). What the device lost becomes
silence of the same length, and a device that disappears leaves a finished take.

```sh
cargo run --release --manifest-path examples/record-device/Cargo.toml -- take 10   # ten seconds into take.wav
```

- **A crash or a power cut** loses at most about a second, while the disk keeps up. The unfinished file plays as it is, and
  `recover` finishes it the next time the app starts.
- **A full disk** stops the take by itself and leaves a good file. You are told how much was recorded.
- **Lost input** becomes silence of the same length at the right place, so the rest of the take stays in time. The report lists
  each gap.
- **Nothing is replaced.** If `take.wav` exists, the take becomes `take (2).wav`.
- **The audio thread only hands over samples.** Use one writer thread per disk.

**Tested** with a simulated disk that stops at every single operation and keeps any mix of what had not been flushed, a full
disk at every byte, and real recorder processes killed mid-take. Killed after about 6.3 seconds, a real recording held 6.0
seconds, every sample correct. The system calls for macOS and Windows have only been compiled, not run.

**Test your own app with it:** the feature `sim` gives you that simulated disk, `scriptorium_record::sim::Sim`. Stop it at any
operation, pull the plug, and see what your app says at the next start.

**On a hard disk,** a flush takes about 30 ms. Eight takes at the default setting then keep it busy almost all the time, so set
`at_risk` to 3 seconds there. On a solid-state disk or a recent Mac, the default is fine.

## What it reads

| File | Samples |
|---|---|
| WAV, RF64, BW64 | 8, 16, 24 and 32-bit integer; 32 and 64-bit float |
| AIFF | 1 to 32-bit integer |
| AIFF-C | The same, in either byte order; 32 and 64-bit float |
| FLAC, with the feature `flac` (from 0.3.0) | 4 to 24-bit integer |

- **1 to 8 channels,** at 1 Hz to 1.536 MHz.
- **Exact:** integers up to 24 bits and 32-bit floats convert without rounding. NaN and infinity become 0 and are counted.
- **Damaged files:** a cut-off file gives the whole frames it still has, with a note in the header. Anything it can't
  understand is refused with a reason.
- **FLAC is a feature:** with `features = ["flac"]` the codec also uses our own `scriptorium-flac`, which has no dependencies
  either. `decode` takes WAV and AIFF; `flac::is_flac` tells a FLAC file by its first bytes, and
  `flac::FlacReader` and `flac::decode_flac` read it. A damaged file gives what comes before the damage, and then the reason.
- **Not supported:** ADPCM, A-law, μ-law and MP3, 32-bit FLAC, and tags or other metadata.
  [`scriptorium-flac`](crates/scriptorium-flac/README.md) writes 16 and 24-bit stereo FLAC, and `scriptorium_codec::qoa` (from 0.3.0) reads
  and writes QOA.

[`scriptorium-midi`](crates/scriptorium-midi/README.md) reads and writes standard MIDI files: notes, tempo, meter and controllers.

## Tested

- The tests check every 8, 16 and 24-bit WAV sample value, and that each one survives being read and written again.
- A fuzz target checks that no file makes the decoder crash, and that its three ways of decoding agree. With
  [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and nightly Rust: `cargo +nightly fuzz run decode`.
- Tests pass on macOS (Apple silicon), Linux and Windows (x86-64), and on the web (wasm32) in headless Chrome. It builds for
  Android and iOS, but has not been run there yet.
- With [Node](https://nodejs.org) and Chrome, `node tools/web-test.mjs --lib --tests` runs the web tests.

**Speed** on an Intel i7-7700 in 512-frame stereo blocks, in ns per frame:

| | 16-bit | 24-bit | 32-bit float |
|---|---|---|---|
| Read | 0.2 | 0.5 | 2.0 |
| Write | 1.2 | 2.5 | 0.4 |

In a stream, reading takes 0.8 ns per stereo frame. Feeding 100 stereo 24-bit streams takes 1.4 % of one core, with the files in
the system's cache.

In the sample store, cloning and dropping a handle takes 12 ns, and getting a stored sound and dropping it 50 to 110 ns.

**FLAC speed** (`scriptorium-flac`, `#![forbid(unsafe_code)]`, 10 s 48 kHz stereo test signal, 4,096-frame blocks, Apple M4, macOS, `rustc 1.100.1`, `opt-level = 3`, `lto = "thin"`), compared against **Xiph `libFLAC`**:

| Operation | `scriptorium-flac` | Xiph `libFLAC` | Notes |
|---|---:|---:|---|
| Decode 16-bit L8 | **4.98 ms** (`2,006× RT`, `367 MB/s`) | `5.02 ms` (`1,992× RT`) | **Parity** in safe Rust (0-LSB exact) |
| Decode 16-bit L5 | `5.09 ms` (`1,963× RT`) | `4.82 ms` (`2,074× RT`) | 0-LSB exact |
| Decode 24-bit L5 | `5.60 ms` (`1,785× RT`, `490 MB/s`) | `4.87 ms` (`2,053× RT`) | 0-LSB exact |
| Encode 16-bit | `24.41 ms` (`410× RT`) | `10.89 ms` (`918× RT`, `-5`) | Byte-deterministic safe Rust; no SIMD encoder yet |
| Encode 24-bit | `27.74 ms` (`361× RT`) | `12.96 ms` (`772× RT`, `-5`) | Byte-deterministic safe Rust; no SIMD encoder yet |

## The Signals & Sorcery components

Signals & Sorcery is a platform for creating and playing interactive music
([signalsandsorcery.com](https://signalsandsorcery.com)). An artist writes a song in Lab, the desktop app, or in
[Web Lab](https://signalsandsorceryapi.com/lab/), its edition for the browser. Web Lab exports it as one `.sasplay` file or
publishes it, and a listener chooses a path through it in the Minstrel player. Lab's current installers export linear audio;
their interactive export is in the source and comes with a later release.

The apps are built from the open-source components below. Each one is useful on its own, and together they make a
complete engine for audio applications and DAWs. Components meet at small published interfaces (traits, plain data
types, a wire protocol and documented file formats), never at each other's internals, so any one of them can be
replaced by another crate or by your own code.

| Component | Repository | Role |
|---|---|---|
| [Runecraft](https://signalsandsorcery.com/components/runecraft-audio-core/) | [runecraft-audio-core](https://github.com/signalsandsorcery/runecraft-audio-core) | Shared contracts, realtime safety, process isolation and realtime-safe logging: the floor every other component stands on |
| [Orrery](https://signalsandsorcery.com/components/orrery-musical-time/) | [orrery-musical-time](https://github.com/signalsandsorcery/orrery-musical-time) | Tempo and meter, transports, bar, beat and sample maths, timed MIDI |
| [Summoner](https://signalsandsorcery.com/components/summoner-plugin-host/) | [summoner-plugin-host](https://github.com/signalsandsorcery/summoner-plugin-host) | Out-of-process VST3 and Audio Unit plugin hosting with crash isolation |
| [Aethergate](https://signalsandsorcery.com/components/aethergate-audio-platform/) | [aethergate-audio-platform](https://github.com/signalsandsorcery/aethergate-audio-platform) | Audio devices on macOS, Linux and Windows, and a simulated device for tests |
| [Leyline](https://signalsandsorcery.com/components/leyline-audio-graph/) | [leyline-audio-graph](https://github.com/signalsandsorcery/leyline-audio-graph) | A realtime audio graph with delay compensation, frame-timed events and state that survives changes |
| [Cantrips](https://signalsandsorcery.com/components/cantrips-audio-dsp/) | [cantrips-audio-dsp](https://github.com/signalsandsorcery/cantrips-audio-dsp) | Effects, a sampler, time-stretch, meters and a synth kit, on plain audio buffers |
| [Scriptorium](https://signalsandsorcery.com/components/scriptorium-audio-media/) | [scriptorium-audio-media](https://github.com/signalsandsorcery/scriptorium-audio-media) | WAV, AIFF, FLAC and MIDI files, crash-safe recording, streaming from disk and a sample store |
| [Tapestry](https://signalsandsorcery.com/components/tapestry-session-model/) | [tapestry-session-model](https://github.com/signalsandsorcery/tapestry-session-model) | A crash-safe project store (tracks, clips, scenes and undo planned) |
| [Procession](https://signalsandsorcery.com/components/procession-timeline-engine/) | [procession-timeline-engine](https://github.com/signalsandsorcery/procession-timeline-engine) | What plays in each block: regions, notes, automation, launches |
| [Grimoire](https://signalsandsorcery.com/components/grimoire-daw-engine/) | [grimoire-daw-engine](https://github.com/signalsandsorcery/grimoire-daw-engine) | The assembled engine and its headless JSON-RPC protocol |
| [Familiar](https://signalsandsorcery.com/components/familiar-plugin-sdk/) | [familiar-plugin-sdk](https://github.com/signalsandsorcery/familiar-plugin-sdk) | Extension SDK: processors, instruments and panel permission checks (next: a panel API) |
| [Glyphwork](https://signalsandsorcery.com/components/glyphwork-audio-ui/) | [glyphwork-audio-ui](https://github.com/signalsandsorcery/glyphwork-audio-ui) | Audio widgets for web pages: knobs, faders, meters, piano keys, a piano roll, waveforms |

The interactive side has its own repositories.
[Wayfinder](https://github.com/signalsandsorcery/wayfinder-interactive-music) chooses and times the change from one
part of a song to the next, [Minstrel](https://github.com/signalsandsorcery/minstrel-audio-player) is the player,
a developer preview, and the [`.sasplay` contract](https://github.com/signalsandsorcery/runepact-contract) defines the file
between them.

Dependencies point down, never up. A component may depend on components in the rows below it, never on one above
it, and most need far less than everything below them.

```text
Extend and display   Familiar, Glyphwork
The engine           Grimoire
Musical structure    Tapestry, Procession
Signal flow          Leyline
Sound and devices    Cantrips, Scriptorium, Aethergate, Summoner
The floor            Runecraft, Orrery
```

## Licence

MIT. See [LICENSE](LICENSE).
