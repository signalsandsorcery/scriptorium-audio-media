# Changelog

Scriptorium is pre-1.0: a minor release may change the public API. Each such change is listed here.

## Unreleased

### Added

- `scriptorium-codec`: `Loader` reads a whole WAV or AIFF file into memory, a piece at a time, so that a program can draw in
  between. It takes the program's `Limits` (sample rates, length, channels) and holds them against what the file has, not
  against what its header says, before it asks for memory. What it does not take has a type, `Refused`, and a sentence.
- `scriptorium-record`: the feature `sim`, off by default. Its module `sim` has the simulated disk of this crate's own
  tests: an app can stop it at any operation, pull the plug, and see what its recovery finds.
- **`no_std`.** `scriptorium-codec`, `scriptorium-flac`, `scriptorium-midi` and `scriptorium-cache` need only `core` and `alloc`
  without their default feature `std`.
- `scriptorium-flac`: `encode_pcm` writes other depths and channel counts than `encode_stereo`, which writes 16 and 24 bits in
  stereo. 32-bit files are read.
- `scriptorium-flac`: a seek table is read, and written by `encode_pcm_with_seektable`. `Reader::seek_to_anchor` goes near a
  sample with it, and `decode_frame_at` reads one frame.
- `scriptorium-codec`: `decode_any_bytes` finds out whether a file is WAV, AIFF, FLAC or QOA, and decodes it.
- `scriptorium-codec`: reads G.711 (A-law and mu-law), and more kinds of AIFF-C. `encode_wav` and `WavStream` write 32-bit
  integers, 64-bit float and, if you ask for it, dither.
- `scriptorium-codec`: `parse_metadata` reads loops, the root key, cue points and broadcast information.
- `scriptorium-midi`: `read_full` also reads type 2 files, and keeps markers, lyrics, key signatures, SysEx and other events that
  `read` leaves out.
- `scriptorium-stream`: `FlacFrames`, `QoaFrames` and `AnyFrames` play FLAC and QOA files from a disk too. Its new feature
  `flac` is on by default.

### Changed

- `scriptorium-flac` decodes faster, and encodes faster on Apple silicon (and on x86_64 when compiled with AVX2). The bytes it writes are the same.
- `scriptorium-stream` and `scriptorium-record` take sample rates from 1 Hz to 1,536 kHz. It was 1 to 768 kHz.

### Fixed

- `scriptorium-flac`: `decode_stereo`, `index_flac` and `decode_frame` refuse a stream made by hand whose samples are outside its
  depth (`SampleRange`) or whose depth changes, as `Reader` does. They gave such samples out, up to thousands of times too
  loud. `decode_stereo` is no slower.
- `scriptorium-codec`: `decode_qoa` refuses a damaged frame whose size and number of samples do not fit, as `decode_frame` does. It
  read it with sound missing, so the same file played from memory and was refused as a stream.
- `scriptorium-record`: on Windows, a take whose log another program had locked for a moment, as a virus scanner can, was
  finished without it, and its gaps were lost for good. `recover` now says `Found::InUse`, as it does for a file that it
  cannot open, and the next call finishes the take. A `StorageFile::read_at` of your own says so with `WouldBlock`.
- `scriptorium-record`: `Status::safe_frames` counts what a power cut cannot take any more. Before, it was one flush ahead of
  that: the sound was on the disk, but not yet the header that claims it, so a recovered take could be 0.4 s shorter than
  what had been called safe. A program that was only killed lost nothing.
- `scriptorium-codec`: very loud sound could overflow the QOA encoder's arithmetic, and then decoded to something else.

## 0.3.1 (2026-12-25), `scriptorium-flac` alone

### Fixed

- `scriptorium-flac`: Apple's decoder could not open a stream from `encode_stereo` (tried with
  `afconvert`). Every frame left its sample rate and its sample size to the stream's head, which RFC 9639 allows and
  Apple's decoder does not take. Now every frame names its sample size and its sample rate. The eleven rates that
  RFC 9639 has a code for (8, 16, 22.05, 24, 32, 44.1, 48, 88.2, 96, 176.4 and 192 kHz) take no room. Another rate
  stands in the frame as a number: whole kHz in one byte if it is that and at most 255 kHz, else Hz in two bytes if it
  is at most 65 535, else tens of Hz in two bytes if it is that and at most 655 350. `afconvert` of macOS 14 reads
  streams at 11.025, 12, 37.8, 64, 352.8 and 384 kHz so. Only a rate that none of these can hold, such as 700 001 Hz,
  is left to the stream's head, and Apple's decoder refuses that stream.
- **The bytes change, once.** From 0.3.1, the first version on crates.io, the same sound gives the same bytes in every
  version. Streams written by the versions before it, from this repository, differ in two bytes of each frame and its
  checksums, and still read. The samples, the lengths and the MD5 are the same.
  A cache whose keys are hashes of these bytes is made once more for a sound when that sound is encoded again with
  0.3.1; what is stored under an older stream's hash stays valid for that stream.

## 0.3.0 (2026-12-24)

### Added

- `scriptorium-midi`, a new crate: standard MIDI files of type 0 and 1, read and written. Notes, tempo, meter, track names,
  controllers and pitch bend in whole ticks. What it does not keep is counted.
- `scriptorium-codec`: `extend_outline`, the lowest and highest sample of each stretch of a file, for drawing its wave.
- `scriptorium-codec`: the feature `flac`, off by default. Its module `flac` reads FLAC files into `f32` samples, piece by
  piece or whole, with the decoder of `scriptorium-flac`.
- `scriptorium-flac`: `Reader` reads a stream frame by frame, with 1 to 8 channels of 4 to 24 bits and blocks of any length.
  Before, only 16 and 24-bit stereo could be read.
- `examples/record-device`: a program that records an input device through Aethergate, with lost input as silence in its
  place.
- `scriptorium-stream`: `Reader::prefetch(frames)`, a cache hint for a mixer that renders many readers in one
  callback. Called on the next reader while the current one renders, it asks for that reader's shared state, and the
  first ring samples of its next `read` of `frames` frames, to be brought into the cache. Measured with 256 mono
  readers at 48 kHz in 128-frame blocks on Windows x86_64, it cut the callback's p99 by about 12 % and its median by
  about 27 %, with the output unchanged.
  - It is only a hint: it changes no state and reads nothing back, so reads are bit-identical whether it is called,
    any number of times, or not.
  - It is realtime-safe: no allocation, lock, system call or panic, and work bounded by `frames`, clamped to a lane.
  - x86_64: `_mm_prefetch` with `_MM_HINT_T0` per 64-byte line. aarch64: `prfm pldl1keep` per line, by inline
    assembly. wasm32 and every other target: nothing.
  - Its `unsafe` lives in `ring.rs`, still the crate's one module with `unsafe` code.
- `scriptorium-stream`: the example `prefetch_bench`, which reports the cost of one `prefetch(128)`.

### Changed

- `scriptorium-cache`: `drain_coalesced_requests` hands each request out once. Before, every call returned the same ranges
  until their chunks arrived, so a player that called it once per tick downloaded the same bytes many times. A caller
  whose fetch fails now says so with the new `BlockCache::fetch_failed`, or the chunks are not asked for again.
- `scriptorium-cache`: `ingest_chunk` keeps the chunk in RAM when the persistent store refuses it (a full disk). The error is
  still returned.
- `scriptorium-stream`: places that several streams prepare at the same time are loaded in turns, the one with the least
  first. Before, `next_up` filled the first stream's place whole before the second one got anything, so a jump of many
  tracks waited for the last. Playing streams still come first.
- `scriptorium-flac`: `encode_stereo` is about eight times as fast, and gives the same bytes. It sums the residuals once for
  all Rice parameters and partitions, and writes only the coding that it chose.
- `scriptorium-flac`: reading a 16-bit file, its MD5 included, takes about two thirds of the time. What is read and what is
  refused is the same.

### Fixed

- `scriptorium-flac`: `encode_stereo` writes the MD5 of the samples, as its readme says. It left it at zero, so
  `Decoded16::verify` refused every stream that this crate had written. The audio's bytes are the same as before.
- `scriptorium-flac`: a damaged stream could make the decoder panic, if its residual was cut into more partitions than the
  block has room for. It is now refused with `FLAC_BAD_SUBFRAME`.
- `scriptorium-codec`: `decode_qoa` reserved memory by what the header says. It now asks for no more than the file can
  hold.
- `scriptorium-flac`: `Reader` refuses a stream whose samples go beyond its depth, with `FlacError::SampleRange`. No encoder
  writes one, but one made by hand came out of `scriptorium-codec` far louder than full scale.

## 0.2.0

### Added

- `scriptorium-stream`: options to play like another player, in `Config::play`. Fades can be decided once per block
  (`Decide::PerBlock`), a seek can cut instead of crossfading (`Switch::Cut`), one ring can replace two
  (`Lanes::One`, half the memory), and a fault can be reported at an exact frame (`Feeder::fault_at`,
  `StreamError::FaultAt`). The defaults keep the earlier behaviour exactly.
- `scriptorium-stream`: the counters `late_blocks`, `silenced_frames` and `faults`; `Feeder::hold`, `Reader::clock`,
  `is_ready_for` and `try_set_loop`.
- `scriptorium-stream`: `Feeder::fault_at_clock`, a fault at a moment of play rather than at a frame of the file. In a
  loop it stops one pass, where `fault_at` stops every pass that reaches the frame.

### Changed

- **`scriptorium-stream::Config` gained the field `play`.** Code that builds a `Config` with a struct literal must
  add the field or end the literal with `..Config::default()`.
- **`scriptorium-stream::RingMemory` is now an `unsafe trait` over plain `f32` samples.** It was a safe trait
  returning `&[AtomicU32]`; it now returns the first sample (`region() -> NonNull<f32>`) and the count (`len()`).
  - The layout: `channels * frames` samples per lane, channel-major, as `stream_in` asks for them.
  - The contract an implementer takes on: the same aligned pointer every time, valid for reads and writes of
    `len()` samples, used by nothing but the stream, valid until the value drops.
  - An app that brings no memory uses `Box<[SampleCell]>` (new, implements the trait) and writes no `unsafe`.
  - Why: a block is now one copy (`memcpy`) instead of a load per sample, which cuts the render tail (p99) by
    about a third.
    The publish protocol already kept the reader and the feeder on different samples; the crate's one `unsafe`
    module, `ring.rs`, relies on it and states how, and loom checks every sample access against it.
- `scriptorium-stream` is `#![deny(unsafe_code)]` (was `forbid`), with `allow` in `ring.rs` only.
