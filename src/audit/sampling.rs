//! Reservoir sampling of eligible identities. The seed and hash stream
//! remain outside the proof. Only accepted draws advance the reservoir.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::arithmetic::div_mod::*;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// Reject the low tail so that campaigns started by earlier readers replay
// exactly the same choices. Use a wide numerator to express 2^64 directly.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_some() == (n > 0 && x >= 18446744073709551616int % n as int),
        r.is_some() ==> r.unwrap() == x % n && r.unwrap() < n
))]
pub(crate) fn reduce(x: u64, n: u64) -> Option<u64> {
    if n == 0 {
        return None;
    }
    let cut = ((u64::MAX as u128 + 1) % n as u128) as u64;
    if x < cut { None } else { Some(x % n) }
}

// After filling the reservoir, one draw in 0..population replaces
// precisely one slot or leaves the entire selection unchanged.
#[cfg_attr(verus_keep_ghost, verus_spec(
    ensures
        final(slots)@.len() == old(slots)@.len(),
        draw < old(slots)@.len() ==> final(slots)@ == old(slots)@.update(draw as int, item),
        draw >= old(slots)@.len() ==> final(slots)@ == old(slots)@
))]
pub(crate) fn replace<T: Copy>(slots: &mut [T], draw: u64, item: T) {
    if draw < slots.len() as u64 {
        slots[draw as usize] = item;
    }
}

#[cfg(verus_keep_ghost)]
verus! {
// Accepted words form consecutive bands of n integers. In any band there
// is exactly one representative of residue r, including when n is not a
// power of two. This avoids reasoning about the internals of the PRNG.
proof fn band(n: int, start: int, r: int) -> (word: int)
    requires n > 0, start >= 0, 0 <= r < n
    ensures start <= word < start + n, word % n == r,
        forall|x: int| start <= x < start + n && #[trigger] (x % n) == r ==> x == word
{
    lemma_fundamental_div_mod(start, n);
    let q = start / n;
    assert(q * n == n * q && (q+1) * n == n * q + n) by (nonlinear_arith);
    lemma_small_mod(r as nat,n as nat);
    let w = if r < start % n { n * q + n + r } else { n * q + r };
    if r < start % n {
        assert(n * q + n == n * (q+1)) by (nonlinear_arith);
        lemma_mod_multiples_vanish(q+1, r, n);
    } else {
        lemma_mod_multiples_vanish(q, r, n);
    }
    assert forall|x: int| start <= x < start + n && #[trigger] (x % n) == r
        implies x == w by {
        if x < n*q + n {
            lemma_fundamental_div_mod_converse(x, n, q, x - n*q);
        } else {
            assert(n * q + n == n * (q+1)) by (nonlinear_arith);
            lemma_fundamental_div_mod_converse(x, n, q+1, x - n*q - n);
        }
    }
    w
}

proof fn unbiased(n: int, r: int, start: int) -> (word: int)
    requires 0 < n < 18446744073709551616int, 0 <= r < n,
        18446744073709551616int % n <= start, start + n <= 18446744073709551616int
    ensures
        18446744073709551616int - 18446744073709551616int % n == n * (18446744073709551616int / n),
        start <= word < start + n, word % n == r,
        forall|x: int| start <= x < start + n && #[trigger] (x % n) == r ==> x == word
{
    lemma_fundamental_div_mod(18446744073709551616int, n);
    band(n, start, r)
}
}

#[cfg(verus_keep_ghost)]
verus! {
// A target subset is a bit per eligible input, in traversal order.
// A dropped member occupies exactly one reservoir slot regardless of order.
proof fn unique_slot(slots: Seq<int>, member: int) -> (slot: int)
    requires slots.no_duplicates(), slots.contains(member)
    ensures 0 <= slot < slots.len(), slots[slot] == member,
        forall|j: int| 0 <= j < slots.len() && #[trigger] slots[j] == member ==> j == slot
{
    slots.index_of(member)
}

spec fn vacant(s: Seq<bool>, i: nat) -> nat
    decreases i
{
    if i == 0 { 0 } else {
        vacant(s, (i-1) as nat) + if s[i-1] { 0nat } else { 1nat }
    }
}

spec fn factorial(n: nat) -> nat
    decreases n
{
    if n == 0 { 1 } else { n * factorial((n-1) as nat) }
}

// Count the draw histories reaching a k-subset. If it excludes the newest
// item, n-k draw values leave it alone. Otherwise each formerly selected
// item outside the target supplies one possible predecessor and one draw.
spec fn histories(s: Seq<bool>, k: nat) -> nat
    decreases s.len(), 1nat, 0nat
{
    if s.len() <= k { 1 }
    else if !s.last() { ((s.len()-k) as nat) * histories(s.drop_last(), k) }
    else { incoming(s.drop_last(), k, (s.len()-1) as nat) }
}

spec fn incoming(s: Seq<bool>, k: nat, i: nat) -> nat
    decreases s.len(), 2nat, i
{
    if i == 0 || i > s.len() { 0 }
    else {
        incoming(s, k, (i-1) as nat) + if s[i-1] { 0nat }
            else { histories(s.update(i-1, true), k) }
    }
}

proof fn fill(s: Seq<bool>, j: int, i: nat)
    requires 0 <= j < s.len(), !s[j], i <= s.len()
    ensures vacant(s.update(j,true), i) + (if j < i { 1nat } else { 0nat }) == vacant(s,i)
    decreases i
{
    if i > 0 { fill(s,j,(i-1) as nat); }
}

proof fn prefix_count(s: Seq<bool>, i: nat)
    requires i < s.len()
    ensures vacant(s.drop_last(),i) == vacant(s,i)
    decreases i
{
    if i > 0 { prefix_count(s,(i-1) as nat); }
}

// For every k-subset the count is (n-k)!, out of (k+1)...n possible
// draw histories. The order of slots does not enter the recurrence.
proof fn uniform(s: Seq<bool>, k: nat)
    requires 0 < k <= s.len(), vacant(s,s.len()) + k == s.len()
    ensures histories(s,k) == factorial((s.len()-k) as nat)
    decreases s.len(), 1nat, 0nat
{
    if s.len() > k {
        let p = s.drop_last();
        prefix_count(s,p.len());
        if s.last() {
            sum_predecessors(p,k,p.len());
        } else {
            uniform(p,k);
        }
    }
}

proof fn sum_predecessors(s: Seq<bool>, k: nat, i: nat)
    requires 0 < k <= s.len(), i <= s.len(), vacant(s,s.len()) + k == s.len()+1
    ensures incoming(s,k,i) == vacant(s,i) * factorial((s.len()-k) as nat)
    decreases s.len(), 2nat, i
{
    if i > 0 {
        sum_predecessors(s,k,(i-1) as nat);
        if !s[i-1] {
            fill(s,i-1,s.len());
            uniform(s.update(i-1,true),k);
            let a = vacant(s,(i-1) as nat);
            let f = factorial((s.len()-k) as nat);
            assert((a+1)*f == a*f + f) by (nonlinear_arith);
            assert(incoming(s,k,i) == a*f + f);
            assert(vacant(s,i) == a+1);
            assert(vacant(s,i)*f == (a+1)*f);
        } else {
            assert(incoming(s,k,i) == incoming(s,k,(i-1) as nat));
            assert(vacant(s,i) == vacant(s,(i-1) as nat));
        }
        assert(incoming(s,k,i) == vacant(s,i) * factorial((s.len()-k) as nat));
    } else {
        let f = factorial((s.len()-k) as nat);
        assert(0nat * f == 0) by (nonlinear_arith);
        assert(vacant(s,i) == 0);
        assert(incoming(s,k,i) == 0);
    }
}
}

#[cfg(test)]
#[path = "sampling_tests.rs"]
mod tests;
