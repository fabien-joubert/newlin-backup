//! Evidence rules shared by production and standalone Verus checks.
//! The caller supplies the facts from authenticated I/O and completed scans.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Evidence about original bytes within the selected scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum OriginalState {
    Checked,
    Damaged,
    Inconclusive,
}
/// Recovery is separate from coverage. A recovered range cannot attest a whole file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum RecoveryState {
    NotAttempted,
    Verified,
    SearchIncomplete,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum End {
    Complete,
    Paused,
    TooSmall,
    Failed,
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        (r == End::Complete) == (success && !blocked),
        (r == End::Paused) == (blocked && issued),
        (r == End::TooSmall) == (blocked && !issued),
        (r == End::Failed) == (!success && !blocked)
))]
pub(crate) fn end(success: bool, blocked: bool, issued: bool) -> End {
    if blocked {
        if issued { End::Paused } else { End::TooSmall }
    } else if success {
        End::Complete
    } else {
        End::Failed
    }
}

#[derive(Clone, Copy, Default)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Evidence {
    pub damaged: bool,
    pub uncertain: bool,
    pub incident: bool,
    pub recovered: bool,
    pub searching: bool,
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        (r.0 == OriginalState::Damaged) == e.damaged,
        (r.0 == OriginalState::Checked) == (stop == End::Complete && !e.damaged
            && !e.uncertain && !e.incident && !e.searching && !e.recovered),
        (r.1 == RecoveryState::Verified) == (recover && e.incident && e.recovered
            && covered && stop == End::Complete && !e.searching),
        r.1 == RecoveryState::Verified ==> r.0 != OriginalState::Checked,
        (r.1 == RecoveryState::Unavailable) == (recover && e.incident && !e.searching
            && stop == End::Failed && !covered),
        (r.1 == RecoveryState::NotAttempted) == (!recover || (!e.searching && (!e.incident
            || (stop == End::Complete && (!covered || !e.recovered))))),
        (r.1 == RecoveryState::SearchIncomplete) == (recover && (e.searching
            || (e.incident && (stop == End::Paused || stop == End::TooSmall
                || (stop == End::Failed && covered)))))
))]
pub(crate) fn verdict(
    stop: End,
    e: Evidence,
    recover: bool,
    covered: bool,
) -> (OriginalState, RecoveryState) {
    let complete = matches!(stop, End::Complete);
    let original = if e.damaged {
        OriginalState::Damaged
    } else if complete && !e.uncertain && !e.incident && !e.searching && !e.recovered {
        OriginalState::Checked
    } else {
        OriginalState::Inconclusive
    };
    let recovery = if !recover || (!e.incident && !e.searching) {
        RecoveryState::NotAttempted
    } else if e.searching || matches!(stop, End::Paused | End::TooSmall) {
        RecoveryState::SearchIncomplete
    } else if complete && covered && e.recovered {
        RecoveryState::Verified
    } else if !complete && !covered {
        RecoveryState::Unavailable
    } else if !complete {
        RecoveryState::SearchIncomplete
    } else {
        RecoveryState::NotAttempted
    };
    (original, recovery)
}

// A completed audit traversal can return counts, never this capability.
#[derive(Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Permit(());

#[derive(Debug)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Completion {
    Invalid,
    Counts,
    Strict(Permit),
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        (r is Strict) == (strict && same_store && publications == pinned && blocks == expected),
        (r is Counts) == (!strict && same_store && publications == pinned && blocks == expected),
        !strict ==> !(r is Strict)
))]
pub(crate) fn finish_scan(
    strict: bool,
    same_store: bool,
    publications: u64,
    pinned: u64,
    blocks: u64,
    expected: u64,
) -> Completion {
    if !same_store || publications != pinned || blocks != expected {
        Completion::Invalid
    } else if strict {
        Completion::Strict(Permit(()))
    } else {
        Completion::Counts
    }
}

// Staging records a contiguous frontier. Even the final frontier carries
// no evidence of a complete file digest.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_some() == linked(pos, size, Step { start, limit, decoded }),
        r.is_some() ==> r.unwrap() == limit && pos < r.unwrap() <= size
))]
pub(crate) fn advance(pos: u64, size: u64, start: u64, limit: u64, decoded: u64) -> Option<u64> {
    if start != pos || limit <= start || limit > size || decoded != limit - start {
        None
    } else {
        Some(limit)
    }
}

// A cache hit or sealed replay consumes no new remote budget. Test the
// sum by subtraction to avoid overflow with unlimited u64 budgets.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures r == (gets + ranges < requests && used + reserved + next <= bytes)
))]
pub(crate) fn fits(
    gets: u64,
    ranges: u64,
    requests: u64,
    used: u64,
    reserved: u64,
    next: u64,
    bytes: u64,
) -> bool {
    gets < requests
        && ranges < requests - gets
        && used <= bytes
        && reserved <= bytes - used
        && next <= bytes - used - reserved
}

// Stage and verify the same manifest. A checkpoint (even at EOF) only
// authorizes skipping staging reads. It cannot replace the final traversal.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait FilePass {
    type File;
    type Error;

    #[cfg(verus_keep_ghost)]
    verus! {
        uninterp spec fn stages(&self) -> nat;
        uninterp spec fn checks(&self) -> nat;
        uninterp spec fn failures(&self) -> nat;
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            final(self).stages() == old(self).stages() + 1,
            final(self).checks() == old(self).checks(),
            r.is_ok() == (final(self).failures() == old(self).failures())
    ))]
    fn stage(&mut self, file: &Self::File) -> Result<(), Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures
            final(self).checks() == old(self).checks() + 1,
            final(self).stages() == old(self).stages(),
            r.is_ok() == (final(self).failures() == old(self).failures())
    ))]
    fn verify(&mut self, file: Self::File) -> Result<(), Self::Error>;
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        final(pass).stages() == old(pass).stages() + (if resume { 1nat } else { 0nat }),
        r.is_ok() == (final(pass).failures() == old(pass).failures()),
        r.is_ok() ==> final(pass).checks() == old(pass).checks() + 1,
        old(pass).checks() <= final(pass).checks() <= old(pass).checks() + 1
))]
pub(crate) fn full_file<P: FilePass>(
    pass: &mut P,
    resume: bool,
    file: P::File,
) -> Result<(), P::Error> {
    if resume {
        pass.stage(&file)?;
    }
    pass.verify(file)
}

#[cfg(verus_keep_ghost)]
verus! {
// A successful advance appends exactly this range. Pauses and cache
// evictions append nothing. An older valid checkpoint replays a prefix.
struct Step {
    start: u64,
    limit: u64,
    decoded: u64,
}

spec fn linked(pos: u64, size: u64, s: Step) -> bool {
    &&& s.start == pos
    &&& s.start < s.limit <= size
    &&& s.decoded == s.limit - s.start
}

spec fn frontier(blocks: Seq<Step>, n: int) -> u64 {
    if n == 0 { 0 } else { blocks[n-1].limit }
}

spec fn work(blocks: Seq<Step>, a: nat, b: nat) -> nat
    decreases b
{
    if b <= a { 0 }
    else { work(blocks, a, (b-1) as nat) + blocks[b-1].decoded as nat }
}

// The same size and starting checkpoint give the same ending boundary
// regardless of how the remaining accepted blocks are split across passes.
proof fn resume_suffix(blocks: Seq<Step>, size: u64, a: nat, b: nat)
    requires a <= b <= blocks.len(),
        forall|i: int| 0 <= i < blocks.len() ==>
            linked(frontier(blocks, i), size, #[trigger] blocks[i])
    ensures frontier(blocks, a as int) + work(blocks, a, b) == frontier(blocks, b as int),
        frontier(blocks, b as int) <= size
    decreases b
{
    if b > 0 {
        assert(linked(frontier(blocks, b-1), size, blocks[b-1]));
    }
    if b > a {
        resume_suffix(blocks, size, a, (b-1) as nat);
    }
}

proof fn split_pass(blocks: Seq<Step>, size: u64, split: nat)
    requires split <= blocks.len(),
        forall|i: int| 0 <= i < blocks.len() ==>
            linked(frontier(blocks, i), size, #[trigger] blocks[i])
    ensures work(blocks, 0, split) + work(blocks, split, blocks.len())
        == work(blocks, 0, blocks.len())
{
    resume_suffix(blocks, size, 0, split);
    resume_suffix(blocks, size, split, blocks.len());
    resume_suffix(blocks, size, 0, blocks.len());
}
}

// The log is append-only. A read may fail. A successful read at index i
// must return the authenticated offset iff i belongs to the durable prefix.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Checkpoints {
    type Error: core::fmt::Debug;

    #[cfg(verus_keep_ghost)]
    verus! {
        uninterp spec fn readable(&self) -> bool;
        uninterp spec fn count(&self) -> nat;
        uninterp spec fn offset(&self, i: u64) -> u64;
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires i > 0,
        ensures self.readable() ==> r.is_ok(),
            r.is_ok() ==> (r.unwrap().is_some() == (i <= self.count())),
            r.is_ok() && i <= self.count() ==> r.unwrap().unwrap() == self.offset(i)
    ))]
    fn read_offset(&self, i: u64) -> Result<Option<u64>, Self::Error>;

    #[cfg_attr(verus_keep_ghost, verus_spec())]
    fn exhausted(&self) -> Self::Error;
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures log.readable() && log.count() <= u64::MAX / 2 ==> r.is_ok(),
        r.is_ok() ==> r.unwrap().0 == log.count() + 1,
        r.is_ok() ==> r.unwrap().1 == if log.count() == 0 { 0u64 }
            else { log.offset(log.count() as u64) }
))]
pub(crate) fn cursor<L: Checkpoints>(log: &L) -> Result<(u64, u64), L::Error> {
    let (mut lo, mut hi, mut offset) = (0u64, 1u64, 0u64);
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant lo < hi, lo <= log.count(),
            offset == if lo == 0 { 0u64 } else { log.offset(lo) },
        ensures log.count() < hi, lo < hi, lo <= log.count(),
            offset == if lo == 0 { 0u64 } else { log.offset(lo) },
        decreases u64::MAX - hi
    ))]
    loop {
        let Some(v) = log.read_offset(hi)? else { break };
        if hi > u64::MAX / 2 {
            return Err(log.exhausted());
        }
        lo = hi;
        offset = v;
        hi *= 2;
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant lo <= log.count() < hi,
            offset == if lo == 0 { 0u64 } else { log.offset(lo) },
        decreases hi-lo
    ))]
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if let Some(v) = log.read_offset(mid)? {
            lo = mid;
            offset = v;
        } else {
            hi = mid;
        }
    }
    Ok((hi, offset))
}

#[cfg(test)]
#[path = "decision_tests.rs"]
mod tests;
