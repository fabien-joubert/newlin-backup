//! Length checks shared by known-size input streams and the filesystem scanner.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// Permit one extra byte to distinguish an exact end from a longer source.
// Add only after proving the result fits, even for u64::MAX on 32-bit hosts.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r <= capacity,
        r as int == if capacity <= remaining { capacity as int } else { remaining + 1 },
))]
pub(crate) fn limit(remaining: u64, capacity: usize) -> usize {
    if remaining < capacity as u64 {
        remaining as usize + 1
    } else {
        capacity
    }
}

// A zero-byte read from a nonempty buffer means EOF. Successful reads
// conserve the declared length, so the extra byte can never enter a pack.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_some() == (read <= remaining && (read > 0 || remaining == 0)),
        r.is_some() ==> r.unwrap() + read == remaining,
))]
pub(crate) fn advance(remaining: u64, read: usize) -> Option<u64> {
    let n = read as u64;
    if n > remaining || (n == 0 && remaining != 0) {
        return None;
    }
    Some(remaining - n)
}

#[cfg(test)]
#[path = "length_tests.rs"]
mod tests;
