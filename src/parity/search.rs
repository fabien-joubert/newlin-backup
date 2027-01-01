//! An older directory supplies physical bytes only. It never replaces a view.
use super::*;

struct Search<'a> {
    store: &'a dyn ReadStore,
    owner: &'a ViewKey,
    name: &'a str,
    // A shared suffix need only be decoded once for each of the four thresholds.
    visited: BTreeSet<(Parity, Id)>,
}

impl<'a> Search<'a> {
    fn new(store: &'a dyn ReadStore, owner: &'a ViewKey, name: &'a str) -> Self {
        Self {
            store,
            owner,
            name,
            visited: BTreeSet::new(),
        }
    }
    fn later(&mut self, pin: Snapshot, observer: &mut Observer<'_>) -> Result<Option<Vec<u8>>> {
        positions::descend(pin.sequence, self.store.last_protection()?, &mut |n| {
            self.position(n, Some(pin), observer)
        })
    }

    fn position(
        &mut self,
        sequence: u64,
        required_pin: Option<Snapshot>,
        observer: &mut Observer<'_>,
    ) -> Result<Option<Vec<u8>>> {
        observer.report.searched_positions =
            positions::charge(observer.report.searched_positions, observer.budget).ok_or_else(
                || {
                    io::Error::new(
                        io::ErrorKind::Interrupted,
                        "protection search budget reached",
                    )
                },
            )?;
        observer.send(IntegrityEvent::Searching { sequence })?;
        for level in LEVELS {
            for i in 0..COPIES {
                let key = root_name(sequence, level, i);
                let (raw, damage) = read::candidate(self.store, &key)?;
                let Some(raw) = raw else {
                    if damage != Damage::Missing {
                        observer.damage(&key, damage)?;
                    }
                    continue;
                };
                let Ok(dir) = Directory::parse(self.owner, sequence, level, &raw) else {
                    observer.damage(&key, Damage::Corrupt)?;
                    continue;
                };
                if let Some(pin) = required_pin {
                    if pin.sequence == sequence {
                        if dir.head != pin {
                            observer.damage(&key, Damage::Corrupt)?;
                            continue;
                        }
                    } else {
                        // A newer catalog can cover a pinned historical view only
                        // when its signed tree binds that exact publication.
                        let commit = commit_name(pin.sequence);
                        match dir.group_for(self.store, self.owner, &commit) {
                            Ok(Some(g))
                                if g.objects()
                                    .any(|o| o.name == commit && o.digest == pin.digest) => {}
                            Ok(_) => continue,
                            Err(e) if read::damage_kind(&e).is_some() => {
                                observer.damage("k", Damage::Corrupt)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                }
                let mut pages = dir.pages(self.store, self.owner);
                while pages.next_id() != [0; 32] {
                    let id = pages.next_id();
                    if !self.visited.insert((level, id)) {
                        break;
                    }
                    let page = match pages.next().expect("nonempty catalog cursor") {
                        Ok(page) => page,
                        Err(e) if read::damage_kind(&e).is_some() => {
                            observer.damage(&page_name(&id, 0)?, Damage::Unreadable)?;
                            break;
                        }
                        Err(e) => return Err(e),
                    };
                    for group in page.groups {
                        let Some(obj) = group.objects().find(|o| o.name == self.name) else {
                            continue;
                        };
                        let source = RecoverySource {
                            object: self.name.to_owned(),
                            directory: dir.head,
                            level,
                        };
                        if let Some(bytes) = read::available(&[self.store], obj, observer)? {
                            observer.resolve(self.name, Resolution::Reread)?;
                            observer.report.recoveries.push(source);
                            return Ok(Some(bytes));
                        }
                        match read::reconstruct(&[self.store], &group, obj, observer) {
                            Ok(bytes) => {
                                observer.report.recoveries.push(source);
                                return Ok(Some(bytes));
                            }
                            Err(e) if e.kind() == io::ErrorKind::InvalidData => continue,
                            Err(e) => return Err(e),
                        }
                    }
                }
            }
        }
        Ok(None)
    }
}

pub(super) fn object(
    store: &dyn ReadStore,
    owner: &ViewKey,
    head: Snapshot,
    salvage: Option<u64>,
    name: &str,
    observer: &mut Observer<'_>,
) -> Result<Option<Vec<u8>>> {
    let mut search = Search::new(store, owner, name);
    if let Some(last) = salvage {
        // Isolated publications carry their own capabilities. The caller still
        // authenticates the requested segment, manifest and final file digest.
        for n in (1..=last).rev() {
            if let Some(bytes) = search.position(n, None, observer)? {
                return Ok(Some(bytes));
            }
        }
        return Ok(None);
    }
    let mut pin = head;
    loop {
        if let Some(bytes) = search.position(pin.sequence, Some(pin), observer)? {
            observer.report.protected_through = Some(pin);
            return Ok(Some(bytes));
        }
        if pin == head
            && let Some(bytes) = search.later(pin, observer)?
        {
            observer.report.protected_through = Some(pin);
            return Ok(Some(bytes));
        }
        if pin.sequence <= 1 {
            break;
        }
        // The normal opener may itself have needed parity for this root.
        let (_, root) = read::open_root_observed(
            store,
            owner,
            pin.sequence,
            head.sequence,
            Some(pin),
            observer,
        )?;
        pin.sequence -= 1;
        pin.digest = root.previous;
    }
    Ok(None)
}

/// Discovery rechecks the recovered signed publication and all hash links.
/// A saved position additionally requires the exact digest before decoding.
pub(super) fn journal(
    store: &dyn ReadStore,
    owner: &ViewKey,
    sequence: u64,
    last: u64,
    pin: Option<Snapshot>,
    observer: &mut Observer<'_>,
) -> Result<Vec<u8>> {
    let name = commit_name(sequence);
    let mut search = Search::new(store, owner, &name);
    let upper = if pin.is_some() {
        last.max(store.last_protection()?)
    } else {
        last
    };
    positions::descend(sequence.saturating_sub(1), upper, &mut |n| {
        search.position(n, pin, observer)
    })?
    .ok_or_else(|| invalid("no usable protection for missing journal entry"))
}
