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
- **Status:** not on crates.io yet. `Reader` alone takes other streams than 16 and 24-bit stereo. 32-bit samples are not
  supported. `Reader` does not compare the MD5.
