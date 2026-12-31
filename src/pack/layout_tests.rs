use super::{end, entries};

// Use the wire format, independently of the validator's constants and decoder.
fn page(ends: impl IntoIterator<Item = u64>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for x in ends {
        bytes.extend(x.to_be_bytes());
        bytes.extend([0xa5; 112]);
    }
    bytes
}

#[test]
fn empty_only_at_origin_on_a_leaf() {
    assert!(entries(&[], 0, (0, 0)).unwrap().is_empty());
    assert!(entries(&[], 1, (0, 0)).is_err());
    assert!(entries(&[], 0, (1, 1)).is_err());
    assert!(entries(&[], 0, (0, 1)).is_err());
}

#[test]
fn reject_every_partial_row() {
    let bytes = page([1, 2]);
    for n in 1..120 {
        assert!(entries(&bytes[..n], 0, (0, 0)).is_err());
        assert!(entries(&bytes[..120 + n], 0, (0, 1)).is_err());
    }
}

#[test]
fn fanout_and_depth_boundaries() {
    for n in [511, 512, 513] {
        let bytes = page(1..=n);
        for depth in [0, 1, 8, 9, u8::MAX] {
            let result = entries(&bytes, depth, (0, n));
            assert_eq!(result.is_ok(), n <= 512 && depth <= 8, "{n} {depth}");
        }
    }
}

#[test]
fn require_progress_and_exact_final_endpoint() {
    let bounds = (3, 9);
    assert!(entries(&page([4, 8, 9]), 0, bounds).is_ok());
    for ends in [
        [3, 5, 9],  // zero length at start
        [4, 4, 9],  // zero length inside
        [7, 6, 9],  // reversal
        [5, 7, 8],  // missing suffix
        [5, 7, 10], // past the limit
    ] {
        assert!(entries(&page(ends), 0, bounds).is_err(), "{ends:?}");
    }
    assert!(entries(&page([2]), 1, (3, 2)).is_err());
}

#[test]
fn size_limit_is_inclusive_and_applies_to_leaf_deltas_only() {
    let max = 4_194_304;
    let start = u64::MAX - max - 1;
    assert!(entries(&page([start + max, u64::MAX]), 0, (start, u64::MAX)).is_ok());
    let bytes = page([u64::MAX]);
    assert!(entries(&bytes, 0, (start, u64::MAX)).is_err());
    assert!(entries(&bytes, 1, (start, u64::MAX)).is_ok());
}

#[test]
fn big_endian_preserves_high_bits_and_returns_the_original_rows() {
    let x = 0x0123_4567_89ab_cdef;
    let bytes = page([x, x + 1]);
    let rows = entries(&bytes, 0, (x - 1, x + 1)).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(end(&rows[0]), x);
    assert_eq!(end(&rows[1]), x + 1);
    assert_eq!(rows[0].as_ptr(), bytes.as_ptr());
    assert_eq!(rows.as_flattened(), &bytes);
    let at = 1u64 << 32;
    assert!(entries(&page([at, at + 1]), 0, (at - 1, at + 1)).is_ok());
}

#[test]
fn leaf_length_cannot_wrap_to_a_short_u32() {
    // A one-row description of 4 GiB + 1 needs only 120 bytes in memory.
    let len = (1u64 << 32) + 1;
    let bytes = page([len]);
    assert!(entries(&bytes, 0, (0, len)).is_err());
    assert!(entries(&bytes, 1, (0, len)).is_ok());
}
