//! `scriptorium-cache`: format-agnostic remote byte-range streaming and two-tier block caching.
//!
//! Designed for both loose remote stem files and time-interleaved multi-stem containers:
//! - **L1 (Bounded RAM Pool):** Active lookahead blocks plus **pinned "hot-head" chunks** for reachable
//!   nonlinear transitions (driven by `Wayfinder` hints) so bar-quantized switches never wait on a network RTT.
//! - **L2 (Persistent Chunk Store):** Content-addressed chunk cache backed by an abstract [`ChunkStore`] trait
//!   (local flash/SSD on Desktop/iOS/Android; OPFS `FileSystemSyncAccessHandle` on Web).
//! - **Priority Range Scheduler:** Coalesces adjacent byte-range requests and prioritizes immediate playhead needs
//!   ahead of speculative branch prefetching.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![deny(missing_docs)]
#![deny(clippy::print_stderr, clippy::print_stdout)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Identifies a remote or cached audio resource (a stem file or an interleaved container).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceId(pub u64);

/// Identifies a fixed-size byte chunk within a resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChunkKey {
    /// Target resource.
    pub resource: ResourceId,
    /// Zero-based chunk index (`offset = chunk_index * chunk_bytes`).
    pub chunk_index: u32,
}

/// Fetch priority for remote HTTP/2–HTTP/3 `Range` requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FetchPriority {
    /// Needed immediately by the active playhead or imminently armed transition.
    Critical = 0,
    /// Active lookahead buffer (next few seconds of current theme).
    Lookahead = 1,
    /// Speculative "hot head" of a reachable transition bridge or destination theme.
    HotHead = 2,
}

/// A planned remote byte-range fetch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeRequest {
    /// Resource to fetch from.
    pub resource: ResourceId,
    /// Starting byte offset.
    pub offset: u64,
    /// Byte length to request.
    pub len: usize,
    /// Priority class.
    pub priority: FetchPriority,
}

/// Cache errors.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CacheError {
    /// Backend storage or network error.
    Backend(String),
    /// Requested chunk size is invalid (must be > 0).
    InvalidChunkSize,
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CacheError::Backend(msg) => write!(f, "cache backend error: {msg}"),
            CacheError::InvalidChunkSize => write!(f, "chunk_bytes must be > 0"),
        }
    }
}

impl core::error::Error for CacheError {}

/// L2 persistent chunk storage abstraction (Disk on Desktop/Mobile, OPFS SyncAccessHandle on Web).
pub trait ChunkStore {
    /// Reads a cached chunk if present.
    fn get_chunk(&mut self, key: ChunkKey) -> Result<Option<Vec<u8>>, CacheError>;
    /// Persists a chunk.
    fn put_chunk(&mut self, key: ChunkKey, data: &[u8]) -> Result<(), CacheError>;
}

/// In-memory [`ChunkStore`] for tests and ephemeral sessions.
#[derive(Default)]
pub struct MemoryChunkStore {
    chunks: BTreeMap<ChunkKey, Vec<u8>>,
}

impl ChunkStore for MemoryChunkStore {
    fn get_chunk(&mut self, key: ChunkKey) -> Result<Option<Vec<u8>>, CacheError> {
        Ok(self.chunks.get(&key).cloned())
    }

    fn put_chunk(&mut self, key: ChunkKey, data: &[u8]) -> Result<(), CacheError> {
        self.chunks.insert(key, data.to_vec());
        Ok(())
    }
}

/// Cache hit/miss statistics for telemetry and benchmarking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Hits served directly from L1 RAM.
    pub l1_hits: u64,
    /// Hits promoted from L2 persistent store (zero network bytes).
    pub l2_hits: u64,
    /// Misses requiring a remote range fetch.
    pub misses: u64,
    /// Chunks evicted from L1 RAM.
    pub l1_evictions: u64,
}

/// Two-tier L1/L2 block cache with hot-head pinning and coalesced range scheduling.
pub struct BlockCache<S: ChunkStore> {
    chunk_bytes: usize,
    max_l1_bytes: usize,
    l1_used_bytes: usize,
    l1: BTreeMap<ChunkKey, Vec<u8>>,
    lru: VecDeque<ChunkKey>,
    pinned_heads: BTreeSet<ChunkKey>,
    pending_fetches: BTreeMap<ChunkKey, FetchPriority>,
    /// Handed out by `drain_coalesced_requests` and not yet answered.
    in_flight: BTreeSet<ChunkKey>,
    store: S,
    stats: CacheStats,
}

impl<S: ChunkStore> BlockCache<S> {
    /// Creates a new two-tier cache with `chunk_bytes` per block and `max_l1_bytes` RAM cap.
    pub fn new(chunk_bytes: usize, max_l1_bytes: usize, store: S) -> Result<Self, CacheError> {
        if chunk_bytes == 0 {
            return Err(CacheError::InvalidChunkSize);
        }
        Ok(Self {
            chunk_bytes,
            max_l1_bytes,
            l1_used_bytes: 0,
            l1: BTreeMap::new(),
            lru: VecDeque::new(),
            pinned_heads: BTreeSet::new(),
            pending_fetches: BTreeMap::new(),
            in_flight: BTreeSet::new(),
            store,
            stats: CacheStats::default(),
        })
    }

    /// Configured chunk size in bytes.
    pub fn chunk_bytes(&self) -> usize {
        self.chunk_bytes
    }

    /// Current cache statistics.
    pub fn stats(&self) -> CacheStats {
        self.stats
    }

    /// Replaces the set of pinned "hot-head" chunks (e.g. first `head_chunks` of each reachable transition).
    pub fn set_pinned_heads(&mut self, resources: &[ResourceId], head_chunks: u32) {
        self.pinned_heads.clear();
        for &res in resources {
            for idx in 0..head_chunks {
                self.pinned_heads.insert(ChunkKey {
                    resource: res,
                    chunk_index: idx,
                });
            }
        }
    }

    /// Attempts to read a chunk from L1 RAM or L2 persistent store.
    ///
    /// On a miss, queues a remote fetch at `priority` and returns `Ok(None)`. A chunk whose fetch is under way is not
    /// queued again; see [`BlockCache::fetch_failed`].
    pub fn get_or_queue(
        &mut self,
        key: ChunkKey,
        priority: FetchPriority,
    ) -> Result<Option<&[u8]>, CacheError> {
        if self.l1.contains_key(&key) {
            self.stats.l1_hits += 1;
            self.touch_lru(key);
            return Ok(self.l1.get(&key).map(Vec::as_slice));
        }

        if let Some(bytes) = self.store.get_chunk(key)? {
            self.stats.l2_hits += 1;
            self.insert_l1(key, bytes);
            return Ok(self.l1.get(&key).map(Vec::as_slice));
        }

        self.stats.misses += 1;
        self.queue_fetch(key, priority);
        Ok(None)
    }

    /// Stores a freshly fetched chunk into both L1 RAM and L2 persistent store.
    ///
    /// When the persistent store refuses it (a full disk), the error is returned and the chunk is still in RAM, so it
    /// can be played.
    pub fn ingest_chunk(&mut self, key: ChunkKey, data: Vec<u8>) -> Result<(), CacheError> {
        self.pending_fetches.remove(&key);
        self.in_flight.remove(&key);
        let stored = self.store.put_chunk(key, &data);
        self.insert_l1(key, data);
        stored
    }

    /// Says that `request` brought nothing (or only a part): its chunks that have not arrived may be queued again by the
    /// next [`BlockCache::get_or_queue`]. Without this call a failed fetch is never asked for again.
    pub fn fetch_failed(&mut self, request: &RangeRequest) {
        let chunk = self.chunk_bytes as u64;
        let first = request.offset / chunk;
        let last = (request.offset + request.len as u64).div_ceil(chunk);
        self.in_flight.retain(|k| {
            k.resource != request.resource || !(first..last).contains(&u64::from(k.chunk_index))
        });
    }

    /// Drains up to `max_requests` coalesced remote [`RangeRequest`]s ordered by priority. Each is handed out once: answer
    /// it with [`BlockCache::ingest_chunk`] for every chunk, or with [`BlockCache::fetch_failed`].
    ///
    /// The cache doesn't know how long a resource is, so the range of its last chunk can reach past the end.
    pub fn drain_coalesced_requests(&mut self, max_requests: usize) -> Vec<RangeRequest> {
        let mut by_priority: Vec<(FetchPriority, ChunkKey)> =
            self.pending_fetches.iter().map(|(&k, &p)| (p, k)).collect();
        by_priority.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut out = Vec::new();
        let mut i = 0;
        while i < by_priority.len() && out.len() < max_requests {
            let (prio, first) = by_priority[i];
            let mut end_idx = first.chunk_index;
            let mut j = i + 1;
            // Coalesce contiguous chunks of the same resource & priority
            while j < by_priority.len() {
                let (np, nk) = by_priority[j];
                if np == prio && nk.resource == first.resource && nk.chunk_index == end_idx + 1 {
                    end_idx = nk.chunk_index;
                    j += 1;
                } else {
                    break;
                }
            }
            let count = (end_idx - first.chunk_index + 1) as usize;
            out.push(RangeRequest {
                resource: first.resource,
                offset: u64::from(first.chunk_index) * self.chunk_bytes as u64,
                len: count * self.chunk_bytes,
                priority: prio,
            });
            for (_, key) in &by_priority[i..j] {
                self.pending_fetches.remove(key);
                self.in_flight.insert(*key);
            }
            i = j;
        }
        out
    }

    fn queue_fetch(&mut self, key: ChunkKey, priority: FetchPriority) {
        if self.in_flight.contains(&key) {
            return;
        }
        self.pending_fetches
            .entry(key)
            .and_modify(|existing| {
                if priority < *existing {
                    *existing = priority;
                }
            })
            .or_insert(priority);
    }

    fn touch_lru(&mut self, key: ChunkKey) {
        if let Some(pos) = self.lru.iter().position(|&k| k == key) {
            self.lru.remove(pos);
        }
        self.lru.push_back(key);
    }

    fn insert_l1(&mut self, key: ChunkKey, data: Vec<u8>) {
        if let Some(old) = self.l1.remove(&key) {
            self.l1_used_bytes = self.l1_used_bytes.saturating_sub(old.len());
        }
        self.l1_used_bytes += data.len();
        self.l1.insert(key, data);
        self.touch_lru(key);
        self.evict_if_needed(key);
    }

    fn evict_if_needed(&mut self, protect: ChunkKey) {
        let mut attempts = self.lru.len();
        while self.l1_used_bytes > self.max_l1_bytes && attempts > 0 {
            attempts -= 1;
            let Some(candidate) = self.lru.pop_front() else {
                break;
            };
            if candidate == protect || self.pinned_heads.contains(&candidate) {
                self.lru.push_back(candidate);
                continue;
            }
            if let Some(removed) = self.l1.remove(&candidate) {
                self.l1_used_bytes = self.l1_used_bytes.saturating_sub(removed.len());
                self.stats.l1_evictions += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(feature = "std"))]
    extern crate std;
    #[cfg(not(feature = "std"))]
    use std::prelude::v1::*;

    use super::*;

    #[test]
    fn hot_heads_survive_l1_eviction_and_ranges_coalesce() {
        let mut cache = BlockCache::new(4096, 8192, MemoryChunkStore::default()).unwrap();
        let theme_a = ResourceId(1);
        let bridge_ab = ResourceId(2);

        // Pin first chunk of bridge_ab as hot head
        cache.set_pinned_heads(&[bridge_ab], 1);
        cache
            .ingest_chunk(
                ChunkKey {
                    resource: bridge_ab,
                    chunk_index: 0,
                },
                vec![7u8; 4096],
            )
            .unwrap();

        // Fill L1 beyond 8192 bytes with theme_a chunks
        for idx in 0..3u32 {
            cache
                .ingest_chunk(
                    ChunkKey {
                        resource: theme_a,
                        chunk_index: idx,
                    },
                    vec![idx as u8; 4096],
                )
                .unwrap();
        }

        // Hot head must still be an L1 hit!
        let before = cache.stats().l1_hits;
        let hit = cache
            .get_or_queue(
                ChunkKey {
                    resource: bridge_ab,
                    chunk_index: 0,
                },
                FetchPriority::Critical,
            )
            .unwrap();
        assert!(hit.is_some());
        assert_eq!(cache.stats().l1_hits, before + 1);

        // Coalescing contiguous missing chunks
        assert!(
            cache
                .get_or_queue(
                    ChunkKey {
                        resource: theme_a,
                        chunk_index: 10,
                    },
                    FetchPriority::Lookahead
                )
                .unwrap()
                .is_none()
        );
        assert!(
            cache
                .get_or_queue(
                    ChunkKey {
                        resource: theme_a,
                        chunk_index: 11,
                    },
                    FetchPriority::Lookahead
                )
                .unwrap()
                .is_none()
        );
        let reqs = cache.drain_coalesced_requests(8);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].offset, 10 * 4096);
        assert_eq!(reqs[0].len, 2 * 4096);
    }

    #[test]
    fn stream_8_stem_qoa_through_block_cache_l1_l2_and_decode() {
        use scriptorium_codec::qoa::{decode_qoa, encode_qoa};

        let rate = 48_000u32;
        let frames = 20_480usize; // 4 QOA frames
        let freqs = [55.0f32, 110.0, 220.0, 330.0, 440.0, 554.37, 659.25, 880.0];
        let stems: Vec<Vec<f32>> = freqs
            .iter()
            .map(|&f| {
                (0..frames)
                    .map(|i| 0.55 * (i as f32 * f / rate as f32 * core::f32::consts::TAU).sin())
                    .collect()
            })
            .collect();
        let stem_refs: Vec<&[f32]> = stems.iter().map(Vec::as_slice).collect();
        let encoded = encode_qoa(&stem_refs, rate).unwrap();

        let chunk_bytes = 4096usize;
        let num_chunks = encoded.len().div_ceil(chunk_bytes) as u32;
        let res = ResourceId(77);

        // 1. Cold stream pass: miss -> coalesced RangeRequest -> ingest -> decode
        let mut store = MemoryChunkStore::default();
        let mut cache = BlockCache::new(chunk_bytes, 256 * 1024, store).unwrap();
        for idx in 0..num_chunks {
            assert!(
                cache
                    .get_or_queue(
                        ChunkKey {
                            resource: res,
                            chunk_index: idx,
                        },
                        FetchPriority::Critical
                    )
                    .unwrap()
                    .is_none()
            );
        }
        let reqs = cache.drain_coalesced_requests(8);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].offset, 0);

        for idx in 0..num_chunks {
            let start = (idx as usize) * chunk_bytes;
            let end = (start + chunk_bytes).min(encoded.len());
            cache
                .ingest_chunk(
                    ChunkKey {
                        resource: res,
                        chunk_index: idx,
                    },
                    encoded[start..end].to_vec(),
                )
                .unwrap();
        }
        assert_eq!(cache.stats().misses, u64::from(num_chunks));

        // 2. Warm L1 read + QOA decode
        let mut assembled_l1 = Vec::with_capacity(encoded.len());
        for idx in 0..num_chunks {
            let slice = cache
                .get_or_queue(
                    ChunkKey {
                        resource: res,
                        chunk_index: idx,
                    },
                    FetchPriority::Critical,
                )
                .unwrap()
                .expect("L1 hit");
            assembled_l1.extend_from_slice(slice);
        }
        let decoded_l1 = decode_qoa(&assembled_l1).unwrap();
        assert_eq!(cache.stats().l1_hits, u64::from(num_chunks));
        assert_eq!(decoded_l1.frames, frames);

        // 3. L2 persistent read (fresh L1 cache over populated MemoryChunkStore)
        store = cache.store;
        let mut cache_l2 = BlockCache::new(chunk_bytes, 256 * 1024, store).unwrap();
        let mut assembled_l2 = Vec::with_capacity(encoded.len());
        for idx in 0..num_chunks {
            let slice = cache_l2
                .get_or_queue(
                    ChunkKey {
                        resource: res,
                        chunk_index: idx,
                    },
                    FetchPriority::Critical,
                )
                .unwrap()
                .expect("L2 hit");
            assembled_l2.extend_from_slice(slice);
        }
        let decoded_l2 = decode_qoa(&assembled_l2).unwrap();
        assert_eq!(cache_l2.stats().l2_hits, u64::from(num_chunks));
        assert_eq!(cache_l2.stats().misses, 0);
        assert_eq!(decoded_l2.channels, decoded_l1.channels);
    }

    const fn key(resource: u64, chunk_index: u32) -> ChunkKey {
        ChunkKey {
            resource: ResourceId(resource),
            chunk_index,
        }
    }

    fn small(max_l1_chunks: usize) -> BlockCache<MemoryChunkStore> {
        BlockCache::new(4, max_l1_chunks * 4, MemoryChunkStore::default()).expect("a cache")
    }

    fn miss<S: ChunkStore>(c: &mut BlockCache<S>, k: ChunkKey, p: FetchPriority) {
        assert_eq!(c.get_or_queue(k, p), Ok(None), "{k:?}");
    }

    #[test]
    fn a_request_is_handed_out_once_until_it_fails_or_arrives() {
        let mut c = small(8);
        for i in 0..3 {
            miss(&mut c, key(1, i), FetchPriority::Lookahead);
        }
        let first = c.drain_coalesced_requests(8);
        assert_eq!(first.len(), 1);
        assert_eq!((first[0].offset, first[0].len), (0, 12));
        // The player asks again while the bytes are on their way.
        miss(&mut c, key(1, 1), FetchPriority::Critical);
        assert_eq!(c.drain_coalesced_requests(8), vec![], "already under way");
        // One chunk arrives, then the connection drops.
        c.ingest_chunk(key(1, 0), vec![1; 4]).expect("stored");
        c.fetch_failed(&first[0]);
        assert_eq!(c.drain_coalesced_requests(8), vec![], "nobody asked yet");
        miss(&mut c, key(1, 1), FetchPriority::Critical);
        miss(&mut c, key(1, 2), FetchPriority::Critical);
        let again = c.drain_coalesced_requests(8);
        assert_eq!(again.len(), 1);
        assert_eq!((again[0].offset, again[0].len), (4, 8));
    }

    #[test]
    fn a_failure_frees_its_own_range_only() {
        let mut c = small(8);
        for k in [key(1, 0), key(1, 5), key(2, 0)] {
            miss(&mut c, k, FetchPriority::Lookahead);
        }
        let all = c.drain_coalesced_requests(8);
        assert_eq!(all.len(), 3);
        c.fetch_failed(&all[0]);
        for k in [key(1, 0), key(1, 5), key(2, 0)] {
            miss(&mut c, k, FetchPriority::Lookahead);
        }
        assert_eq!(c.drain_coalesced_requests(8), vec![all[0]]);
    }

    #[test]
    fn a_failure_leaves_the_neighbour_that_another_request_brings() {
        let mut c = small(8);
        miss(&mut c, key(1, 0), FetchPriority::Critical);
        miss(&mut c, key(1, 1), FetchPriority::Lookahead);
        let both = c.drain_coalesced_requests(8);
        assert_eq!(both.len(), 2);
        c.fetch_failed(&both[0]);
        miss(&mut c, key(1, 1), FetchPriority::Critical);
        assert_eq!(c.drain_coalesced_requests(8), vec![], "still on its way");
    }

    #[test]
    fn a_chunk_that_left_ram_and_was_never_stored_is_asked_for_again() {
        let mut c = BlockCache::new(4, 4, Full).expect("a cache");
        miss(&mut c, key(1, 0), FetchPriority::Critical);
        let first = c.drain_coalesced_requests(8);
        for i in 0..2 {
            c.ingest_chunk(key(1, i), vec![5; 4])
                .expect_err("the disk is full");
        }
        miss(&mut c, key(1, 0), FetchPriority::Critical);
        assert_eq!(c.drain_coalesced_requests(8), first);
    }

    #[test]
    fn what_plays_now_comes_first_and_the_rest_waits_for_the_next_call() {
        let mut c = small(8);
        miss(&mut c, key(1, 0), FetchPriority::HotHead);
        miss(&mut c, key(2, 0), FetchPriority::Lookahead);
        miss(&mut c, key(3, 0), FetchPriority::Lookahead);
        // A chunk wanted twice keeps its more urgent priority, in either order.
        miss(&mut c, key(3, 0), FetchPriority::Critical);
        miss(&mut c, key(3, 0), FetchPriority::HotHead);
        let order = |r: Vec<RangeRequest>| r.iter().map(|r| r.resource.0).collect::<Vec<_>>();
        assert_eq!(order(c.drain_coalesced_requests(0)), vec![]);
        assert_eq!(order(c.drain_coalesced_requests(2)), vec![3, 2]);
        assert_eq!(order(c.drain_coalesced_requests(2)), vec![1]);
    }

    #[test]
    fn neighbours_join_only_within_one_resource_and_one_priority() {
        let mut c = small(8);
        miss(&mut c, key(1, 0), FetchPriority::Critical);
        miss(&mut c, key(1, 1), FetchPriority::Lookahead);
        miss(&mut c, key(1, 3), FetchPriority::Lookahead);
        miss(&mut c, key(2, 4), FetchPriority::Lookahead);
        miss(&mut c, key(9, u32::MAX), FetchPriority::HotHead);
        miss(&mut c, key(10, 0), FetchPriority::HotHead);
        let got: Vec<_> = c
            .drain_coalesced_requests(8)
            .iter()
            .map(|r| (r.resource.0, r.offset, r.len))
            .collect();
        let end = u64::from(u32::MAX) * 4;
        assert_eq!(
            got,
            [
                (1, 0, 4),
                (1, 4, 4),
                (1, 12, 4),
                (2, 16, 4),
                (9, end, 4),
                (10, 0, 4)
            ]
        );
    }

    #[test]
    fn the_least_lately_used_chunk_leaves_ram_first_and_comes_back_from_the_store() {
        let mut c = small(2);
        c.ingest_chunk(key(1, 0), vec![0; 4]).expect("stored");
        c.ingest_chunk(key(1, 1), vec![1; 4]).expect("stored");
        // Read 0, so 1 is the older one.
        assert!(
            c.get_or_queue(key(1, 0), FetchPriority::Critical)
                .expect("read")
                .is_some()
        );
        c.ingest_chunk(key(1, 2), vec![2; 4]).expect("stored");
        assert_eq!((c.l1_used_bytes, c.stats().l1_evictions), (8, 1));
        assert!(c.l1.contains_key(&key(1, 0)) && !c.l1.contains_key(&key(1, 1)));
        let back = c
            .get_or_queue(key(1, 1), FetchPriority::Critical)
            .expect("read");
        assert_eq!(back, Some(&[1u8; 4][..]));
        assert_eq!((c.stats().l2_hits, c.stats().misses), (1, 0));
        assert_eq!(c.drain_coalesced_requests(8), vec![], "nothing to download");
    }

    #[test]
    fn a_chunk_ingested_twice_is_counted_once() {
        let mut c = small(4);
        c.ingest_chunk(key(1, 0), vec![1; 4]).expect("stored");
        c.ingest_chunk(key(1, 0), vec![2; 3]).expect("stored");
        assert_eq!((c.l1_used_bytes, c.lru.len()), (3, 1));
        let now = c
            .get_or_queue(key(1, 0), FetchPriority::Critical)
            .expect("read");
        assert_eq!(now, Some(&[2u8; 3][..]));
    }

    #[test]
    fn heads_no_longer_pinned_may_leave() {
        let mut c = small(1);
        c.set_pinned_heads(&[ResourceId(1)], 1);
        c.ingest_chunk(key(1, 0), vec![1; 4]).expect("stored");
        c.ingest_chunk(key(2, 0), vec![2; 4]).expect("stored");
        assert!(c.l1.contains_key(&key(1, 0)), "pinned");
        c.set_pinned_heads(&[ResourceId(2)], 1);
        c.ingest_chunk(key(3, 0), vec![3; 4]).expect("stored");
        assert!(!c.l1.contains_key(&key(1, 0)), "no longer pinned");
        assert!(c.l1.contains_key(&key(2, 0)), "pinned now");
    }

    #[test]
    fn no_chunk_size_is_refused_in_words() {
        let refused = BlockCache::new(0, 8, MemoryChunkStore::default()).err();
        assert_eq!(refused, Some(CacheError::InvalidChunkSize));
        assert_eq!(
            CacheError::InvalidChunkSize.to_string(),
            "chunk_bytes must be > 0"
        );
    }

    /// A store on a full disk.
    struct Full;

    impl ChunkStore for Full {
        fn get_chunk(&mut self, _: ChunkKey) -> Result<Option<Vec<u8>>, CacheError> {
            Ok(None)
        }
        fn put_chunk(&mut self, _: ChunkKey, _: &[u8]) -> Result<(), CacheError> {
            Err(CacheError::Backend("disk full".to_owned()))
        }
    }

    #[test]
    fn a_full_disk_is_said_and_the_sound_still_plays_from_ram() {
        let mut c = BlockCache::new(4, 16, Full).expect("a cache");
        let refused = c
            .ingest_chunk(key(1, 0), vec![5; 4])
            .expect_err("the disk is full");
        assert_eq!(refused.to_string(), "cache backend error: disk full");
        let played = c
            .get_or_queue(key(1, 0), FetchPriority::Critical)
            .expect("read");
        assert_eq!(played, Some(&[5u8; 4][..]));
    }
}
