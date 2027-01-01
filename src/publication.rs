//! Create-only publication. Cargo executes these functions and Verus
//! checks the same bodies in isolation against the storage contract below.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r.is_some() == (n < u64::MAX), r.is_some() ==> r.unwrap() == n + 1
))]
pub(crate) fn next(n: u64) -> Option<u64> {
    if n == u64::MAX { None } else { Some(n + 1) }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (a@ == b@)
))]
fn exact(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut same = true;
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant i <= a.len(), a.len() == b.len(),
            same == (forall|j:int| 0 <= j < i ==> a@[j] == b@[j]),
        decreases a.len() - i
    ))]
    while i < a.len() {
        if a[i] != b[i] {
            same = false;
        }
        i += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! { if same { assert(a@ =~= b@); } }
    same
}

type Id = [u8; 32];

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Replay {
    New,
    Existing(Id),
    Conflict,
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn fresh(prior: Option<(Id,Id)>) -> bool { prior.is_none() }
}

// The row comes from the operation index at the authenticated head.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        (r is New) == fresh(prior),
        (r is Conflict) == (prior.is_some() && prior.unwrap().0@ != identity@),
        (r is Existing) == (prior.is_some() && prior.unwrap().0@ == identity@),
        r is Existing ==> r == Replay::Existing(prior.unwrap().1)
))]
pub(crate) fn classify(prior: Option<(Id, Id)>, identity: Id) -> Replay {
    match prior {
        None => Replay::New,
        Some((expected, value)) if exact(&expected, &identity) => Replay::Existing(value),
        Some(_) => Replay::Conflict,
    }
}

#[cfg(verus_keep_ghost)]
verus! {
// A concurrent creator may fill a vacant key, including on an error.
// The slot is one exact (repository, sequence) in one storage namespace.
spec fn preserved(before: Option<Seq<u8>>, after: Option<Seq<u8>>) -> bool {
    before.is_some() ==> after == before
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Slot {
    type Error: core::fmt::Debug;
    #[cfg(verus_keep_ghost)]
    verus! {
        uninterp spec fn stored(&self) -> Option<Seq<u8>>;
        uninterp spec fn attempts(&self) -> nat;
        uninterp spec fn reads(&self) -> nat;
        uninterp spec fn failures(&self) -> nat;
    }

    // Deliberately allow an acknowledgement with no matching object.
    // Readback must catch it. A failure can leave an installed object.
    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            preserved(old(self).stored(), final(self).stored()),
            final(self).attempts() == old(self).attempts() + 1,
            final(self).reads() == old(self).reads(),
            final(self).failures() == old(self).failures() + if r.is_ok() {0nat} else {1nat}
    ))]
    fn create(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            preserved(old(self).stored(), final(self).stored()),
            r.is_ok() ==> final(self).stored() == Some(r.unwrap()@),
            final(self).attempts() == old(self).attempts(),
            final(self).reads() == old(self).reads() + 1,
            final(self).failures() == old(self).failures() + if r.is_ok() {0nat} else {1nat}
    ))]
    fn read(&mut self) -> Result<Vec<u8>, Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec())]
    fn invalid(&self, reason: &'static str) -> Self::Error;
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        preserved(old(slot).stored(),final(slot).stored()),
        final(slot).attempts() == old(slot).attempts() + 1,
        old(slot).reads() <= final(slot).reads() <= old(slot).reads() + 1,
        r.is_ok() ==> final(slot).reads() == old(slot).reads() + 1,
        r.is_ok() == (final(slot).failures() == old(slot).failures()
            && final(slot).stored() == Some(bytes@))
))]
pub(crate) fn publish<S: Slot>(slot: &mut S, bytes: &[u8]) -> Result<(), S::Error> {
    slot.create(bytes)?;
    let actual = slot.read()?;
    if !exact(&actual, bytes) {
        return Err(slot.invalid("publication readback mismatch"));
    }
    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Position: Copy {
    #[cfg(verus_keep_ghost)]
    verus! {
        uninterp spec fn index(&self) -> u64;
        uninterp spec fn digest_bytes(&self) -> Seq<u8>;
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == self.index()))]
    fn sequence(&self) -> u64;
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r@ == self.digest_bytes()))]
    fn digest(&self) -> Id;
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn linked<H: Position>(head: H, candidate: H, previous: Id) -> bool {
    head.index() + 1 == candidate.index() && head.digest_bytes() == previous@
}
}

// The caller authenticates the candidate and provides its signed previous
// digest, the matching slot and the complete immutable dependency set.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        preserved(old(slot).stored(),final(slot).stored()),
        *final(uncertain) == r.is_err(),
        *final(head) == if r.is_ok() { candidate } else { *old(head) },
        final(slot).attempts() == old(slot).attempts() + if linked(*old(head), candidate, previous) {1nat} else {0nat},
        r.is_ok() == (linked(*old(head), candidate, previous) && final(slot).failures() == old(slot).failures()
            && final(slot).stored() == Some(raw@))
))]
pub(crate) fn install<S: Slot, H: Position>(
    slot: &mut S,
    uncertain: &mut bool,
    head: &mut H,
    candidate: H,
    previous: Id,
    raw: &[u8],
) -> Result<(), S::Error> {
    *uncertain = true;
    if next(head.sequence()) != Some(candidate.sequence()) || !exact(&previous, &head.digest()) {
        return Err(slot.invalid("divergent publication"));
    }
    publish(slot, raw)?;
    *head = candidate;
    *uncertain = false;
    Ok(())
}

#[cfg(verus_keep_ghost)]
verus! {
// A trace samples a single immutable key at arbitrary instants. Even an
// unacknowledged installation remains the only value that can be confirmed.
proof fn one_successor(trace: Seq<Option<Seq<u8>>>, i: int, j: int)
    requires 0 <= i <= j < trace.len(), trace[i].is_some(),
        forall|k:int| 0 < k < trace.len() ==>
            preserved(trace[k-1], #[trigger] trace[k])
    ensures trace[j] == trace[i]
    decreases j-i
{
    if j > i {
        one_successor(trace,i,j-1);
        assert(preserved(trace[j-1],trace[j]));
    }
}

// Linearize attempts at the exclusive create, not at acknowledgement.
// Only the operation rows of interest are modeled. Other publications can
// advance the journal without supplying a row. A proposal may be stale.
struct Row {
    key: Id,
    identity: Id,
    value: Id,
}
struct Root {
    raw: Seq<u8>,
    operation: Option<Row>,
}
struct Attempt {
    base: nat,
    root: Root,
    reaches_storage: bool,
}

// Logical meaning of an authenticated operation index. The actual tree
// implementation, fingerprinting and the serialization are outside Verus.
spec fn lookup(h: Seq<Root>, key: Id) -> Option<(Id,Id)>
    decreases h.len()
{
    if h.len() == 0 { None }
    else {
        match h.last().operation {
            Some(row) if row.key == key => Some((row.identity,row.value)),
            _ => lookup(h.drop_last(),key)
        }
    }
}

spec fn apply(h: Seq<Root>, a: Attempt) -> Seq<Root> {
    // At a stale base, the proposed key is already occupied. A future
    // base is impossible for a conforming writer on a retained prefix.
    if a.base != h.len() || !a.reaches_storage { h }
    else {
        match a.root.operation {
            Some(row) if !fresh(lookup(h,row.key)) => h,
            _ => h.push(a.root)
        }
    }
}

spec fn run(events: Seq<Attempt>, n:nat) -> Seq<Root>
    decreases n
{
    if n == 0 { Seq::empty() }
    else { apply(run(events,(n-1) as nat),events[n-1]) }
}

proof fn crash_cut(h: Seq<Root>, a: Attempt)
    ensures apply(h,a) == h || apply(h,a) == h.push(a.root),
        apply(h,a) != h ==> a.base == h.len() && a.reaches_storage,
        a.base == h.len() && a.reaches_storage && a.root.operation.is_none()
            ==> apply(h,a) == h.push(a.root),
        a.base == h.len() && a.reaches_storage && a.root.operation.is_some()
            && fresh(lookup(h,a.root.operation.unwrap().key))
            ==> apply(h,a) == h.push(a.root)
{}

proof fn retained_prefix(events: Seq<Attempt>, i:nat, j:nat)
    requires i <= j <= events.len()
    ensures run(events,i).len() <= run(events,j).len(),
        forall|k:int| 0 <= k < run(events,i).len() ==>
            #[trigger] run(events,j)[k] == run(events,i)[k]
    decreases j-i
{
    if i < j {
        retained_prefix(events,i,(j-1) as nat);
        let h = run(events,(j-1) as nat);
        crash_cut(h,events[j-1]);
        assert(run(events,j) == h || run(events,j) == h.push(events[j-1].root));
    }
}

// A reopened observer after any number of further attempts can still
// find the entire winning byte string at its original position.
proof fn after_restart(events: Seq<Attempt>, i:nat, j:nat)
    requires i < j <= events.len(), run(events,i+1) != run(events,i)
    ensures
        events[i as int].base < run(events,j).len(),
        run(events,j)[events[i as int].base as int].raw == events[i as int].root.raw
{
    let h = run(events,i);
    let a = events[i as int];
    assert(run(events,i+1) == apply(h,a));
    crash_cut(h,a);
    retained_prefix(events,i+1,j);
    assert(run(events,j)[a.base as int] == a.root);
}

// init has no operation ID and proposes position one from the empty prefix.
// An interrupted attempt either leaves the slot vacant or fixes its bytes for
// every subsequent restart, including after a lost acknowledgement.
proof fn genesis_cut(events: Seq<Attempt>, i:nat, j:nat)
    requires i < j <= events.len(), events[i as int].base == 0,
        events[i as int].root.operation.is_none()
    ensures
        (run(events,i+1) != run(events,i)) ==
            (run(events,i).len() == 0 && events[i as int].reaches_storage),
        run(events,i+1) != run(events,i) ==> (
            run(events,i+1).len() == 1 && run(events,j).len() >= 1
            && run(events,j)[0] == events[i as int].root),
        run(events,i).len() > 0 ==> run(events,j)[0] == run(events,i)[0]
{
    let h = run(events,i);
    let a = events[i as int];
    assert(run(events,i+1) == apply(h,a));
    crash_cut(h,a);
    if h.len() == 0 && a.reaches_storage {
        assert(run(events,i+1)[0] == a.root);
        retained_prefix(events,i+1,j);
    } else if h.len() > 0 {
        retained_prefix(events,i,j);
    }
}

proof fn indexed(h: Seq<Root>, k:int, op:Row)
    requires 0 <= k < h.len(), h[k].operation == Some(op)
    ensures !fresh(lookup(h,op.key))
    decreases h.len()
{
    if h.last().operation.is_none() || h.last().operation.unwrap().key != op.key {
        assert(k < h.len()-1);
        indexed(h.drop_last(), k, op);
    }
}

// A lost acknowledgement and unrelated intervening commits cannot
// change the outcome returned by a later replay of this key.
proof fn replay_outcome(events: Seq<Attempt>, i:nat, j:nat, row:Row)
    requires i < j <= events.len(), events[i as int].root.operation == Some(row),
        run(events,i+1) != run(events,i)
    ensures lookup(run(events,j), row.key) == Some((row.identity,row.value))
    decreases j-i
{
    let h = run(events,(j-1) as nat);
    let a = events[j-1];
    let g = run(events,j);
    assert(g == apply(h,a));
    crash_cut(h,a);
    if i+1 < j {
        replay_outcome(events,i,(j-1) as nat,row);
    } else {
        assert(g == h.push(a.root));
    }
    if g != h {
        assert(g.last() == a.root);
        assert(g.drop_last() =~= h);
    }
}

// For every pair of attempts that advanced this history, no matter which
// client crashed, they installed at different positions with distinct IDs.
proof fn at_most_once(events: Seq<Attempt>, i:nat, j:nat)
    requires i < j < events.len(),
        run(events,i+1) != run(events,i),
        run(events,j+1) != run(events,j)
    ensures events[i as int].base < events[j as int].base,
        events[i as int].root.operation.is_some() && events[j as int].root.operation.is_some()
            ==> events[i as int].root.operation.unwrap().key
                != events[j as int].root.operation.unwrap().key
{
    let a = events[i as int];
    let b = events[j as int];
    let h = run(events,i);
    let g = run(events,j);
    assert(run(events,i+1) == apply(h,a));
    assert(run(events,j+1) == apply(g,b));
    crash_cut(h,a);
    crash_cut(g,b);
    retained_prefix(events,i+1,j);
    assert(g[a.base as int] == a.root);
    if let Some(op) = a.root.operation {
        indexed(g,a.base as int,op);
    }
}
}
#[cfg(test)]
#[path = "publication_tests.rs"]
mod tests;
