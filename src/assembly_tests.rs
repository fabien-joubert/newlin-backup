use super::{Block, Extent, Sink, consume, finish};

impl Block for &[u8] {
    fn bytes(&self) -> &[u8] {
        self
    }
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    fail_at: Option<usize>,
    flush_error: bool,
    flushes: u32,
}

impl Sink for Output {
    type Error = &'static str;

    fn invalid(&self, reason: &'static str) -> Self::Error {
        reason
    }

    fn emit(&mut self, _: &[u8], bytes: &[u8]) -> Result<(), Self::Error> {
        if self.fail_at == Some(self.bytes.len()) {
            return Err("write failed");
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.flushes += 1;
        if self.flush_error {
            Err("flush failed")
        } else {
            Ok(())
        }
    }
}

fn extent(start: u64, end: u64) -> Extent<&'static [u8]> {
    Extent {
        part: b"reference",
        start,
        end,
    }
}

#[test]
fn all_splits_preserve_order_and_repeated_binary_content() {
    // All cuts of five blocks into contiguous stripes, including a short tail.
    let refs = [
        extent(0, 2),
        extent(2, 4),
        extent(4, 6),
        extent(6, 9),
        extent(9, 10),
    ];
    let blocks: [&[u8]; 5] = [b"\0\xff", b"ab", b"\0\xff", b"xyz", b"!"];
    let saved = b"\0\xffab\0\xffxyz!";
    for mask in 0..16 {
        let mut out = Output::default();
        let mut pos = 0;
        let mut lo = 0;
        for hi in 1..=refs.len() {
            if hi == refs.len() || mask & (1 << (hi - 1)) != 0 {
                pos = consume(&mut out, pos, 10, &refs[lo..hi], &blocks[lo..hi]).unwrap();
                assert_eq!(out.bytes, &saved[..pos as usize]);
                lo = hi;
            }
        }
        finish(&mut out, pos, 10, &[3; 32], &[3; 32]).unwrap();
        assert_eq!(&out.bytes, saved);
        assert_eq!(out.flushes, 1);
    }
}

#[test]
fn mismatched_counts_are_rejected_before_output() {
    let mut out = Output::default();
    let a: &[u8] = b"a";
    assert!(consume(&mut out, 0, 1, &[extent(0, 1)], &[]).is_err());
    assert!(consume(&mut out, 0, 1, &[extent(0, 1)], &[a, a]).is_err());
    assert!(consume(&mut out, 1, 0, &[], &[] as &[&[u8]]).is_err());
    assert!(out.bytes.is_empty());
}

#[test]
fn gaps_replays_empty_blocks_and_size_errors_stop_at_the_prefix() {
    let mut out = Output::default();
    let pos = consume(&mut out, 0, 4, &[extent(0, 2)], &[b"ab"]).unwrap();
    for (lo, hi, bytes) in [
        (3, 4, &b"d"[..]),
        (0, 2, b"ab"),
        (2, 2, b""),
        (2, 5, b"cde"),
        (2, 4, b"c"),
        (2, 3, b"cd"),
    ] {
        assert!(consume(&mut out, pos, 4, &[extent(lo, hi)], &[bytes]).is_err());
        assert_eq!(out.bytes, b"ab");
    }
    assert!(finish(&mut out, pos, 4, &[0; 32], &[0; 32]).is_err());
    assert_eq!(out.flushes, 0);
}

#[test]
fn plausible_size_cannot_hide_a_gap() {
    let mut out = Output::default();
    let pos = consume(&mut out, 0, 4, &[extent(0, 2)], &[b"ab"]).unwrap();
    // Two bytes would reach EOF from the cursor. The reference actually
    // starts one byte later. A length check alone would let this pass.
    assert!(consume(&mut out, pos, 4, &[extent(3, 4)], &[b"cd"]).is_err());
    assert_eq!(out.bytes, b"ab");
}

#[test]
fn high_offsets_do_not_wrap() {
    let mut out = Output::default();
    let hi = u64::MAX;
    let pos = consume(&mut out, hi - 1, hi, &[extent(hi - 1, hi)], &[b"x"]).unwrap();
    assert_eq!(pos, hi);
    assert!(consume(&mut out, pos, hi, &[extent(hi, 0)], &[b"!"]).is_err());
    assert_eq!(out.bytes, b"x");
}

#[test]
fn empty_file_and_every_digest_byte_are_checked() {
    let mut out = Output::default();
    let expected = [0x55; 32];
    for i in 0..32 {
        let mut digest = expected;
        digest[i] ^= 1;
        assert!(finish(&mut out, 0, 0, &expected, &digest).is_err());
    }
    assert!(finish(&mut out, 0, 0, &expected, &[0x55; 31]).is_err());
    assert!(finish(&mut out, 0, 0, &expected, &[0x55; 33]).is_err());
    assert_eq!(out.flushes, 0);
    finish(&mut out, 0, 0, &expected, &expected).unwrap();
    assert_eq!(out.flushes, 1);
    assert!(out.bytes.is_empty());
}

#[test]
fn propagate_write_and_flush_errors() {
    let mut out = Output {
        fail_at: Some(1),
        ..Output::default()
    };
    let refs = [extent(0, 1), extent(1, 2)];
    assert_eq!(
        consume(&mut out, 0, 2, &refs, &[b"x", b"y"]),
        Err("write failed")
    );
    assert_eq!(out.bytes, b"x");
    out.flush_error = true;
    assert_eq!(
        finish(&mut out, 1, 1, &[5; 32], &[5; 32]),
        Err("flush failed")
    );
    assert_eq!(out.flushes, 1);
}
