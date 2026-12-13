//! Allocation bound for rejecting an over-cap Footer Payload in the in-memory
//! reader. This file holds one test because the counting allocator is global
//! to the test binary; a second test running in parallel would pollute it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use qzt::{QztError, QztReader, ResourceLimits, WriterOptions, pack_bytes};

struct Meter;

static LARGEST: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

// Measuring allocations needs a global allocator, which is an unsafe trait.
// SAFETY: every call forwards to `System` with the caller's layout unchanged;
// the counters only observe sizes.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LARGEST.fetch_max(layout.size(), Ordering::SeqCst);
        TOTAL.fetch_add(layout.size(), Ordering::SeqCst);
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage -- test-only allocator forwarding to System unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage -- test-only allocator forwarding to System unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LARGEST.fetch_max(new_size, Ordering::SeqCst);
        TOTAL.fetch_add(new_size, Ordering::SeqCst);
        // nosemgrep: rust.lang.security.unsafe-usage.unsafe-usage -- test-only allocator forwarding to System unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Meter = Meter;

const HEADER_LEN: usize = 128;
const TRAILER_LEN: usize = 64;
// Generous ceiling for the fixed-size header/trailer work done before the
// cap check; anything input-sized is four orders of magnitude above it.
const ALLOCATION_BOUND: usize = 64 * 1024;

/// A real Header followed by `payload_len` filler bytes and a Trailer that
/// declares exactly that Footer Payload range.
fn over_cap_input(payload_len: usize) -> Vec<u8> {
    let seed = pack_bytes(b"error\n", WriterOptions::default()).expect("pack seed");
    let mut trailer = seed[seed.len() - TRAILER_LEN..].to_vec();
    trailer[16..24].copy_from_slice(&(HEADER_LEN as u64).to_le_bytes());
    trailer[24..32].copy_from_slice(&(payload_len as u64).to_le_bytes());
    trailer[32..].fill(0);
    let mut input = seed[..HEADER_LEN].to_vec();
    input.resize(HEADER_LEN + payload_len, b'A');
    input.extend_from_slice(&trailer);
    input
}

fn measure(open: impl FnOnce() -> Option<QztError>) -> (Option<QztError>, usize, usize) {
    LARGEST.store(0, Ordering::SeqCst);
    TOTAL.store(0, Ordering::SeqCst);
    let error = open();
    (
        error,
        LARGEST.load(Ordering::SeqCst),
        TOTAL.load(Ordering::SeqCst),
    )
}

#[test]
fn over_cap_footer_payload_is_rejected_without_copying_the_input() {
    let cap = ResourceLimits::default().max_index_block_size;
    let payload_len = usize::try_from(cap).expect("cap fits usize") + 1;
    let input = over_cap_input(payload_len);

    let (open, open_largest, open_total) = measure(|| QztReader::open(&input).err());
    let limits = ResourceLimits::default();
    let (with_limits, limits_largest, limits_total) =
        measure(|| QztReader::open_with_limits(&input, limits).err());

    eprintln!(
        "input={} open: largest={open_largest} total={open_total}; \
         open_with_limits: largest={limits_largest} total={limits_total}",
        input.len()
    );
    assert_eq!(open, Some(QztError::ResourceLimitExceeded));
    assert_eq!(with_limits, Some(QztError::ResourceLimitExceeded));
    // Control: the meter sees the owned copy a successful open makes.
    let valid = pack_bytes(b"error\n", WriterOptions::default()).expect("pack valid");
    let (valid_open, valid_largest, _) = measure(|| QztReader::open(&valid).err());
    assert_eq!(valid_open, None);
    assert!(valid_largest >= valid.len(), "the meter counts allocations");

    for total in [open_total, limits_total] {
        assert!(
            total <= ALLOCATION_BOUND,
            "rejecting a {}-byte input allocated {total} bytes",
            input.len()
        );
    }
}
