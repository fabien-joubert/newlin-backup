//! Decision rules used by the real tree writer, checked in isolation by Verus.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (refused && name_error)
))]
pub(crate) fn retry(refused: bool, name_error: bool) -> bool {
    refused && name_error
}

// The first pass may only install original components. The second pass
// consumes deferred entries, never a new original.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (originals_done == changed)
))]
pub(crate) fn permitted(originals_done: bool, changed: bool) -> bool {
    originals_done == changed
}

// Only seal a complete prefix. No report is a valid outcome for zero changes.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (plans == outcomes && confirmed == changed && confirmed <= outcomes
        && (present == (plans > 0)))
))]
pub(crate) fn complete(
    plans: u64,
    outcomes: u64,
    confirmed: u64,
    changed: u64,
    present: bool,
) -> bool {
    plans == outcomes && confirmed == changed && changed <= plans && present == (plans != 0)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Batch {
    type Error: core::fmt::Debug;
    #[cfg(verus_keep_ghost)]
    verus! {
        // The adapter binds each index to one immutable (entry, destination)
        // pair. An installation error may leave a file, but cannot return
        // a result to record. A refusal is a definite non-installation.
        uninterp spec fn size(&self) -> nat;
        uninterp spec fn ready(&self) -> bool;
        uninterp spec fn issued(&self) -> Seq<bool>;
        uninterp spec fn recorded(&self) -> Seq<bool>;
        uninterp spec fn durable(&self) -> bool;
    }
    #[cfg_attr(verus_keep_ghost, verus_spec())]
    fn invalid(&self) -> Self::Error;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures r as nat == self.size()
    ))]
    fn len(&self) -> usize;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures r.is_ok() ==> final(self).ready() && final(self).size() == old(self).size()
            && final(self).issued() == Seq::<bool>::empty() && final(self).recorded() == Seq::<bool>::empty()
    ))]
    fn intentions(&mut self) -> Result<(), Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires old(self).ready(), index == old(self).issued().len(), index < old(self).size(),
        ensures r.is_ok() ==> final(self).ready() && final(self).size() == old(self).size()
            && final(self).issued() == old(self).issued().push(r.unwrap())
            && final(self).recorded() == old(self).recorded()
    ))]
    fn install(&mut self, index: usize) -> Result<bool, Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires index == old(self).recorded().len(), index < old(self).issued().len(),
            installed == old(self).issued()[index as int],
        ensures r.is_ok() ==> final(self).ready() && final(self).size() == old(self).size()
            && final(self).issued() == old(self).issued()
            && final(self).recorded() == old(self).recorded().push(installed)
    ))]
    fn record(&mut self, index: usize, installed: bool) -> Result<(), Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires old(self).ready(), old(self).recorded() == old(self).issued(),
            old(self).recorded().len() == old(self).size(),
        ensures r.is_ok() ==> final(self).durable() && final(self).recorded() == old(self).recorded()
            && final(self).issued() == old(self).issued()
    ))]
    fn sync_results(&mut self) -> Result<(), Self::Error>;
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r.is_ok() ==> final(batch).durable()
        && final(batch).recorded() == final(batch).issued()
        && final(batch).recorded().len() == old(batch).size()
        && 0 < old(batch).size() <= limit
))]
pub(crate) fn publish<B: Batch>(batch: &mut B, limit: usize) -> Result<(), B::Error> {
    let n = batch.len();
    if n == 0 || n > limit {
        return Err(batch.invalid());
    }
    batch.intentions()?;
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            0 <= i <= n, n == old(batch).size(), 0 < n <= limit,
            batch.ready(), batch.size() == n,
            batch.issued().len() == i, batch.issued() == batch.recorded(),
        decreases n - i
    ))]
    while i < n {
        let installed = batch.install(i)?;
        batch.record(i, installed)?;
        i += 1;
    }
    batch.sync_results()
}

#[cfg(verus_keep_ghost)]
verus! {
// A slot denotes an actual parent + filesystem equivalence class, not
// a spelling. A lost reply can occupy a slot without a confirmation.
struct Slot { owner: Option<nat>, confirmed: bool }
spec fn exclusive(a: Slot, b: Slot) -> bool {
    (a.owner.is_some() ==> b.owner == a.owner) && (b.confirmed ==> a.owner.is_none() && b.owner.is_some())
}
proof fn retained(h: Seq<Slot>, i: int, j: int)
    requires 0 <= i <= j < h.len(), h[i].owner.is_some(),
        forall|p:int| 0 <= p < h.len()-1 ==> exclusive(#[trigger] h[p],h[p+1]),
    ensures h[j].owner == h[i].owner, i < j ==> !h[j].confirmed
    decreases j-i
{
    if i < j {
        retained(h,i,j-1);
        assert(exclusive(h[j-1],h[j]));
    }
}
proof fn distinct(h: Seq<Slot>, i:int, j:int)
    requires 0 < i < j < h.len(), h[i].confirmed,
        forall|p:int| 0 <= p < h.len()-1 ==> exclusive(#[trigger] h[p],h[p+1]),
    ensures !h[j].confirmed
{
    assert(exclusive(h[i-1],h[i]));
    retained(h,i,j);
}
}
#[cfg(test)]
#[path = "naming_tests.rs"]
mod tests;
