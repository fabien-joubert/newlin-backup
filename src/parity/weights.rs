//! One row of the V3 erasure code. Verus checks this module directly.
//! The same field multiplication supplies the interpolation coefficients
//! and the lookup table for processing payloads one object at a time.
//!
//! Start at row for the executable contract. The proof builds from byte
//! arithmetic to polynomial interpolation (vandermonde), the incremental
//! row (reconstruct) and the systematic code (exact_recovery). exact_object
//! handles virtual padding. one_short witnesses ambiguity below threshold.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

// All row labels fit in five bits. Only nonzero differences are divisors.
#[cfg_attr(verus_keep_ghost, verus_verify)]
const INVERSE: [u8; 32] = [
    0, 1, 142, 244, 71, 167, 122, 186, 173, 157, 221, 152, 61, 170, 93, 150, 216, 114, 192, 88,
    224, 62, 76, 102, 144, 222, 85, 128, 160, 131, 75, 42,
];

#[cfg(verus_keep_ghost)]
verus! {
// Multiplication by X modulo X^8 + X^4 + X^3 + X^2 + 1.
spec fn twice(y: u8) -> u8 {
    (y << 1) ^ (if y >= 128 { 0x1du8 } else { 0u8 })
}

spec fn mul(x: u8, y: u8) -> u8
    decreases x
    via mul_decreases
{
    if x == 0 { 0 } else {
        (if x & 1 == 1 { y } else { 0u8 }) ^ mul(x >> 1, twice(y))
    }
}

#[via_fn]
proof fn mul_decreases(x: u8, y: u8) {
    assert(x > 0 ==> x >> 1 < x) by (bit_vector);
}

proof fn zero(a: u8)
    ensures (a ^ 0) == a, (0u8 ^ a) == a, (a ^ a) == 0,
            twice(0) == 0
{
    assert(a ^ 0 == a && 0u8 ^ a == a && a ^ a == 0) by (bit_vector);
    assert(twice(0) == 0) by (compute_only);
}

proof fn step(x: u8)
    ensures x > 0 ==> x >> 1 < x,
        ((x & 1) ^ twice(x >> 1)) == x
{
    assert(x > 0 ==> x >> 1 < x) by (bit_vector);
    assert((x & 1) ^ ((x >> 1) << 1) == x) by (bit_vector);
    assert(x >> 1 < 128) by (bit_vector);
    zero((x >> 1) << 1);
}

proof fn twice_linear(a: u8, b: u8)
    ensures twice(a ^ b) == (twice(a) ^ twice(b))
{
    assert((((a ^ b) << 1) ^ (if a ^ b >= 128 { 0x1du8 } else { 0u8 }))
        == (((a << 1) ^ (if a >= 128 { 0x1du8 } else { 0u8 })) ^
            ((b << 1) ^ (if b >= 128 { 0x1du8 } else { 0u8 })))) by (bit_vector);
}

proof fn regroup(a: u8, b: u8, c: u8, d: u8)
    ensures ((a ^ b) ^ (c ^ d)) == ((a ^ c) ^ (b ^ d))
{
    assert(((a ^ b) ^ (c ^ d)) == ((a ^ c) ^ (b ^ d))) by (bit_vector);
}

proof fn scale_x(x: u8, y: u8)
    ensures mul(x, twice(y)) == twice(mul(x, y))
    decreases x
{
    zero(0);
    if x != 0 {
        step(x);
        scale_x(x >> 1, twice(y));
        twice_linear(if x & 1 == 1 { y } else { 0u8 }, mul(x >> 1, twice(y)));
    }
}

proof fn identities(x: u8)
    ensures mul(x, 0) == 0, mul(x, 1) == x, mul(1, x) == x
    decreases x
{
    zero(0);
    zero(x);
    assert(1u8 >> 1 == 0 && 1u8 & 1 == 1) by (bit_vector);
    reveal_with_fuel(mul, 2);
    if x != 0 {
        step(x);
        identities(x >> 1);
        scale_x(x >> 1, 1);
        assert(x & 1 <= 1) by (bit_vector);
    }
}

proof fn distribute(x: u8, y: u8, z: u8)
    ensures mul(x, y ^ z) == (mul(x, y) ^ mul(x, z))
    decreases x
{
    zero(0);
    if x != 0 {
        step(x);
        twice_linear(y, z);
        distribute(x >> 1, twice(y), twice(z));
        regroup(if x & 1 == 1 { y } else { 0u8 }, if x & 1 == 1 { z } else { 0u8 },
                mul(x >> 1, twice(y)), mul(x >> 1, twice(z)));
    }
}

proof fn commute(x: u8, y: u8)
    ensures mul(x, y) == mul(y, x)
    decreases x
{
    identities(y);
    if x != 0 {
        step(x);
        commute(x >> 1, y);
        distribute(y, x & 1, twice(x >> 1));
        scale_x(y, x >> 1);
        scale_x(x >> 1, y);
        assert(x & 1 <= 1) by (bit_vector);
    }
}

proof fn exchange(x: u8, y: u8, z: u8)
    ensures mul(x, mul(y, z)) == mul(y, mul(x, z))
    decreases x
{
    identities(y);
    if x != 0 {
        step(x);
        exchange(x >> 1, y, twice(z));
        scale_x(y, z);
        distribute(y, if x & 1 == 1 { z } else { 0u8 }, mul(x >> 1, twice(z)));
    }
}

proof fn associate(x: u8, y: u8, z: u8)
    ensures mul(mul(x, y), z) == mul(x, mul(y, z))
{
    commute(mul(x, y), z);
    exchange(z, x, y);
    commute(z, y);
}
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn table_ok(n: nat) -> bool
    decreases n
{
    n == 0 || (mul(n as u8, INVERSE[n as int]) == 1 && table_ok((n - 1) as nat))
}

proof fn inverse_at(n: nat, d: u8)
    requires d > 0, d <= n <= 31, table_ok(n)
    ensures mul(d, INVERSE[d as int]) == 1
    decreases n
{
    if d < n {
        inverse_at((n - 1) as nat, d);
    }
}

proof fn cancel(d: u8, y: u8)
    requires 0 < d < 32
    ensures mul(INVERSE[d as int], mul(d, y)) == y
{
    assert(table_ok(31)) by (compute_only);
    inverse_at(31, d);
    commute(d, INVERSE[d as int]);
    associate(INVERSE[d as int], d, y);
    identities(y);
}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == mul(a, b)))]
const fn multiply(a: u8, b: u8) -> u8 {
    let mut x = a;
    let mut y = b;
    let mut acc = 0u8;
    #[cfg(verus_keep_ghost)]
    proof! { zero(mul(a, b)); }
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant (acc ^ mul(x, y)) == mul(a, b),
        decreases x
    ))]
    while x != 0 {
        #[cfg(verus_keep_ghost)]
        proof! {
            step(x);
            assert(x & 1 <= 1) by (bit_vector);
            let z = mul(x >> 1, twice(y));
            assert(acc ^ (y ^ z) == (acc ^ y) ^ z) by (bit_vector);
            zero(z);
        }
        if x & 1 != 0 {
            acc ^= y;
        }
        x >>= 1;
        y = (y << 1) ^ if y >= 128 { 0x1d } else { 0 };
    }
    #[cfg(verus_keep_ghost)]
    proof! { zero(acc); }
    acc
}

// Build the complete GF(256) table at compile time. Each coefficient selects
// one contiguous 256-byte row for the entire input slice.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures forall|b: int| 0 <= b < 256 ==> #[trigger] r@[b] == mul(c, b as u8)
))]
const fn products(c: u8) -> [u8; 256] {
    let mut out = [0u8; 256];
    let mut b = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant b <= 256, forall|j: int| 0 <= j < b ==> #[trigger] out@[j] == mul(c, j as u8),
        decreases 256 - b
    ))]
    while b < 256 {
        out[b] = multiply(c, b as u8);
        b += 1;
    }
    out
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Products([[u8; 256]; 256]);

#[cfg(verus_keep_ghost)]
verus! {
impl Products {
    #[verifier::type_invariant]
    spec fn correct(&self) -> bool {
        forall|c: int, b: int| 0 <= c < 256 && 0 <= b < 256 ==>
            #[trigger] self.0@[c]@[b] == mul(c as u8, b as u8)
    }
}
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) const fn products_table() -> Products {
    let mut table = [[0u8; 256]; 256];
    let mut c = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant c <= 256, forall|i: int, b: int| 0 <= i < c && 0 <= b < 256 ==>
            #[trigger] table@[i]@[b] == mul(i as u8, b as u8),
        decreases 256 - c
    ))]
    while c < 256 {
        table[c] = products(c as u8);
        c += 1;
    }
    Products(table)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_some() == (old(dst)@.len() == src@.len()),
        final(dst)@.len() == old(dst)@.len(),
        r.is_none() ==> final(dst)@ == old(dst)@,
        r.is_some() ==> forall|j: int| 0 <= j < src@.len() ==> #[trigger] final(dst)@[j]
            == old(dst)@[j] ^ mul(c, src@[j])
))]
pub(crate) fn mul_slice_xor(table: &Products, dst: &mut [u8], src: &[u8], c: u8) -> Option<()> {
    if dst.len() != src.len() {
        return None;
    }
    #[cfg(verus_keep_ghost)]
    proof! { use_type_invariant(table); }
    let row = &table.0[c as usize];
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            i <= src@.len(), dst@.len() == src@.len(), old(dst)@.len() == src@.len(),
            forall|b: int| 0 <= b < 256 ==> #[trigger] row@[b] == mul(c, b as u8),
            forall|j: int| 0 <= j < i ==> #[trigger] dst@[j] == old(dst)@[j] ^ mul(c, src@[j]),
            forall|j: int| i <= j < src@.len() ==> #[trigger] dst@[j] == old(dst)@[j],
        decreases src@.len() - i
    ))]
    while i < src.len() {
        dst[i] ^= row[src[i] as usize];
        i += 1;
    }
    Some(())
}

#[cfg(verus_keep_ghost)]
verus! {
// A column is a polynomial with n coefficients, highest degree first.
// Evaluation is one row of the Vandermonde matrix in reversed column order.
spec fn eval(p: Seq<u8>, x: u8) -> u8
    decreases p.len()
{
    if p.len() == 0 { 0 }
    else { mul(x, eval(p.drop_last(), x)) ^ p.last() }
}

// lift(q, a, b) represents (X + a) q(X) + b. In characteristic two, the
// difference of evaluations is their XOR.
spec fn lift(q: Seq<u8>, a: u8, b: u8) -> Seq<u8>
    decreases q.len()
{
    if q.len() == 0 { seq![b] }
    else { lift(q.drop_last(), a, q.last()).push(mul(a, q.last()) ^ b) }
}

spec fn quotient(p: Seq<u8>, a: u8) -> Seq<u8>
    decreases p.len()
{
    if p.len() <= 1 { Seq::empty() }
    else { quotient(p.drop_last(), a).push(eval(p.drop_last(), a)) }
}

proof fn right_distribute(x: u8, y: u8, z: u8)
    ensures mul(x ^ y, z) == (mul(x, z) ^ mul(y, z))
{
    commute(x ^ y, z);
    distribute(z, x, y);
    commute(x, z);
    commute(y, z);
}

proof fn eval_lift(q: Seq<u8>, a: u8, b: u8, x: u8)
    ensures lift(q, a, b).len() == q.len() + 1,
        eval(lift(q, a, b), x) == (mul(x ^ a, eval(q, x)) ^ b)
    decreases q.len()
{
    if q.len() == 0 {
        identities(x);
        identities(x ^ a);
        zero(b);
        assert(lift(q, a, b).drop_last() =~= q);
        reveal_with_fuel(eval, 2);
    } else {
        let r = q.drop_last();
        let c = q.last();
        let d = x ^ a;
        let y = eval(r, x);
        eval_lift(r, a, c, x);
        let h = lift(r, a, c);
        assert(lift(q, a, b).drop_last() =~= h);
        distribute(x, mul(d, y), c);
        exchange(x, d, y);
        distribute(d, mul(x, y), c);
        right_distribute(x, a, c);
        let u = mul(x, mul(d, y));
        let v = mul(x, c);
        let w = mul(a, c);
        assert((u ^ v) ^ (w ^ b) == (u ^ (v ^ w)) ^ b) by (bit_vector);
        assert(eval(lift(q, a, b), x) == ((u ^ v) ^ (w ^ b)));
        assert(mul(d, eval(q, x)) == (u ^ (v ^ w)));
    }
}

proof fn decompose(p: Seq<u8>, a: u8)
    requires p.len() > 0
    ensures quotient(p, a).len() + 1 == p.len(),
        lift(quotient(p, a), a, eval(p, a)) == p
    decreases p.len()
{
    let r = p.drop_last();
    if p.len() == 1 {
        identities(a);
        zero(p.last());
        reveal_with_fuel(eval, 2);
        assert(eval(p, a) == p.last());
        assert(seq![p.last()] =~= p);
    } else {
        decompose(r, a);
        let q = quotient(p, a);
        assert(q.drop_last() =~= quotient(r, a));
        let u = mul(a, eval(r, a));
        let v = p.last();
        assert(u ^ (u ^ v) == v) by (bit_vector);
        assert(lift(q, a, eval(p, a)) == r.push(v));
        assert(r.push(v) =~= p);
    }
}

proof fn difference(p: Seq<u8>, a: u8, x: u8)
    requires p.len() > 0
    ensures quotient(p, a).len() + 1 == p.len(),
        eval(p, x) == (mul(x ^ a, eval(quotient(p, a), x)) ^ eval(p, a))
{
    decompose(p, a);
    eval_lift(quotient(p, a), a, eval(p, a), x);
}
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn distinct(xs: Seq<u8>) -> bool {
    &&& forall|i: int| 0 <= i < xs.len() ==> #[trigger] xs[i] < 24
    &&& forall|i: int, j: int| 0 <= i < j < xs.len() ==> #[trigger] xs[i] != #[trigger] xs[j]
}

spec fn samples(p: Seq<u8>, xs: Seq<u8>) -> Seq<u8> {
    Seq::new(xs.len(), |i: int| eval(p, xs[i]))
}

proof fn divisor(x: u8, a: u8)
    requires x < 24, a < 24, x != a
    ensures 0 < (x ^ a) < 32
{
    assert(0 < (x ^ a) < 32) by (bit_vector)
        requires x < 24, a < 24, x != a;
}

proof fn prefix(xs: Seq<u8>)
    requires distinct(xs), xs.len() > 0
    ensures distinct(xs.drop_last()), xs.last() < 24,
        forall|i: int| 0 <= i < xs.len() - 1 ==> #[trigger] xs[i] != xs.last()
{
    assert(xs[xs.len() - 1] == xs.last());
}

proof fn divide(d: u8, b: u8, y: u8)
    requires 0 < d < 32
    ensures (mul(d, mul(INVERSE[d as int], y ^ b)) ^ b) == y,
        mul(INVERSE[d as int], (mul(d, y) ^ b) ^ b) == y
{
    cancel(d, y ^ b);
    exchange(d, INVERSE[d as int], y ^ b);
    cancel(d, y);
    let z = mul(d, y);
    assert((y ^ b) ^ b == y && (z ^ b) ^ b == z) by (bit_vector);
}

// Constructive invertibility. For arbitrary observations at distinct labels,
// eliminate the last label a, interpolate the divided differences, then lift.
// The same elimination forces any other solution to be the one constructed.
proof fn vandermonde(xs: Seq<u8>, ys: Seq<u8>) -> (p: Seq<u8>)
    requires distinct(xs), xs.len() == ys.len()
    ensures p.len() == xs.len(), samples(p, xs) == ys,
        forall|other: Seq<u8>| other.len() == xs.len() &&
            #[trigger] samples(other, xs) == ys ==> other == p
    decreases xs.len()
{
    if xs.len() == 0 {
        assert(samples(Seq::empty(), xs) =~= ys);
        assert forall|other: Seq<u8>| other.len() == xs.len() &&
            #[trigger] samples(other, xs) == ys implies other == Seq::<u8>::empty() by {
            assert(other =~= Seq::<u8>::empty());
        }
        Seq::empty()
    } else {
        prefix(xs);
        let a = xs.last();
        let b = ys.last();
        let rest = xs.drop_last();
        let reduced = Seq::new(rest.len(), |i: int|
            mul(INVERSE[(xs[i] ^ a) as int], ys[i] ^ b));
        let q = vandermonde(rest, reduced);
        let p = lift(q, a, b);
        eval_lift(q, a, b, a);
        zero(a);
        zero(b);
        assert forall|i: int| 0 <= i < xs.len() implies #[trigger] samples(p, xs)[i] == ys[i] by {
            if i < rest.len() {
                let x = xs[i];
                divisor(x, a);
                assert(samples(q, rest)[i] == reduced[i]);
                eval_lift(q, a, b, x);
                divide(x ^ a, b, ys[i]);
            }
        }
        assert(samples(p, xs) =~= ys);
        assert forall|r: Seq<u8>| r.len() == xs.len() &&
            #[trigger] samples(r, xs) == ys implies r == p by {
            assert(samples(r, xs)[xs.len() - 1] == b);
            let u = quotient(r, a);
            decompose(r, a);
            assert forall|i: int| 0 <= i < rest.len() implies
                #[trigger] samples(u, rest)[i] == reduced[i] by {
                let x = xs[i];
                divisor(x, a);
                assert(samples(r, xs)[i] == ys[i]);
                difference(r, a, x);
                divide(x ^ a, b, eval(u, x));
            }
            assert(samples(u, rest) =~= reduced);
            assert(u == q);
        }
        p
    }
}
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn dot(row: Seq<u8>, values: Seq<u8>, n: nat) -> u8
    decreases n
{
    if n == 0 { 0 }
    else { dot(row, values, (n - 1) as nat) ^ mul(row[n - 1], values[n - 1]) }
}

spec fn sum(row: Seq<u8>, n: nat) -> u8
    decreases n
{
    if n == 0 { 0 } else { sum(row, (n - 1) as nat) ^ row[n - 1] }
}

spec fn scale(c: u8, x: u8, a: u8, t: u8) -> u8 {
    mul(mul(c, t ^ a), INVERSE[(x ^ a) as int])
}

spec fn adjust(old: Seq<u8>, xs: Seq<u8>, a: u8, t: u8) -> Seq<u8> {
    Seq::new(old.len(), |i: int| scale(old[i], xs[i], a, t))
}

spec fn weights(xs: Seq<u8>, t: u8) -> Seq<u8>
    decreases xs.len()
{
    if xs.len() == 0 { Seq::empty() } else {
        let c = adjust(weights(xs.drop_last(), t), xs, xs.last(), t);
        c.push(sum(c, c.len()) ^ 1)
    }
}

proof fn weight_count(xs: Seq<u8>, t: u8)
    ensures weights(xs, t).len() == xs.len()
    decreases xs.len()
{
    if xs.len() > 0 { weight_count(xs.drop_last(), t); }
}

proof fn term(c: u8, x: u8, a: u8, t: u8, y: u8, b: u8)
    requires x < 24, a < 24, x != a
    ensures mul(scale(c, x, a, t), mul(x ^ a, y) ^ b) ==
        (mul(t ^ a, mul(c, y)) ^ mul(scale(c, x, a, t), b))
{
    let h = t ^ a;
    let d = x ^ a;
    divisor(x, a);
    distribute(scale(c, x, a, t), mul(d, y), b);
    associate(mul(c, h), INVERSE[d as int], mul(d, y));
    cancel(d, y);
    associate(c, h, y);
    exchange(c, h, y);
}

// The old interpolator acts on divided differences. Distribute the scale
// and collect the coefficient of the last observed value separately.
proof fn adjusted_prefix(p: Seq<u8>, xs: Seq<u8>, t: u8, old: Seq<u8>, n: nat)
    requires distinct(xs), xs.len() == p.len(), old.len() + 1 == xs.len(), n <= old.len()
    ensures ({
        let a = xs.last();
        let c = adjust(old, xs, a, t);
        dot(c, samples(p, xs), n) ==
            (mul(t ^ a, dot(old, samples(quotient(p, a), xs.drop_last()), n))
             ^ mul(sum(c, n), eval(p, a)))
    })
    decreases n
{
    let a = xs.last();
    let b = eval(p, a);
    let h = t ^ a;
    let c = adjust(old, xs, a, t);
    if n == 0 {
        identities(h);
        zero(0);
    } else {
        prefix(xs);
        let i = n - 1;
        let x = xs[i];
        let q = quotient(p, a);
        let y = eval(q, x);
        let v = dot(old, samples(q, xs.drop_last()), i as nat);
        let s = sum(c, i as nat);
        adjusted_prefix(p, xs, t, old, i as nat);
        difference(p, a, x);
        term(old[i], x, a, t, y, b);
        distribute(h, v, mul(old[i], y));
        right_distribute(s, c[i], b);
        regroup(mul(h, v), mul(s, b), mul(h, mul(old[i], y)), mul(c[i], b));
    }
}

proof fn same_prefix(u: Seq<u8>, v: Seq<u8>, ys: Seq<u8>, n: nat)
    requires n <= u.len(), n <= v.len(), u.take(n as int) == v.take(n as int)
    ensures dot(u, ys, n) == dot(v, ys, n), sum(u, n) == sum(v, n)
    decreases n
{
    if n > 0 {
        assert(u.take(n as int)[n - 1] == u[n - 1]);
        assert(v.take(n as int)[n - 1] == v[n - 1]);
        assert(u.take(n - 1) =~= v.take(n - 1));
        same_prefix(u, v, ys, (n - 1) as nat);
    }
}

proof fn reconstruct(p: Seq<u8>, xs: Seq<u8>, t: u8)
    requires distinct(xs), xs.len() == p.len()
    ensures dot(weights(xs, t), samples(p, xs), xs.len()) == eval(p, t)
    decreases xs.len()
{
    if xs.len() > 0 {
        prefix(xs);
        let a = xs.last();
        let b = eval(p, a);
        let rest = xs.drop_last();
        let n = rest.len();
        let old = weights(rest, t);
        let c = adjust(old, xs, a, t);
        let s = sum(c, n);
        weight_count(rest, t);
        difference(p, a, t);
        reconstruct(quotient(p, a), rest, t);
        adjusted_prefix(p, xs, t, old, n);
        assert(weights(xs, t).take(n as int) =~= c.take(n as int));
        same_prefix(weights(xs, t), c, samples(p, xs), n);
        right_distribute(s, 1, b);
        identities(b);
        let h = mul(t ^ a, eval(quotient(p, a), t));
        let z = mul(s, b);
        assert((h ^ z) ^ (z ^ b) == h ^ b) by (bit_vector);
    }
}
}

#[cfg(verus_keep_ghost)]
verus! {
spec fn data_labels(n: nat) -> Seq<u8> {
    Seq::new(n, |i: int| i as u8)
}

spec fn symbol(data: Seq<u8>, t: u8) -> u8 {
    if t < data.len() { data[t as int] }
    else { dot(weights(data_labels(data.len()), t), data, data.len()) }
}

spec fn received(data: Seq<u8>, xs: Seq<u8>) -> Seq<u8> {
    Seq::new(xs.len(), |i: int| symbol(data, xs[i]))
}

// Normalize at data positions 0..n. The identity rows and every generated
// check are evaluations of this single polynomial, for arbitrary data.
proof fn systematic(p: Seq<u8>, data: Seq<u8>, x: u8)
    requires p.len() == data.len() <= 20,
        samples(p, data_labels(data.len())) == data
    ensures symbol(data, x) == eval(p, x)
{
    let base = data_labels(data.len());
    if x < data.len() {
        assert(base[x as int] == x);
        assert(samples(p, base)[x as int] == data[x as int]);
    } else {
        assert(distinct(base));
        reconstruct(p, base, x);
    }
}

// Arbitrary byte values, any n surviving positions in any order, and any
// target. In particular every erased data position is recovered exactly.
proof fn exact_recovery(data: Seq<u8>, xs: Seq<u8>, t: u8)
    requires xs.len() == data.len() <= 20, distinct(xs)
    ensures dot(weights(xs, t), received(data, xs), xs.len()) == symbol(data, t),
        t < data.len() ==> dot(weights(xs, t), received(data, xs), xs.len()) == data[t as int]
{
    let base = data_labels(data.len());
    assert(distinct(base));
    let p = vandermonde(base, data);
    assert forall|i: int| 0 <= i < xs.len() implies
        #[trigger] received(data, xs)[i] == samples(p, xs)[i] by {
        systematic(p, data, xs[i]);
    }
    assert(received(data, xs) =~= samples(p, xs));
    systematic(p, data, t);
    reconstruct(p, xs, t);
}

// n - 1 correct observations alone do not determine an arbitrary missing
// data byte. Construct two compatible columns that differ at exactly the
// requested observation among the n constraints.
proof fn one_short(xs: Seq<u8>, t: u8, seen: Seq<u8>) -> (pair: (Seq<u8>, Seq<u8>))
    requires xs.len() == seen.len() < 20, t <= xs.len(), distinct(xs.push(t))
    ensures
        pair.0.len() == xs.len() + 1, pair.1.len() == xs.len() + 1,
        received(pair.0, xs) == seen, received(pair.1, xs) == seen,
        pair.0[t as int] != pair.1[t as int]
{
    let base = data_labels(xs.len() + 1);
    let p = vandermonde(xs.push(t), seen.push(0));
    let q = vandermonde(xs.push(t), seen.push(1));
    let u = samples(p, base);
    let v = samples(q, base);
    assert forall|i: int| 0 <= i < xs.len() implies
        received(u, xs)[i] == #[trigger] seen[i] && received(v, xs)[i] == seen[i] by {
        systematic(p, u, xs[i]);
        systematic(q, v, xs[i]);
        assert(samples(p, xs.push(t))[i] == seen[i]);
        assert(samples(q, xs.push(t))[i] == seen[i]);
    }
    assert(received(u, xs) =~= seen);
    assert(received(v, xs) =~= seen);
    assert(base[t as int] == t);
    assert(samples(p, xs.push(t))[xs.len() as int] == 0);
    assert(samples(q, xs.push(t))[xs.len() as int] == 1);
    (u, v)
}

spec fn column(units: Seq<Seq<u8>>, j: int) -> Seq<u8> {
    Seq::new(units.len(), |i: int| if j < units[i].len() { units[i][j] } else { 0u8 })
}

// Lift the byte theorem to an arbitrary object inside a concatenated unit.
// The inputs model complete, authenticated survivors. The bulk kernel must
// apply the supplied coefficients at matching offsets.
proof fn exact_object(units: Seq<Seq<u8>>, survivors: Seq<Seq<u8>>, xs: Seq<u8>,
                      row: Seq<u8>, t: u8, offset: nat, size: nat)
    requires
        t < units.len() == xs.len() <= 20, distinct(xs),
        offset + size <= units[t as int].len(),
        row.len() >= xs.len(), row.take(xs.len() as int) == weights(xs, t),
        forall|j: int| offset <= j < offset + size ==>
            #[trigger] column(survivors, j) == received(column(units, j), xs)
    ensures
        Seq::new(size, |k: int| dot(row, column(survivors, offset + k), xs.len()))
            == units[t as int].subrange(offset as int, (offset + size) as int)
{
    let recovered = Seq::new(size, |k: int| dot(row, column(survivors, offset + k), xs.len()));
    let wanted = units[t as int].subrange(offset as int, (offset + size) as int);
    let w = weights(xs, t);
    assert(w.take(xs.len() as int) =~= w);
    assert forall|k: int| 0 <= k < size implies #[trigger] recovered[k] == wanted[k] by {
        let j = offset + k;
        exact_recovery(column(units, j), xs, t);
        same_prefix(row, w, column(survivors, j), xs.len());
        assert(column(units, j)[t as int] == units[t as int][j]);
    }
    assert(recovered =~= wanted);
}

spec fn valid(n: usize, m: usize, t: usize, xs: Seq<u8>) -> bool {
    &&& 1 <= n <= 20
    &&& 1 <= m <= 4
    &&& 5 * m <= n + 4
    &&& t < n + m
    &&& xs.len() == n
    &&& distinct(xs)
    &&& forall|i: int| 0 <= i < xs.len() ==> #[trigger] xs[i] < n + m && xs[i] != t
}
}

// The format caps checks at ceil(n/5), equivalently 5*m <= n+4.
// Validate dimensions before doing arithmetic on caller-supplied sizes.
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == valid(n, m, t, xs@)))]
fn valid_positions(n: usize, m: usize, t: usize, xs: &[u8]) -> bool {
    if n == 0 || n > 20 || m == 0 || m > 4 || 5 * m > n + 4 || t >= n + m || xs.len() != n {
        return false;
    }
    let mut i = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            1 <= n <= 20, 1 <= m <= 4, 5 * m <= n + 4,
            t < n + m, xs.len() == n, i <= n,
            forall|k: int| 0 <= k < i ==> #[trigger] xs@[k] < n + m && xs@[k] != t,
            forall|j: int, k: int| 0 <= j < k < i ==> #[trigger] xs@[j] != #[trigger] xs@[k],
        decreases n - i
    ))]
    while i < n {
        let x = xs[i] as usize;
        if x >= n + m || x == t {
            return false;
        }
        let mut j = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                j <= i < xs.len(),
                forall|k: int| 0 <= k < j ==> #[trigger] xs@[k] != xs@[i as int],
            decreases i - j
        ))]
        while j < i {
            if xs[j] == xs[i] {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

// Extend the interpolating row by one surviving position a at a time.
// Multiply each old coefficient by (t + a)/(x + a), then make the
// coefficients sum to one. Only the first n entries are used.
#[cfg_attr(verus_keep_ghost, verus_spec(r =>
    ensures
        r.is_some() == valid(n, m, t, xs@),
        r.is_some() ==> r.unwrap()@.take(n as int) == weights(xs@, t as u8),
        r.is_some() ==> (forall|data: Seq<u8>| data.len() == n ==>
            dot(r.unwrap()@, #[trigger] received(data, xs@), n as nat) == symbol(data, t as u8))
))]
pub(crate) fn row(n: usize, m: usize, t: usize, xs: &[u8]) -> Option<[u8; 20]> {
    if !valid_positions(n, m, t, xs) {
        return None;
    }
    let mut out = [0u8; 20];
    let mut k = 0;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            valid(n, m, t, xs@), k <= n,
            out@.take(k as int) == weights(xs@.take(k as int), t as u8),
        decreases n - k
    ))]
    while k < n {
        let a = xs[k];
        let mut sum_so_far = 0u8;
        let mut j = 0;
        #[cfg(verus_keep_ghost)]
        proof! { weight_count(xs@.take(k as int), t as u8); }
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                valid(n, m, t, xs@), j <= k < n, a == xs@[k as int],
                ({
                    let old = weights(xs@.take(k as int), t as u8);
                    let c = adjust(old, xs@.take(k + 1), a, t as u8);
                    &&& old.len() == k
                    &&& sum_so_far == sum(c, j as nat)
                    &&& forall|i: int| 0 <= i < j ==> #[trigger] out@[i] == c[i]
                    &&& forall|i: int| j <= i < k ==> #[trigger] out@[i] == old[i]
                }),
            decreases k - j
        ))]
        while j < k {
            #[cfg(verus_keep_ghost)]
            proof! { divisor(xs@[j as int], a); }
            let d = (xs[j] ^ a) as usize;
            let coefficient = multiply(multiply(out[j], t as u8 ^ a), INVERSE[d]);
            out[j] = coefficient;
            sum_so_far ^= coefficient;
            j += 1;
        }
        out[k] = sum_so_far ^ 1;
        #[cfg(verus_keep_ghost)]
        proof! {
            let extended = xs@.take(k + 1);
            assert(extended.drop_last() =~= xs@.take(k as int));
            assert(out@.take(k + 1) =~= weights(extended, t as u8));
        }
        k += 1;
    }
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(xs@.take(n as int) =~= xs@);
        let target = t as u8;
        assert forall|data: Seq<u8>| data.len() == n implies
            dot(out@, #[trigger] received(data, xs@), n as nat) == symbol(data, target) by {
            exact_recovery(data, xs@, target);
            let w = weights(xs@, target);
            assert(w.take(n as int) =~= w);
            same_prefix(out@, w, received(data, xs@), n as nat);
        }
    }
    Some(out)
}

#[cfg(test)]
#[path = "weights_tests.rs"]
pub(crate) mod tests;
