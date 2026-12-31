//! Decisions shared by the simulator and the installing tree writer.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (validated && expected == seen && !paused)
))]
pub(crate) fn release(validated: bool, expected: u64, seen: u64, paused: bool) -> bool {
    validated && seen == expected && !paused
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (!paused && complete && !blocked)
))]
pub(crate) fn ready(paused: bool, complete: bool, blocked: bool) -> bool {
    complete && !blocked && !paused
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (!strict || planned@ == proposed@)
))]
pub(crate) fn allows(strict: bool, planned: &[u8], proposed: &[u8]) -> bool {
    if !strict {
        return true;
    }
    if planned.len() != proposed.len() {
        return false;
    }
    let mut same = true;
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant i <= planned.len(), planned.len() == proposed.len(),
            same == (forall|j:int| 0 <= j < i ==> planned@[j] == proposed@[j]),
        decreases planned.len() - i
    ))]
    while i < planned.len() {
        if planned[i] != proposed[i] {
            same = false;
        }
        i += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! { if same { assert(planned@ =~= proposed@); } }
    same
}

#[cfg(test)]
#[path = "gates_tests.rs"]
mod tests;
