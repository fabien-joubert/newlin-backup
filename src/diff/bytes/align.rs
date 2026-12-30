use super::*;

// Keep two windows so compacting a non-final input always follows at least WINDOW bytes
// of progress. Lookahead is independent of decoder stripes and external read boundaries.
const WINDOW: usize = 16 * 1024;
const ANCHOR: usize = 8;
#[cfg(test)]
thread_local! {
    pub(super) static SEARCH_STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
struct Buffer {
    data: crypto::Plain,
    start: usize,
    end: usize,
    eof: bool,
    offset: u64,
}
impl Buffer {
    fn new() -> Self {
        Self {
            data: Zeroizing::new(vec![0; 2 * WINDOW]),
            start: 0,
            end: 0,
            eof: false,
            offset: 0,
        }
    }
    fn peek(&mut self, input: &mut impl Read) -> Result<&[u8]> {
        if !self.eof && self.end - self.start < WINDOW {
            self.data.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
            while self.end < self.data.len() {
                let read = input.read(&mut self.data[self.end..])?;
                if read == 0 {
                    self.eof = true;
                    break;
                }
                self.end += read;
            }
        }
        Ok(&self.data[self.start..self.end.min(self.start + WINDOW)])
    }
    fn advance(&mut self, count: usize) -> Result<()> {
        self.start += count;
        self.offset = self
            .offset
            .checked_add(count as u64)
            .ok_or_else(|| invalid("file offset overflow"))?;
        Ok(())
    }
}

#[test]
fn offsets_cross_four_gib_without_wrapping() {
    let mut buffer = Buffer::new();
    buffer.offset = u64::from(u32::MAX) - 2;
    buffer.advance(4).unwrap();
    assert_eq!(buffer.offset, (1u64 << 32) + 1);
    buffer.offset = u64::MAX;
    assert!(buffer.advance(1).is_err());
}

// One candidate per bucket, never a collision chain. Positions from older windows
// are ignored unless already visited in this search. Always compare actual bytes.
struct Anchors(Vec<u16>);
impl Anchors {
    fn new() -> Self {
        Self(vec![0; WINDOW])
    }
    fn slot(&mut self, bytes: &[u8]) -> &mut u16 {
        let word = u64::from_le_bytes(bytes[..ANCHOR].try_into().expect("full anchor"));
        let hash = word.wrapping_mul(0x9e3779b97f4a7c15);
        &mut self.0[(hash >> (64 - WINDOW.ilog2())) as usize]
    }
}

// Advance both searches in lockstep. Every probe is constant cost and a match at
// radius k consumes at least k bytes total. Failure consumes at least half the
// longest window. Repetition and collisions can affect precision but never equality.
fn realign(a: &[u8], b: &[u8], left: &mut Anchors, right: &mut Anchors) -> (usize, usize, bool) {
    if a.is_empty() || b.is_empty() {
        return (a.len(), b.len(), false);
    }
    let mut fallback = None;
    for k in 0..a.len().max(b.len()) {
        #[cfg(test)]
        SEARCH_STEPS.set(SEARCH_STEPS.get() + 1);
        let x = a.get(k..).unwrap_or_default();
        let y = b.get(k..).unwrap_or_default();
        if k > 0 {
            // Prefer a long unchanged run, including a short run that reaches EOF.
            // Retain a nearby single-byte match for interleaved short edits.
            for (p, q, i, j) in [(x, y, k, k), (a, y, 0, k), (x, b, k, 0)] {
                let n = ANCHOR.min(p.len()).min(q.len());
                if n > 0 && p[0] == q[0] {
                    if p[..n] == q[..n] && (n == ANCHOR || p.len() == q.len()) {
                        return (i, j, false);
                    }
                    if k <= ANCHOR && (i == j || n == 1 || p[1] == q[1]) {
                        fallback.get_or_insert((i, j, false));
                    }
                }
            }
            if let Some(step) = fallback {
                return step;
            }
        }
        if x.len() >= ANCHOR {
            let j = usize::from(*right.slot(x));
            if j < k && b.get(j..j + ANCHOR) == Some(&x[..ANCHOR]) {
                return (k, j, false);
            }
            *left.slot(x) = k as u16;
        }
        if y.len() >= ANCHOR {
            let i = usize::from(*left.slot(y));
            if i < k && a.get(i..i + ANCHOR) == Some(&y[..ANCHOR]) {
                return (i, k, false);
            }
            *right.slot(y) = k as u16;
        }
    }
    if a.len().max(b.len()) < WINDOW {
        // Both tails fit. A common suffix may be shorter than an anchor and start
        // at different offsets. Inspect a fixed number of bytes, even at EOF.
        let suffix = a
            .iter()
            .rev()
            .zip(b.iter().rev())
            .take(ANCHOR)
            .take_while(|(l, r)| l == r)
            .count();
        return (a.len() - suffix, b.len() - suffix, false);
    }
    (a.len().min(WINDOW / 2), b.len().min(WINDOW / 2), true)
}

pub(super) fn compare(
    a: &mut impl Read,
    b: &mut impl Read,
    bytes: DiffBytes,
    mut visit: impl FnMut(ByteChange<'_>) -> Result<()>,
) -> Result<u64> {
    let (mut left, mut right) = (Buffer::new(), Buffer::new());
    let (mut la, mut ra) = (Anchors::new(), Anchors::new());
    let mut changes = 0u64;
    loop {
        let (lo, ro) = (left.offset, right.offset);
        let x = left.peek(a)?;
        let y = right.peek(b)?;
        if x.is_empty() && y.is_empty() {
            return Ok(changes);
        }
        let common = x.iter().zip(y).take_while(|(l, r)| l == r).count();
        if common != 0 {
            left.advance(common)?;
            right.advance(common)?;
            continue;
        }
        let (i, j, coarse) = realign(x, y, &mut la, &mut ra);
        debug_assert!(i + j > 0);
        let kind = if i == 0 {
            ChangeKind::Added
        } else if j == 0 {
            ChangeKind::Removed
        } else {
            ChangeKind::Modified
        };
        visit(ByteChange {
            kind,
            left: ByteRange {
                offset: lo,
                length: i as u64,
            },
            right: ByteRange {
                offset: ro,
                length: j as u64,
            },
            coarse,
            bytes: (bytes == DiffBytes::Include).then_some((&x[..i], &y[..j])),
        })?;
        changes = changes
            .checked_add(1)
            .ok_or_else(|| invalid("too many changes"))?;
        left.advance(i)?;
        right.advance(j)?;
    }
}
