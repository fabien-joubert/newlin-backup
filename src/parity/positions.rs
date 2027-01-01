//! Shared traversal of later protections for a pinned historical view.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_some() == (used < u64::MAX && (limit.is_none() || used < limit.unwrap())),
        r.is_some() ==> r.unwrap() == used + 1
))]
pub(crate) fn charge(used: u64, limit: Option<u64>) -> Option<u64> {
    if used == u64::MAX || matches!(limit, Some(max) if used >= max) {
        return None;
    }
    Some(used + 1)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Probe<T, E> {
    #[cfg(verus_keep_ghost)]
    verus! {
        uninterp spec fn visits(&self) -> Seq<u64>;
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(
        ensures final(self).visits() == old(self).visits().push(position)
    ))]
    fn visit(&mut self, position: u64) -> Result<Option<T>, E>;
}

#[cfg(not(verus_keep_ghost))]
impl<T, E, F: FnMut(u64) -> Result<Option<T>, E>> Probe<T, E> for F {
    fn visit(&mut self, position: u64) -> Result<Option<T>, E> {
        self(position)
    }
}

// Exhaustion means every candidate in (floor, upper] was visited exactly
// once, highest first. A hit or an error stops at a prefix of that order.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        old(probe).visits().len() <= final(probe).visits().len(),
        final(probe).visits().len() - old(probe).visits().len()
            <= if upper > floor { upper - floor } else { 0int },
        forall|i:int| old(probe).visits().len() <= i < final(probe).visits().len()
            ==> #[trigger] final(probe).visits()[i] == upper - (i - old(probe).visits().len()),
        r == Ok(None) ==> final(probe).visits().len() - old(probe).visits().len()
            == if upper > floor { upper - floor } else { 0int }
))]
pub(crate) fn descend<T, E>(
    floor: u64,
    upper: u64,
    probe: &mut impl Probe<T, E>,
) -> Result<Option<T>, E> {
    let mut at = upper;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            at <= upper,
            at >= floor || at == upper && upper < floor,
            probe.visits().len() == old(probe).visits().len() + upper - at,
            forall|i:int| old(probe).visits().len() <= i < probe.visits().len()
                ==> #[trigger] probe.visits()[i] == upper - (i - old(probe).visits().len()),
        decreases at
    ))]
    while at > floor {
        match probe.visit(at) {
            Ok(None) => at -= 1,
            result => return result,
        }
    }
    Ok(None)
}

#[cfg(test)]
#[path = "positions_tests.rs"]
mod tests;
