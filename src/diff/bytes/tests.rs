use super::*;

// A non-seekable reader with arbitrary packet boundaries.
struct Short<'a>(&'a [u8], usize);
impl Read for Short<'_> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = out.len().min(self.1);
        self.0.read(&mut out[..n])
    }
}
fn replay(a: &[u8], b: &[u8], chunk: usize) -> Result<Vec<(ByteRange, ByteRange)>> {
    let (mut l, mut r) = (Short(a, chunk), Short(b, chunk + 1));
    let mut edits = vec![];
    let mut result = Vec::new();
    let mut next = 0;
    let count = align::compare(&mut l, &mut r, DiffBytes::Include, |edit| {
        let (old, new) = edit.bytes.unwrap();
        let start = edit.left.offset as usize;
        assert!(start >= next);
        assert!(edit.left.length + edit.right.length > 0);
        result.extend_from_slice(&a[next..start]);
        assert_eq!(edit.right.offset as usize, result.len());
        next = start + edit.left.length as usize;
        assert_eq!(old, &a[start..next]);
        assert_eq!(new.len() as u64, edit.right.length);
        assert!(old.len() <= 16 * 1024 && new.len() <= 16 * 1024);
        result.extend_from_slice(new);
        edits.push((edit.left, edit.right));
        Ok(())
    })?;
    assert_eq!(edits.len(), count as usize);
    assert!(l.0.is_empty() && r.0.is_empty());
    result.extend_from_slice(&a[next..]);
    assert_eq!(result, b);
    Ok(edits)
}
#[test]
fn arbitrary_binary_replay_and_read_boundaries() -> Result<()> {
    let mut seed = 421u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as u8
    };
    for i in 0..256 {
        let a: Vec<_> = (0..i).map(|_| next() % 7).collect();
        let mut b = a.clone();
        for _ in 0..10 {
            let at = usize::from(next()) % (b.len() + 1);
            let end = (at + usize::from(next() % 5)).min(b.len());
            b.splice(at..end, (0..next() % 6).map(|_| next() % 7));
        }
        assert_eq!(replay(&a, &b, 1)?, replay(&a, &b, 4096)?);
    }
    for (a, b) in [
        (&[][..], &[][..]),
        (b"", b"\x00\xff"),
        (b"\x80", b""),
        (b"AAA", b"AA"),
        (b"\r\n", b"\n"),
    ] {
        replay(a, b, 1)?;
    }
    let a: Vec<_> = (0..131072).map(|_| next()).collect();
    for size in [1, 9, 511, 16375, 16384, 60000] {
        let mut b = a.clone();
        b.splice(32767..32767, std::iter::repeat_n(0, size));
        let ranges = replay(&a, &b, 97)?;
        assert_eq!(ranges, replay(&a, &b, 32768)?);
        if size < 16384 {
            assert_eq!(ranges.len(), 1, "{size}");
            assert_eq!(ranges[0].0.length, 0);
            assert_eq!(ranges[0].1.length, size as u64);
        }
    }
    Ok(())
}
#[test]
fn preserve_short_matching_runs_and_unequal_suffixes() -> Result<()> {
    let shifted = replay(b"AAA", b"XAAA", 1)?;
    assert_eq!(shifted.len(), 1);
    assert_eq!(
        shifted[0].0,
        ByteRange {
            offset: 0,
            length: 0
        }
    );
    assert_eq!(
        shifted[0].1,
        ByteRange {
            offset: 0,
            length: 1
        }
    );
    let pairs = replay(b"ABCDEFG", b"AXCDEYG", 3)?;
    assert_eq!(pairs.len(), 2);
    assert_eq!(
        pairs[0].0,
        ByteRange {
            offset: 1,
            length: 1
        }
    );
    assert_eq!(
        pairs[1].0,
        ByteRange {
            offset: 5,
            length: 1
        }
    );
    let suffix = replay(b"ABCD", b"AXYZCD", 2)?;
    assert_eq!(
        suffix,
        [(
            ByteRange {
                offset: 1,
                length: 1
            },
            ByteRange {
                offset: 1,
                length: 3
            }
        )]
    );
    Ok(())
}

#[test]
fn bounded_work_on_repetitions() -> Result<()> {
    let a = b"abababab".repeat(24000);
    let b = b"abbbabab".repeat(24000);
    align::SEARCH_STEPS.set(0);
    replay(&a, &b, 5)?;
    assert!(align::SEARCH_STEPS.get() <= 2 * (a.len() + b.len()) as u64);
    align::SEARCH_STEPS.set(0);
    let mut coarse = false;
    let mut l = io::repeat(0).take(5 * 16384);
    let mut r = io::repeat(1).take(5 * 16384);
    let n = align::compare(&mut l, &mut r, DiffBytes::Positions, |edit| {
        coarse |= edit.coarse;
        assert!(edit.bytes.is_none());
        Ok(())
    })?;
    assert!(coarse && n <= 10);
    assert!(align::SEARCH_STEPS.get() <= 10 * 16384);
    Ok(())
}

#[test]
fn check_external_length_even_for_empty_files() -> Result<()> {
    copy_external(io::empty(), 0, &mut io::sink())?;
    assert!(copy_external(io::empty(), 1, &mut io::sink()).is_err());
    let mut out = vec![];
    assert!(copy_external(io::repeat(7), 0, &mut out).is_err());
    assert_eq!(out, [7]);
    Ok(())
}

#[cfg(not(debug_assertions))]
#[test]
fn stream_past_four_gib_with_constant_storage() -> Result<()> {
    let n = (1u64 << 32) + 7;
    let mut left = io::repeat(0).take(n);
    let mut right = io::repeat(0).take(n).chain(&b"x"[..]);
    let changes = align::compare(&mut left, &mut right, DiffBytes::Include, |edit| {
        assert_eq!(
            edit.right,
            ByteRange {
                offset: n,
                length: 1
            }
        );
        assert_eq!(edit.kind, ChangeKind::Added);
        Ok(())
    })?;
    assert_eq!(changes, 1);
    Ok(())
}

#[test]
fn cancellation_and_late_error_drop_both_producers() -> Result<()> {
    fn failing() -> DiffFile<'static> {
        DiffFile(Box::new(|out| {
            out.write_all(&vec![4; 65536])?;
            Err(invalid("last block failed"))
        }))
    }
    fn good() -> DiffFile<'static> {
        DiffFile(Box::new(|out| {
            for _ in 0..8 {
                out.write_all(&[5; 16384])?;
            }
            Ok(DiffSide::default())
        }))
    }
    let mut seen = 0;
    let e = diff_files(failing(), good(), DiffBytes::Positions, |_| {
        seen += 1;
        Ok(())
    })
    .unwrap_err();
    assert!(seen > 0);
    assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    assert!(e.to_string().contains("left input"));
    let mut calls = 0;
    let e = diff_files(good(), failing(), DiffBytes::Include, |_| {
        calls += 1;
        Err(io::ErrorKind::Interrupted.into())
    })
    .unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    assert_eq!(calls, 1);
    Ok(())
}
