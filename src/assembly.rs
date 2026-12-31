//! Ordered assembly of a full V3 restore. The same functions are compiled
//! by Cargo and checked as a standalone module by Verus. The logical byte
//! sequences only exist during verification, never in the restore process.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// Interface contracts. Real buffers and I/O are connected in file.rs.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Block {
    #[cfg(verus_keep_ghost)]
    verus! { uninterp spec fn model(&self) -> Seq<u8>; }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r@ == self.model()))]
    fn bytes(&self) -> &[u8];
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Sink {
    type Error;

    #[cfg_attr(verus_keep_ghost, verus_spec())]
    fn invalid(&self, reason: &'static str) -> Self::Error;

    #[cfg(verus_keep_ghost)]
    verus! { uninterp spec fn flushes(&self) -> nat; }

    // Ghost history of failed calls to emit or flush. This lets us verify
    // that well-formed input cannot be refused if the sink succeeds.
    #[cfg(verus_keep_ghost)]
    verus! { uninterp spec fn failures(&self) -> nat; }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            r.is_ok() == (final(self).failures() == old(self).failures()),
            r.is_ok() ==> final(self).trace() == old(self).trace()
                && final(self).flushes() == old(self).flushes() + 1
    ))]
    fn flush(&mut self) -> Result<(), Self::Error>;

    // Only the bytes accepted during this restore. Errors may leave a prefix.
    #[cfg(verus_keep_ghost)]
    verus! { uninterp spec fn trace(&self) -> Seq<u8>; }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            r.is_ok() == (final(self).failures() == old(self).failures()),
            r.is_ok() ==> final(self).trace() == old(self).trace() + bytes@
    ))]
    fn emit(&mut self, part: &[u8], bytes: &[u8]) -> Result<(), Self::Error>;
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Extent<B> {
    pub part: B,
    pub start: u64,
    pub end: u64,
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn cursor<B>(refs: Seq<Extent<B>>, base: u64, n: int) -> u64 {
    if n == 0 { base } else { refs[n - 1].end }
}

spec fn linked<B: Block>(refs: Seq<Extent<B>>, data: Seq<B>, base: u64, length: u64, i: int) -> bool {
    let r = refs[i];
    &&& r.start == cursor(refs, base, i)
    &&& r.start < r.end <= length
    &&& data[i].model().len() == r.end - r.start
}

// A logical sequence for reasoning about output, erased from executable code.
spec fn emitted<B: Block>(prior: Seq<u8>, data: Seq<B>, n: nat) -> Seq<u8>
    decreases n
{
    if n == 0 { prior } else { emitted(prior, data, (n - 1) as nat) + data[n - 1].model() }
}

spec fn well_formed<B: Block>(base: u64, length: u64, refs: Seq<Extent<B>>, data: Seq<B>) -> bool {
    &&& base <= length
    &&& refs.len() == data.len()
    &&& (forall|i: int| 0 <= i < refs.len() ==> #[trigger] linked(refs, data, base, length, i))
}

spec fn transition<B: Block>(prior: Seq<u8>, output: Seq<u8>, base: u64, next: u64,
                             length: u64, refs: Seq<Extent<B>>, data: Seq<B>) -> bool {
    &&& well_formed(base, length, refs, data)
    &&& next == cursor(refs, base, refs.len() as int)
    &&& output == emitted(prior, data, data.len())
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_ok() == (well_formed(base, length, refs@, data@)
                      && final(out).failures() == old(out).failures()),
        r.is_ok() ==> transition(old(out).trace(), final(out).trace(),
                                 base, r->Ok_0, length, refs@, data@)
))]
pub(crate) fn consume<B: Block, S: Sink>(
    out: &mut S,
    base: u64,
    length: u64,
    refs: &[Extent<B>],
    data: &[B],
) -> Result<u64, S::Error> {
    if refs.len() != data.len() || base > length {
        return Err(out.invalid("incomplete restore stripe"));
    }
    let mut pos = base;
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            base <= length,
            refs.len() == data.len(),
            i <= refs.len(),
            pos == cursor(refs@, base, i as int),
            out.failures() == old(out).failures(),
            forall|j: int| 0 <= j < i ==> #[trigger] linked(refs@, data@, base, length, j),
            out.trace() == emitted(old(out).trace(), data@, i as nat),
        decreases refs.len() - i
    ))]
    while i < refs.len() {
        let span = &refs[i];
        let bytes = data[i].bytes();
        if span.start != pos || span.end <= pos || span.end > length {
            #[cfg(verus_keep_ghost)]
            proof! { assert(!linked(refs@, data@, base, length, i as int)); }
            return Err(out.invalid("discontinuous restore extent"));
        }
        if bytes.len() as u64 != span.end - pos {
            #[cfg(verus_keep_ghost)]
            proof! { assert(!linked(refs@, data@, base, length, i as int)); }
            return Err(out.invalid("wrong block size"));
        }
        out.emit(span.part.bytes(), bytes)?;
        pos = span.end;
        i += 1;
    }
    Ok(pos)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (total == length && expected@ == actual@)
))]
fn matches_file(total: u64, length: u64, expected: &[u8; 32], actual: &[u8]) -> bool {
    if total != length || actual.len() != expected.len() {
        return false;
    }
    let mut i = 0;
    let mut same = true;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            actual.len() == expected.len(),
            i <= expected.len(),
            same == (forall|j: int| 0 <= j < i ==> expected@[j] == actual@[j]),
        decreases expected.len() - i
    ))]
    while i < expected.len() {
        if expected[i] != actual[i] {
            same = false;
        }
        i += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! { if same { assert(expected@ =~= actual@); } }
    same
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_ok() == (total == length && expected@ == actual@
                      && final(out).failures() == old(out).failures()),
        r.is_ok() ==> final(out).trace() == old(out).trace()
            && final(out).flushes() == old(out).flushes() + 1
))]
pub(crate) fn finish<S: Sink>(
    out: &mut S,
    total: u64,
    length: u64,
    expected: &[u8; 32],
    actual: &[u8],
) -> Result<(), S::Error> {
    if !matches_file(total, length, expected, actual) {
        return Err(out.invalid("content mismatch"));
    }
    out.flush()
}

#[cfg(verus_keep_ghost)]
verus! {
// A local assumption on each authenticated decode, independent of delivery
// order. It says nothing about whether any particular interval was delivered.
spec fn decoded<B: Block>(source: Seq<u8>, refs: Seq<Extent<B>>, data: Seq<B>, i: int) -> bool {
    let r = refs[i];
    data[i].model() == source.subrange(r.start as int, r.end as int)
}

proof fn stripe_prefix<B: Block>(source: Seq<u8>, prior: Seq<u8>, base: u64,
                               refs: Seq<Extent<B>>, data: Seq<B>, length: u64, n: nat)
    requires
        source.len() == length,
        base <= length,
        prior == source.take(base as int),
        n <= data.len() == refs.len(),
        forall|i: int| 0 <= i < refs.len() ==> #[trigger] linked(refs, data, base, length, i),
        forall|i: int| 0 <= i < refs.len() ==> #[trigger] decoded(source, refs, data, i),
    ensures
        cursor(refs, base, n as int) <= length,
        emitted(prior, data, n) == source.take(cursor(refs, base, n as int) as int),
    decreases n
{
    if n > 0 {
        let i = n - 1;
        stripe_prefix(source, prior, base, refs, data, length, i as nat);
        assert(linked(refs, data, base, length, i));
        assert(decoded(source, refs, data, i));
        let lo = refs[i].start as int;
        let hi = refs[i].end as int;
        assert(source.take(lo) + source.subrange(lo, hi) =~= source.take(hi));
    }
}

// One state per stripe boundary. Only mathematical values are retained here.
type Batch<B> = (Seq<Extent<B>>, Seq<B>);
type State = (u64, Seq<u8>);

spec fn delivered<B: Block>(source: Seq<u8>, length: u64, batches: Seq<Batch<B>>,
                             states: Seq<State>, i: int) -> bool {
    let (refs, data) = batches[i];
    &&& transition(states[i].1, states[i+1].1, states[i].0, states[i+1].0,
                   length, refs, data)
    &&& (forall|j: int| 0 <= j < refs.len() ==> #[trigger] decoded(source, refs, data, j))
}

proof fn stream_prefix<B: Block>(source: Seq<u8>, length: u64, batches: Seq<Batch<B>>,
                                states: Seq<State>, n: nat)
    requires
        source.len() == length,
        states.len() == batches.len() + 1,
        states[0] == (0u64, Seq::<u8>::empty()),
        n <= batches.len(),
        forall|i: int| 0 <= i < batches.len() ==> #[trigger] delivered(source, length, batches, states, i),
    ensures
        states[n as int].0 <= length,
        states[n as int].1 == source.take(states[n as int].0 as int),
    decreases n
{
    if n == 0 {
        assert(source.take(0) =~= Seq::<u8>::empty());
    } else {
        let i = n - 1;
        stream_prefix(source, length, batches, states, i as nat);
        assert(delivered(source, length, batches, states, i));
        let (refs, data) = batches[i];
        stripe_prefix(source, states[i].1, states[i].0, refs, data, length, data.len());
    }
}

proof fn exact_restore<B: Block>(source: Seq<u8>, length: u64, batches: Seq<Batch<B>>,
                                states: Seq<State>, flushed: Seq<u8>)
    requires
        source.len() == length,
        states.len() == batches.len() + 1,
        states[0] == (0u64, Seq::<u8>::empty()),
        forall|i: int| 0 <= i < batches.len() ==> #[trigger] delivered(source, length, batches, states, i),
        states.last().0 == length,
        flushed == states.last().1,
    ensures
        flushed == source,
        forall|i: int| 0 <= i < source.len() ==> flushed[i] == source[i],
{
    stream_prefix(source, length, batches, states, batches.len());
    assert(source.take(length as int) =~= source);
}
}

#[cfg(test)]
#[path = "assembly_tests.rs"]
mod tests;
