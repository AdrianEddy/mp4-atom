//! The `iloc` decoder sizes what it allocates by the bytes its box holds, never
//! by the counts the box states: a box stating 65535 extents or a million
//! items, with few or none of them present, is refused having allocated next
//! to nothing. Measured with a counting allocator, so this binary holds this
//! one test, and a broken bound costs at most 48 MB and fails an assertion.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use mp4_atom::{Decode, Error, Iloc};

/// The system allocator, counting the bytes live and their peak.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(live, Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The decode of `iloc`, and the most bytes it had live at once.
fn decode_peak(iloc: &[u8]) -> (Result<Iloc, Error>, usize) {
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    let decoded = Iloc::decode(&mut &iloc[..]);
    (decoded, PEAK.load(Relaxed) - base)
}

/// An `iloc` of `version` with the size nibbles `sizes` around `body`.
fn iloc(version: u8, sizes: [u8; 2], body: &[u8]) -> Vec<u8> {
    let mut out = ((12 + 2 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(b"iloc");
    out.extend_from_slice(&[version, 0, 0, 0]);
    out.extend_from_slice(&sizes);
    out.extend_from_slice(body);
    out
}

#[test]
fn an_iloc_allocates_no_more_than_its_bytes_hold() {
    const BOUND: usize = 1024;
    // Version 2 items of 10 bytes each: an `item_ID`, then `construction_method`,
    // `data_reference_index` and `extent_count` all 0 (no base offset).
    let mut hundred_items = 1_000_000u32.to_be_bytes().to_vec();
    for id in 1..=100u32 {
        hundred_items.extend_from_slice(&id.to_be_bytes());
        hundred_items.extend_from_slice(&[0; 6]);
    }
    let cases = [
        (
            "one item stating 65535 extents of 8 bytes, none present (1.5 MiB as stated)",
            iloc(0, [0x44, 0x00], &[0, 1, 0, 1, 0, 0, 0xFF, 0xFF]),
        ),
        (
            "a million items stated, none present (48 MB as stated)",
            iloc(2, [0x44, 0x00], &1_000_000u32.to_be_bytes()),
        ),
        (
            "one item of 65535 extents of no bytes (1.5 MiB as stated)",
            iloc(1, [0x00, 0x00], &[0, 1, 0, 1, 0, 0, 0, 0, 0xFF, 0xFF]),
        ),
        (
            "a million items stated, 100 present (refused before a table for the 100)",
            iloc(2, [0x44, 0x00], &hundred_items),
        ),
    ];
    for (what, bytes) in cases {
        let (decoded, peak) = decode_peak(&bytes);
        assert!(decoded.is_err(), "{what}: decoded");
        assert!(peak < BOUND, "{what}: {peak} bytes allocated");
    }
}
