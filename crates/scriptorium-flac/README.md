<p align="center">
  <img src="https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/crest.svg" alt="Signals & Sorcery" width="64" />
</p>

# scriptorium-flac

Reads FLAC (RFC 9639) of 1 to 8 channels and 4 to 24 bits, and writes 16 and 24-bit stereo, with no dependencies and no unsafe code.

- `Reader` reads any such stream frame by frame.
- `encode_stereo` writes a stream, with its MD5.
- `decode_stereo_16` decodes a whole 16-bit stream in one pass and stops at a length you choose; `verify` then compares
  the length and the MD5 with the ones the stream names.
- `index_flac` and `decode_frame` read single frames from anywhere in a stream. `decode_stereo` decodes all of it.
- `parse_stream_info` reads the header alone.

Every CRC is checked. Damaged input gives a `FlacError` with a stable `code()` and never a panic.

- **License:** MIT
- **For Apple's decoder:** every frame names its sample size and its sample rate. Version 0.3.0 left both to the
  stream's head, and macOS could not open its files. The rates 8, 16, 22.05, 24, 32, 44.1, 48, 88.2, 96, 176.4 and
  192 kHz have a code. Another rate stands in the frame as a number, and this choice is part of "the same bytes": whole
  kHz in one byte if it is that and at most 255 kHz, else Hz in two bytes if it is at most 65 535, else tens of Hz in
  two bytes if it is that and at most 655 350. A rate that none of these can hold (700 001 Hz) is left to the stream's
  head, and Apple's decoder refuses that stream; other decoders read it.
- **The same bytes:** from 0.3.1, the first version on crates.io, the same sound gives the same bytes in every version.
  Streams written by the versions before it, from this repository, differ in two bytes of each frame and its
  checksums, and still read.
- **Status:** new (0.3.1). `Reader` alone takes other streams than 16 and 24-bit stereo. 32-bit samples are not
  supported. `Reader` does not compare the MD5.
