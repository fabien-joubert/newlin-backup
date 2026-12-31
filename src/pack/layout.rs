//! V3 page layout. Verify this same module with scripts/check-entries.py.
//! Only the standalone verifier enables the specification attributes.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const WIDTH: usize = 112;
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const ENTRY: usize = WIDTH + 8;
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const FANOUT: usize = 512;
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MAX_BLOCK: u64 = 4 * 1024 * 1024;

#[cfg(verus_keep_ghost)]
verus! {
// Independent base-256 definition of the first eight bytes.
spec fn offset(row: [u8; ENTRY]) -> int {
    let a = row[0] as int * 256 + row[1] as int;
    let b = a * 256 + row[2] as int;
    let c = b * 256 + row[3] as int;
    let d = c * 256 + row[4] as int;
    let e = d * 256 + row[5] as int;
    let f = e * 256 + row[6] as int;
    f * 256 + row[7] as int
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == offset(*row)))]
pub(crate) fn end(row: &[u8; ENTRY]) -> u64 {
    // Verus cannot reason about u64::from_be_bytes. Use shifts and ORs
    // so the optimizer can still emit a single load and byte reversal.
    let a = row[0] as u64;
    let b = row[1] as u64;
    let c = row[2] as u64;
    let d = row[3] as u64;
    let e = row[4] as u64;
    let f = row[5] as u64;
    let g = row[6] as u64;
    let h = row[7] as u64;
    let r = (a << 56) | (b << 48) | (c << 40) | (d << 32) | (e << 24) | (f << 16) | (g << 8) | h;
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(r == a * 72057594037927936 + b * 281474976710656 + c * 1099511627776
            + d * 4294967296 + e * 16777216 + f * 65536 + g * 256 + h) by (bit_vector)
            requires
                a <= 255, b <= 255, c <= 255, d <= 255,
                e <= 255, f <= 255, g <= 255, h <= 255,
                r == ((a << 56) | (b << 48) | (c << 40) | (d << 32)
                     | (e << 24) | (f << 16) | (g << 8) | h);
    }
    r
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn previous(rows: Seq<[u8; ENTRY]>, i: int, start: u64) -> int {
    if i == 0 { start as int } else { offset(rows[i-1]) }
}

spec fn valid_piece(rows: Seq<[u8; ENTRY]>, i: int, depth: u8,
                    start: u64, limit: u64) -> bool {
    let len = offset(rows[i]) - previous(rows, i, start);
    &&& 0 < len
    &&& offset(rows[i]) <= limit
    &&& depth == 0 ==> len <= 4194304
}

// Positive adjacent extents starting at start, ending exactly at limit.
spec fn valid(rows: Seq<[u8; ENTRY]>, tail: usize, depth: u8,
              start: u64, limit: u64) -> bool {
    &&& ENTRY == 120
    &&& depth <= 8
    &&& tail == 0
    &&& rows.len() <= 512
    &&& (rows.len() == 0 ==> depth == 0 && start == 0 && limit == 0)
    &&& (forall|i: int| 0 <= i < rows.len() ==> #[trigger] valid_piece(rows, i, depth, start, limit))
    &&& previous(rows, rows.len() as int, start) == limit
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_ok() == valid(rows@, tail, depth, start, limit),
        r.is_ok() ==> r.unwrap()@ == rows@,
))]
fn check(
    rows: &[[u8; ENTRY]],
    tail: usize,
    depth: u8,
    start: u64,
    limit: u64,
) -> Result<&[[u8; ENTRY]], &'static str> {
    if depth > 8
        || tail != 0
        || rows.len() > FANOUT
        || (rows.is_empty() && (depth != 0 || start != 0 || limit != 0))
    {
        return Err("invalid reference count");
    }
    let mut pos = start;
    let mut i = 0;
    // The accepted prefix ends at pos. Each step consumes one row.
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= rows.len(),
            pos == previous(rows@, i as int, start),
            forall|j: int| 0 <= j < i ==> #[trigger] valid_piece(rows@, j, depth, start, limit),
        decreases rows.len() - i
    ))]
    while i < rows.len() {
        let next = end(&rows[i]);
        if next <= pos || next > limit || (depth == 0 && next - pos > MAX_BLOCK) {
            #[cfg(verus_keep_ghost)]
            proof! { assert(!valid_piece(rows@, i as int, depth, start, limit)); }
            return Err("invalid logical extent");
        }
        pos = next;
        i += 1;
    }
    if pos != limit {
        return Err("incomplete logical extents");
    }
    Ok(rows)
}

// Standard-library slice splitting and pointer identity are tested in Rust.
// The verifier sees the rows and the exact trailing byte count.
pub(crate) fn entries(
    refs: &[u8],
    depth: u8,
    (start, limit): (u64, u64),
) -> Result<&[[u8; ENTRY]], &'static str> {
    let (rows, tail) = refs.as_chunks::<ENTRY>();
    check(rows, tail.len(), depth, start, limit)
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
