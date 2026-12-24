//! No number in a file reserves memory. This test has a program of its own, because it counts what the whole program takes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use scriptorium_midi::read;

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes on to the system's allocator as it came. Only the sizes are added up.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MOST.fetch_max(
            NOW.fetch_add(layout.size(), Relaxed) + layout.size(),
            Relaxed,
        );
        // SAFETY: the caller's promise is passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, place: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the caller's promise is passed on.
        unsafe { System.dealloc(place, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The most memory that reading these bytes takes at one time.
fn taken(bytes: &[u8]) -> usize {
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    drop(read(bytes));
    MOST.load(Relaxed) - before
}

#[test]
fn memory_follows_the_bytes_that_are_there_and_no_number() {
    let header = b"MThd\0\0\0\x06\0\x01\xFF\xFF\x01\xE0";
    let huge: [&[u8]; 3] = [
        // A track of 4 GB.
        b"MTrk\xFF\xFF\xFF\xFF\0\x90\x3C\x40",
        // A name of 268 MB.
        b"MTrk\0\0\0\x07\0\xFF\x03\xFF\xFF\xFF\x7F",
        // An unknown event of 268 MB.
        b"MTrk\0\0\0\x07\0\xFF\x7F\xFF\xFF\xFF\x7F",
    ];
    for rest in huge {
        let bytes = [header, rest].concat();
        assert!(read(&bytes).is_err());
        assert!(taken(&bytes) < 1024, "{} for {rest:?}", taken(&bytes));
    }

    // 65 535 tracks, and none there.
    assert!(read(header).unwrap().song.tracks.is_empty());
    assert_eq!(taken(header), 0);

    // The smallest events there are: two bytes each.
    let mut track = vec![0, 0xC0, 1];
    track.extend([0, 1].repeat(100_000));
    track.extend([0, 0xFF, 0x2F, 0]);
    let mut bytes = b"MThd\0\0\0\x06\0\0\0\x01\x01\xE0MTrk".to_vec();
    bytes.extend((track.len() as u32).to_be_bytes());
    bytes.extend(track);
    assert_eq!(read(&bytes).unwrap().song.tracks[0].events.len(), 100_001);
    // An event takes 40 bytes, and a growing list is for a moment there twice, once at half the size.
    assert!(taken(&bytes) < 64 * bytes.len(), "{}", taken(&bytes));
}
