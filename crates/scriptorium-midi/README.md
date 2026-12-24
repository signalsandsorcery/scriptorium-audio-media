<p align="center">
  <img src="https://raw.githubusercontent.com/signalsandsorcery/.github/main/profile/crest.svg" alt="Signals & Sorcery" width="64" />
</p>

# scriptorium-midi

Reads and writes standard MIDI files (`.mid`), with no dependencies and no unsafe code.

- `read` gives a `Song`: its tracks, their events at whole ticks, and what a tick is. `write` turns it into bytes, and
  reading those gives the same song.
- `Track::notes` pairs the note events into notes with a length, for a piano roll. `Track::add_notes` goes the other way.
- **Types 0 and 1.** Notes, tempo, meter, track names, programs, controllers, pitch bend and pressure.
- **No floating point.** Time is in ticks and a tempo in microseconds, as in the file. Turning them into seconds or samples
  is the job of a tempo map, such as [`orrery-time`](https://crates.io/crates/orrery-time).
- **Nothing is lost in silence.** What it does not keep is skipped by its length and counted in `Skipped`.
- **Files with small faults are read.** Many lack the end of a track or name a wrong number of tracks. The notes are not in
  doubt, so you get them, and `Faults` says what was wrong. `write` makes only sound files.
- **Damaged files** give an error with the byte it was found at, never a panic and never half a song. No number in a file
  reserves memory.

## What it leaves out

| Left out | What happens |
| --- | --- |
| Key signatures, lyrics, markers, other texts, ports, sequence numbers | Skipped and counted. They are not in the song, so they are gone when it is written again. |
| System exclusive data | Skipped and counted. |
| Type 2: songs that do not play together | Refused. |
| Files packed into another format (`.rmi`) | Refused. |
| MIDI 2.0 files | Refused: they are another format. |

Two things the format itself cannot say:

- **Whose end it is.** When notes on the same key and channel overlap, an end belongs to the one that started first. If one
  note lies inside another, they come back with their ends exchanged.
- **How a note stopped if nothing ends it.** It is held to the end of the track and counted as `hung`.

## Not proven

No file written by another program has been opened with it yet. Every file in its tests is made by the tests: by hand,
by chance, and by damaging good ones. Before you rely on it, try the files you care about.

- **License:** MIT
- **Status:** not on crates.io yet.
