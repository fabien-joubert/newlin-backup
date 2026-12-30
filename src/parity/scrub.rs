//! Inspect the signed directory page by page. Duplicate detection uses the
//! encrypted external sort, never a repository-sized in-memory member map.
use super::*;
use read::{available, candidate, reconstruct};

fn simulate(store: &dyn ReadStore, g: &Group) -> Result<()> {
    let hidden = &g.units[0];
    for obj in hidden {
        let decoded = g.recover(obj, |other| {
            if hidden.iter().any(|o| o.name == other.name) {
                return Err(invalid("masked unit reached decoder"));
            }
            other.read(store).map(Some)
        })?;
        if obj.read(store)? != decoded {
            return Err(invalid("loss simulation mismatch"));
        }
    }
    Ok(())
}
fn exercise(
    store: &dyn ReadStore,
    g: &Group,
    r: &mut AuditReport,
    o: &mut Observer<'_>,
) -> Result<()> {
    let mut missing = BTreeSet::new();
    let mut valid = 0;
    let generated = g.generate(g.parity.len(), |obj| {
        if let Some(raw) = available(&[store], obj, o)? {
            return Ok(raw);
        }
        missing.insert(obj.name.clone());
        reconstruct(&[store], g, obj, o)
    })?;
    for (bytes, expected) in generated.into_iter().zip(g.check_shards()) {
        if !expected.valid(&bytes)? {
            o.damage(&expected.name, Damage::Corrupt)?;
            return Err(invalid("parity disagrees with protected data"));
        }
        if let Some(actual) = available(&[store], &expected, o)? {
            if actual != bytes {
                return Err(invalid("parity bytes disagree"));
            }
            valid += 1;
        } else {
            o.resolve(&expected.name, Resolution::Reconstructed)?;
        }
    }
    let missing_units = g
        .units
        .iter()
        .filter(|u| u.iter().any(|obj| missing.contains(&obj.name)))
        .count();
    o.report.margins.push(GroupMargin {
        index: o.report.checked_groups,
        missing_units,
        valid_checks: valid,
    });
    o.report.checked_groups += 1;
    r.recalculated_groups += 1;
    if r.options.simulate_loss && missing_units == 0 && valid == g.parity.len() {
        simulate(store, g)?;
        r.simulated_groups += 1;
    }
    Ok(())
}

impl<S: ReadStore> Repository<S> {
    pub(crate) fn scrub_parity(&self, r: &mut AuditReport) -> IntegrityResult<()> {
        let mut o = Observer::new(self.head, CheckScope::Groups, None);
        let result = (|| {
            o.report.inspection = Some((self.store.location()?, std::time::SystemTime::now()));
            let deep = r.options.level != AuditLevel::Structure;
            let mut covered = 0;
            if let Some(dir) = Directory::find(&self.store, &self.owner, self.head)? {
                covered = dir.head.sequence;
                if dir.head != self.head
                    && self
                        .publication_at(covered)?
                        .is_none_or(|(pin, _)| pin != dir.head)
                {
                    return Err(invalid("unrelated directory"));
                }
                o.report.protected_through = Some(dir.head);
                o.report.active = Some(dir.level);
                let mut names = browse::AuditSort::new(self.store.local_root());
                let mut first = None;
                let mut bound = false;
                let mut index = 0;
                for page in dir.pages(&self.store, &self.owner) {
                    let page = page?;
                    if deep {
                        for i in 0..COPIES {
                            let name = page_name(&page.id, i)?;
                            let (raw, damage) = candidate(&self.store, &name)?;
                            match raw {
                                Some(raw) if decrypt(&self.owner, &page.id, &raw).is_ok() => {}
                                Some(_) => o.damage(&name, Damage::Corrupt)?,
                                None => o.damage(&name, damage)?,
                            }
                        }
                    }
                    for g in page.groups {
                        for obj in g.objects() {
                            names.push(obj.name.as_bytes().to_vec())?;
                            if obj.name == commit_name(covered) && obj.digest == dir.head.digest {
                                bound = true;
                            }
                            if obj.name == commit_name(1) {
                                first = Some(obj.clone());
                            }
                        }
                        match r.options.level {
                            AuditLevel::Structure => {}
                            AuditLevel::Integrity => {
                                inspect::group(&self.store, &g, index, &mut o)?;
                            }
                            AuditLevel::Recoverability => exercise(&self.store, &g, r, &mut o)?,
                        }
                        index += 1;
                    }
                }
                let mut previous = Vec::<u8>::new();
                names.finish(|key| {
                    if previous == key {
                        return Err(invalid("duplicate protected object"));
                    }
                    previous.clear();
                    previous.extend(key);
                    Ok(())
                })?;
                let first = first.ok_or_else(|| invalid("missing genesis binding"))?;
                if !bound {
                    return Err(invalid("unbound parity head"));
                }
                if deep {
                    for i in 0..COPIES {
                        available(
                            &[&self.store],
                            &Object {
                                name: bootstrap(i),
                                ..first.clone()
                            },
                            &mut o,
                        )?;
                        available(
                            &[&self.store],
                            &Object {
                                name: root_name(covered, dir.level, i),
                                digest: hash(&dir.raw, None)?,
                                size: dir.raw.len(),
                            },
                            &mut o,
                        )?;
                    }
                }
            } else if enabled(&self.store)? {
                o.damage("q", Damage::Missing)?;
            }
            let policy = self.policy_raw()?;
            o.report.configured = Some(policy);
            if covered < self.head.sequence || o.report.active != Some(Parity::Twenty) {
                let snapshots = self.snapshots_raw()?;
                if snapshots.iter().any(|b| {
                    b.requested_parity != Parity::Off
                        && (b.id.sequence() > covered || Some(b.requested_parity) > o.report.active)
                }) {
                    o.report.gaps = self.coverage(&self.store, snapshots, true)?;
                }
            }
            o.report.protection = if !o.report.gaps.is_empty()
                || policy != Parity::Off
                    && (covered < self.head.sequence || Some(policy) > o.report.active)
            {
                ProtectionStatus::Incomplete
            } else if covered < self.head.sequence {
                ProtectionStatus::Disabled
            } else {
                ProtectionStatus::Complete
            };
            for incident in &mut o.report.incidents {
                if incident.resolution == Resolution::Pending {
                    incident.resolution = Resolution::Degraded;
                }
            }
            Ok(())
        })();
        o.finish(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Bytes(BTreeMap<String, Vec<u8>>);
    impl ReadStore for Bytes {
        fn location(&self) -> Result<Id> {
            Ok([0; 32])
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            Ok(self.0.get(key).cloned())
        }
    }
    #[test]
    fn inconsistent_check_with_correct_recorded_digest() -> Result<()> {
        crypto::init()?;
        let data = b"original".to_vec();
        let name = pack::name(&[1; 32]);
        let obj = Object {
            name: name.clone(),
            size: data.len(),
            digest: hash(&data, None)?,
        };
        let wrong = b"badbytes".to_vec();
        let digest = hash(&wrong, None)?;
        let store = Bytes(BTreeMap::from([
            (name, data),
            (parity_name(&digest), wrong),
        ]));
        let g = Group {
            units: vec![vec![obj]],
            parity: vec![digest],
        };
        let pin = Snapshot {
            repository: [0; 32],
            sequence: 1,
            digest: [0; 32],
        };
        let mut o = Observer::new(pin, CheckScope::Groups, None);
        assert!(inspect::group(&store, &g, 0, &mut o)?.is_empty());
        assert_eq!(o.report.margins[0].valid_checks, 1);
        let mut r = AuditReport::new(
            pin,
            store.location()?,
            AuditTarget::Parity,
            AuditOptions {
                level: AuditLevel::Recoverability,
                ..Default::default()
            },
        );
        assert!(exercise(&store, &g, &mut r, &mut o).is_err());
        assert_eq!(r.recalculated_groups, 0);
        assert_eq!(o.report.incidents[0].damage, Damage::Corrupt);
        Ok(())
    }
}
