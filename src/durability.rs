//! Gate writes on durable directory membership for one shard of one Disk.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Root {
    type Error: core::fmt::Debug;
    #[cfg(verus_keep_ghost)]
    verus! {
        uninterp spec fn attempts(&self) -> nat;
        uninterp spec fn failures(&self) -> nat;
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            final(self).attempts() == old(self).attempts() + 1,
            final(self).failures() == old(self).failures() + if r.is_ok() {0nat} else {1nat}
    ))]
    fn sync(&mut self) -> Result<(), Self::Error>;
}

// Only a previously confirmed, still identical shard may skip synchronization.
// A failed attempt leaves no reusable confirmation, even on inode reuse.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        final(root).attempts() == old(root).attempts()
            + if !created && old(cached).is_some() && old(cached).unwrap()@ == current@ {0nat} else {1nat},
        r.is_ok() == (final(root).failures() == old(root).failures()),
        final(cached).is_some() == r.is_ok(),
        r.is_ok() ==> final(cached).unwrap()@ == current@
))]
pub(crate) fn prepare<R: Root>(
    root: &mut R,
    cached: &mut Option<[u64; 2]>,
    current: [u64; 2],
    created: bool,
) -> Result<(), R::Error> {
    match *cached {
        Some(id) if !created && id[0] == current[0] && id[1] == current[1] => {
            #[cfg(verus_keep_ghost)]
            proof! { assert(id@ =~= current@); }
            return Ok(());
        }
        _ => (),
    }
    *cached = None;
    root.sync()?;
    *cached = Some(current);
    Ok(())
}

#[cfg(test)]
#[path = "durability_tests.rs"]
mod tests;
