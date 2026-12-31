//! Byte-level cross-checks at the boundary between the proof and the codec.
use super::*;
use std::collections::HashMap;
use tape_reed_solomon::ReedSolomon;
use weights::tests::{Reference, product};

#[test]
fn bulk_xor_matches_every_scalar_product() {
    // A nonzero accumulator, an odd tail and an unaligned start exercise the
    // XOR path separately from a zero-initialized first contribution.
    let input: Vec<u8> = (0..259).map(|i| i as u8).collect();
    for x in 0..=255 {
        let mut dest = [0x5a; 259];
        mul_slice_xor(&mut dest[1..258], &input[1..258], x);
        assert_eq!((dest[0], dest[258]), (0x5a, 0x5a));
        for i in 1..258 {
            assert_eq!(dest[i], 0x5a ^ product(x, input[i]), "x={x} i={i}");
        }
    }
}

struct Fixture {
    group: Group,
    objects: HashMap<String, (usize, Vec<u8>)>,
    padded: Vec<Vec<u8>>,
    legacy: ReedSolomon,
}

impl Fixture {
    fn new(n: usize, m: usize) -> Result<Self> {
        let mut group = Group::default();
        let mut objects = HashMap::new();
        let mut padded = Vec::new();
        for i in 0..n {
            // Basis columns followed by unequal, asymmetric payloads.
            let mut raw = vec![0; n];
            raw[i] = 1;
            raw.extend((0..8 + i % 7).map(|j| (173 * i + 37 * j + 19) as u8));
            let mut unit = Vec::new();
            let count = 1 + i % 8;
            for k in 0..count {
                let part = &raw[raw.len() * k / count..raw.len() * (k + 1) / count];
                let name = format!("g{:064x}", i * 8 + k);
                unit.push(Object {
                    name: name.clone(),
                    size: part.len(),
                    digest: hash(part, None)?,
                });
                objects.insert(name, (i, part.to_vec()));
            }
            group.units.push(unit);
            padded.push(raw);
        }
        let width = group.width();
        for unit in &mut padded {
            unit.resize(width, 0);
        }
        let legacy = ReedSolomon::new(n, m).unwrap();
        let mut old = vec![vec![0; width]; m];
        legacy.encode_sep(&padded, &mut old).unwrap();
        let checks = group.generate(m, |o| Ok(objects[&o.name].1.clone()))?;
        assert_eq!(checks, old, "encode n={n} m={m}");
        for (i, bytes) in checks.into_iter().enumerate() {
            let digest = hash(&bytes, None)?;
            group.parity.push(digest);
            objects.insert(parity_name(&digest), (n + i, bytes.clone()));
            padded.push(bytes);
        }
        Ok(Self {
            group,
            objects,
            padded,
            legacy,
        })
    }

    fn load(&self, obj: &Object, mask: u32) -> Option<Vec<u8>> {
        let (i, bytes) = &self.objects[&obj.name];
        (mask & (1 << i) == 0).then(|| bytes.clone())
    }

    fn check(&self, mask: u32, oracle: &Reference) -> usize {
        let n = self.group.units.len();
        let m = self.group.parity.len();
        let context = || format!("n={n} m={m} loss mask={mask:#08x}");
        let mut survivors: Vec<_> = (0..n + m)
            .map(|i| (mask & (1 << i) == 0).then(|| self.padded[i].clone()))
            .collect();
        let positions: Vec<_> = (0..n + m)
            .filter(|&i| survivors[i].is_some())
            .take(n)
            .map(|i| i as u8)
            .collect();
        if positions.len() < n {
            // m+1 losses always include a data unit. No replica or other
            // protection group is supplied by this fixture.
            let target = mask.trailing_zeros() as usize;
            let wanted = &self.group.units[target][0];
            let failed = self.group.recover(wanted, |o| Ok(self.load(o, mask)));
            assert_eq!(
                failed.unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{}",
                context()
            );
            return 0;
        }
        self.legacy
            .reconstruct_data(&mut survivors)
            .unwrap_or_else(|e| panic!("{} {e}", context()));
        let mut restored = 0;
        for (target, unit) in survivors.iter().enumerate() {
            if mask & (1 << target) == 0 {
                continue;
            }
            let coefficients =
                weights::row(n, m, target, &positions).unwrap_or_else(|| panic!("{}", context()));
            assert_eq!(
                &coefficients[..n],
                oracle.weights(&positions, target as u8),
                "{} target={target}",
                context()
            );
            let mut result = vec![0; self.group.width()];
            for (&pos, c) in positions.iter().zip(coefficients) {
                mul_slice_xor(&mut result, &self.padded[pos as usize], c);
            }
            assert_eq!(result, self.padded[target], "{} target={target}", context());
            if target < n {
                assert_eq!(
                    unit.as_ref(),
                    Some(&result),
                    "{} legacy target={target}",
                    context()
                );
                for wanted in &self.group.units[target] {
                    let bytes = self
                        .group
                        .recover(wanted, |o| Ok(self.load(o, mask)))
                        .unwrap_or_else(|e| {
                            panic!("{} target={target} {} {e}", context(), wanted.name)
                        });
                    assert_eq!(
                        bytes,
                        self.objects[&wanted.name].1,
                        "{} {}",
                        context(),
                        wanted.name
                    );
                }
                restored += 1;
            }
        }
        restored
    }
}

// Enumerate unordered subsets directly, without scanning all 2^(n+m) masks.
fn subsets(upper: usize, left: usize, mask: u32, visit: &mut impl FnMut(u32)) {
    if left == 0 {
        visit(mask);
    } else {
        for i in left - 1..upper {
            subsets(i, left - 1, mask | (1 << i), visit);
        }
    }
}

#[test]
#[ignore = "all V3 erasures, including every first over-budget pattern"]
fn every_v3_erasure_pattern() -> Result<()> {
    crypto::init()?;
    let oracle = Reference::new();
    let mut shapes = BTreeSet::new();
    for n in 1..=20 {
        for rate in LEVELS {
            shapes.insert((n, rate.shards(n)?));
        }
    }
    assert_eq!(shapes.len(), 50);
    let (mut total, mut threshold, mut too_many, mut restored) = (0, 0, 0, 0);
    println!("data checks lost patterns recovered_data_units");
    for (n, m) in shapes {
        let fixture = Fixture::new(n, m)?;
        let mut binomial = 1;
        for k in 0..=m + 1 {
            let mut seen = BTreeSet::new();
            let mut recovered = 0;
            subsets(n + m, k, 0, &mut |mask| {
                assert_eq!(mask.count_ones() as usize, k);
                assert!(seen.insert(mask));
                recovered += fixture.check(mask, &oracle);
            });
            assert_eq!(seen.len(), binomial, "n={n} m={m} lost={k}");
            println!("{n} {m} {k} {} {recovered}", seen.len());
            if k <= m {
                total += seen.len();
                restored += recovered;
                if k == m {
                    threshold += seen.len();
                }
            } else {
                too_many += seen.len();
            }
            binomial = binomial * (n + m - k) / (k + 1);
        }
    }
    assert_eq!(
        (total, threshold, too_many, restored),
        (60391, 49196, 189167, 175474)
    );
    Ok(())
}

#[test]
fn multiple_bad_members_cost_one_position_and_damage_remains_visible() -> Result<()> {
    struct Store(HashMap<String, (usize, Vec<u8>)>);
    impl ReadStore for Store {
        fn location(&self) -> Result<Id> {
            Ok([7; 32])
        }
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(name).map(|(_, bytes)| bytes.clone()))
        }
    }

    crypto::init()?;
    let fixture = Fixture::new(11, 3)?;
    let group = &fixture.group;
    let mut store = Store(fixture.objects.clone());
    let targets = [&group.units[7][2], &group.units[7][5]];
    for obj in targets {
        store.0.remove(&obj.name);
    }
    let bad = &group.units[3][1].name;
    store.0.get_mut(bad).unwrap().1[0] ^= 0x80;
    let truncated = parity_name(&group.parity[1]);
    store.0.get_mut(&truncated).unwrap().1.pop();
    let pin = Snapshot {
        repository: [0; 32],
        sequence: 1,
        digest: [0; 32],
    };
    let mut observer = Observer::new(pin, CheckScope::Groups, None);
    for obj in targets {
        assert!(read::available(&[&store], obj, &mut observer)?.is_none());
        let data = read::reconstruct(&[&store], group, obj, &mut observer)?;
        assert_eq!(data, fixture.objects[&obj.name].1);
        assert!(obj.valid(&data)?);
        assert!(store.get(&obj.name)?.is_none());
        let incident = &observer.report.incidents[observer.positions[&obj.name]];
        assert_eq!(incident.damage, Damage::Missing);
        assert_eq!(incident.resolution, Resolution::Reconstructed);
    }
    for key in [bad, &truncated] {
        assert_eq!(
            observer.report.incidents[observer.positions[key]].damage,
            Damage::Corrupt
        );
    }
    // A fresh run with one further erasure must not use a previous repair.
    store.0.remove(&group.units[0][0].name);
    let mut fresh = Observer::new(pin, CheckScope::Groups, None);
    let wanted = targets[0];
    assert!(read::available(&[&store], wanted, &mut fresh)?.is_none());
    assert!(read::reconstruct(&[&store], group, wanted, &mut fresh).is_err());
    assert_eq!(
        fresh.report.incidents[0].resolution,
        Resolution::Unrecoverable
    );
    Ok(())
}

#[test]
fn changed_source_and_bad_extracted_digest_are_refused() -> Result<()> {
    crypto::init()?;
    let fixture = Fixture::new(1, 1)?;
    let group = &fixture.group;
    let obj = &group.units[0][0];
    // Bypass normal survivor authentication on the second read to exercise
    // the final size and object digest checks in isolation.
    for replacement in [None, Some(vec![]), Some(vec![0; obj.size])] {
        let mut calls = 0;
        let error = group
            .recover(obj, |other| {
                calls += 1;
                if calls == 1 {
                    Ok(fixture.load(other, 0))
                } else {
                    Ok(replacement.clone())
                }
            })
            .unwrap_err();
        assert_eq!(calls, 2);
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
    let denied = group.recover(obj, |_| Err(io::ErrorKind::PermissionDenied.into()));
    assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    Ok(())
}
