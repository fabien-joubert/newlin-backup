use super::*;
use std::collections::BTreeMap;

#[test]
fn rejection_edges_match_existing_campaigns() {
    assert_eq!(reduce(1, 0), None);
    for n in (1..=257u64).chain([1 << 32, 1 << 63, (1 << 63) + 1, u64::MAX]) {
        let cut = n.wrapping_neg() % n;
        for x in [0, 1, cut.saturating_sub(1), cut, n - 1, n, u64::MAX] {
            assert_eq!(reduce(x, n), (x >= cut).then_some(x % n), "x={x} n={n}");
        }
    }
}

// Exact integer weights with the common denominator (k+1)...n.
fn enumerate(n: u8, next: u8, slots: &mut [u8], counts: &mut BTreeMap<u16, usize>) {
    if next == n {
        let mask = slots.iter().fold(0u16, |m, &x| m | (1 << x));
        assert_eq!(mask.count_ones() as usize, slots.len());
        *counts.entry(mask).or_default() += 1;
        return;
    }
    for draw in 0..=next {
        let mut branch = slots.to_vec();
        replace(&mut branch, draw as u64, next);
        enumerate(n, next + 1, &mut branch, counts);
    }
}

#[test]
fn every_small_subset_has_the_same_multiplicity() {
    for n in 0..=8u8 {
        for k in 1..=n + 1 {
            let first = n.min(k);
            let mut counts = BTreeMap::new();
            enumerate(n, first, &mut (0..first).collect::<Vec<_>>(), &mut counts);
            for mask in 0..1u16 << n {
                if mask.count_ones() == first as u32 {
                    assert_eq!(
                        counts.get(&mask).copied(),
                        Some((1..=(n - first) as usize).product())
                    );
                }
            }
        }
    }
}

#[test]
fn only_the_drawn_slot_changes() {
    for i in [0, 1, 2, 3, 4, u64::MAX] {
        let mut slots = [12, 13, 14];
        replace(&mut slots, i, 15);
        for (j, &item) in slots.iter().enumerate() {
            assert_eq!(item, if j as u64 == i { 15 } else { 12 + j });
        }
    }
}
