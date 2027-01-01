use super::*;

/// Recovery still prefers a verified object on *any* source. Only then
/// reconstruct, and always check against the independent journal digest.
pub(crate) struct Rescue<'a> {
    sources: &'a [&'a dyn ReadStore],
    catalogs: Vec<(usize, Catalog)>,
    owner: &'a ViewKey,
    head: Snapshot,
    observer: Mutex<Observer<'static>>,
}
impl<'a> Rescue<'a> {
    pub fn new(sources: &'a [&'a dyn ReadStore], owner: &'a ViewKey, head: Snapshot) -> Self {
        let mut rescue = Self {
            sources,
            catalogs: Vec::new(),
            owner,
            head,
            observer: Mutex::new(Observer::new(head, CheckScope::Repository, None)),
        };
        for (i, source) in sources.iter().enumerate() {
            let mut failed = BTreeSet::new();
            let catalog = match rescue.latest(*source, &mut failed) {
                Ok(c) => c,
                Err(_) => {
                    let observer = rescue.observer.get_mut().expect("new observer");
                    let _ = observer.damage("q", Damage::Unreadable);
                    rescue.fallback(*source, None, &mut failed, Some)
                }
            };
            if let Some(c) = catalog {
                rescue.catalogs.push((i, c));
            }
        }
        rescue
            .catalogs
            .sort_by_key(|(_, c)| std::cmp::Reverse((c.dir.head.sequence, c.dir.level)));
        rescue
    }

    // Only authenticated journal links may move the pin back. A directory
    // signed by the same owner can still belong to a different branch.
    fn history<T>(&self, floor: u64, mut visit: impl FnMut(Snapshot) -> Option<T>) -> Option<T> {
        let mut pin = self.head;
        positions::descend(floor, pin.sequence, &mut |n| {
            if n != pin.sequence {
                let (_, root) = self
                    .sources
                    .iter()
                    .find_map(|s| {
                        read::open_root(
                            *s,
                            self.owner,
                            pin.sequence,
                            self.head.sequence,
                            Some(pin),
                            &mut Vec::new(),
                        )
                        .ok()
                    })
                    .ok_or(())?;
                pin.digest = root.previous;
                pin.sequence = n;
            }
            Ok::<_, ()>(visit(pin))
        })
        .ok()
        .flatten()
    }

    fn latest(
        &self,
        source: &dyn ReadStore,
        failed: &mut BTreeSet<(Parity, Id)>,
    ) -> Result<Option<Catalog>> {
        let Some(dir) = Directory::find(source, self.owner, self.head)? else {
            return Ok(None);
        };
        let expected = self.history(dir.head.sequence - 1, |pin| {
            (pin.sequence == dir.head.sequence).then_some(pin)
        });
        if expected != Some(dir.head) {
            return Err(invalid("unrelated protection history"));
        }
        Catalog::load_skipping(source, self.owner, dir, failed).map(Some)
    }

    // On a failed load keep the best intact catalog for copying. On a
    // failed reconstruction try one alternative at a time for bytes only.
    fn fallback<T>(
        &self,
        source: &dyn ReadStore,
        tried: Option<&Catalog>,
        failed: &mut BTreeSet<(Parity, Id)>,
        mut accept: impl FnMut(Catalog) -> Option<T>,
    ) -> Option<T> {
        let mut seen = BTreeSet::new();
        if let Some(c) = tried {
            seen.extend(c.pages.iter().map(|p| p.0));
        }
        // A stale listing may have selected a valid but older catalog. Search
        // from the requested head so no intermediate protection is skipped.
        self.history(0, |pin| {
            for level in LEVELS {
                if tried.is_some_and(|c| c.dir.head == pin && level > c.dir.level) {
                    continue;
                }
                // One copy may be authentic but belong to another branch.
                let mut tails = BTreeSet::new();
                for i in 0..COPIES {
                    let name = root_name(pin.sequence, level, i);
                    if let Ok((Some(raw), _)) = read::candidate(source, &name)
                        && let Ok(dir) = Directory::parse(self.owner, pin.sequence, level, &raw)
                        && dir.head == pin
                        && tails.insert(dir.tail)
                        // Immutable suffixes contain exactly the groups already tried.
                        && !seen.contains(&dir.tail)
                        && let Ok(c) = Catalog::load_skipping(source, self.owner, dir, failed)
                    {
                        if tried.is_some() {
                            seen.extend(c.pages.iter().map(|p| p.0));
                        }
                        if let Some(value) = accept(c) {
                            return Some(value);
                        }
                    }
                }
            }
            None
        })
    }
    pub fn replica(&self, name: &str, damage: Damage) -> Result<()> {
        let mut obs = self
            .observer
            .lock()
            .map_err(|_| invalid("observer poisoned"))?;
        obs.damage(name, damage)?;
        obs.resolve(name, Resolution::Replica)
    }
    pub fn incidents(&self) -> Result<Vec<Incident>> {
        Ok(self
            .observer
            .lock()
            .map_err(|_| invalid("observer poisoned"))?
            .report
            .incidents
            .clone())
    }
    pub fn find(&self, name: &str, digest: Id, damage: Damage) -> Result<Option<Vec<u8>>> {
        let mut obs = self
            .observer
            .lock()
            .map_err(|_| invalid("observer poisoned"))?;
        obs.damage(name, damage)?;
        if name == commit_name(1) {
            for src in self.sources {
                if let Ok(bytes) = read::genesis_bytes(*src)
                    && hash(&bytes, None)? == digest
                {
                    obs.resolve(name, Resolution::Replica)?;
                    return Ok(Some(bytes));
                }
            }
        }
        let mut recover = |catalog: &Catalog| {
            let (group, object) = catalog.member(name)?;
            if object.digest != digest {
                return None;
            }
            read::reconstruct(self.sources, group, object, &mut obs).ok()
        };
        for (_, catalog) in &self.catalogs {
            if let Some(raw) = recover(catalog) {
                return Ok(Some(raw));
            }
        }
        for (i, catalog) in &self.catalogs {
            if let Some(raw) =
                self.fallback(self.sources[*i], Some(catalog), &mut BTreeSet::new(), |c| {
                    recover(&c)
                })
            {
                return Ok(Some(raw));
            }
        }
        // Never include later protection in the destination. Fully validate
        // one catalog at a time, including its own head and the requested pin.
        let pinned = commit_name(self.head.sequence);
        for source in self.sources {
            let Ok(upper) = source.last_protection() else {
                continue;
            };
            let found = positions::descend(self.head.sequence, upper, &mut |n| {
                for level in LEVELS {
                    if let Ok(Some(dir)) = Directory::at_level(*source, self.owner, n, level)
                        && let Ok(catalog) = Catalog::load(*source, self.owner, dir)
                        && catalog
                            .member(&pinned)
                            .is_some_and(|(_, o)| o.digest == self.head.digest)
                        && let Some(raw) = recover(&catalog)
                    {
                        return Ok(Some(raw));
                    }
                }
                Ok::<_, io::Error>(None)
            })?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }
    pub fn unchanged(
        source: &dyn ReadStore,
        target: &impl WriteStore,
        owner: &ViewKey,
        head: Snapshot,
    ) -> Result<Option<Snapshot>> {
        let Some(dir) = Directory::find(source, owner, head)? else {
            return Ok(None);
        };
        if dir.head != head {
            return Ok(None);
        }
        let Some(other) = Directory::at(target, owner, dir.head.sequence)? else {
            return Ok(None);
        };
        if dir.raw != other.raw {
            return Ok(None);
        }
        // An interrupted earlier transfer may have published only some heads.
        for i in 0..COPIES {
            let key = root_name(dir.head.sequence, dir.level, i);
            if target.get(&key)?.as_deref() != Some(&dir.raw) {
                return Ok(None);
            }
            target.confirm_existing(&key)?;
        }
        Ok(Some(dir.head))
    }
    pub fn has_catalog(&self) -> bool {
        !self.catalogs.is_empty()
    }
    /// Publish only after every member matches the destination. Regenerate
    /// absent parity using the verified destination, even if a source lost it.
    pub fn copy(
        &self,
        target: &impl WriteStore,
        owner: &ViewKey,
        acknowledged: Option<Snapshot>,
    ) -> Result<Option<Snapshot>> {
        let Some((source, c)) = self.catalogs.first() else {
            return Ok(None);
        };
        let pin = c.dir.head;
        private_root(owner, pin, &required(target, &commit_name(pin.sequence))?)?;
        // Older pages are linked immutably. Inherit only a signed prefix of the
        // exact same chain, at or before the caller's acknowledged checkpoint.
        let mut pages = c.pages.len();
        let mut groups = c.groups.len();
        if let Some(after) = acknowledged
            && let Some(old) = Directory::find(target, owner, after)?
            && c.member(&commit_name(old.head.sequence))
                .is_some_and(|(_, o)| o.digest == old.head.digest)
            && let Some(index) = c.pages.iter().position(|(id, _)| *id == old.tail)
        {
            pages = index;
            groups = c.offsets[index];
        }
        for group in &c.groups[..groups] {
            for o in group.objects() {
                o.read(target)?;
            }
            let mut rebuild = None;
            for (i, parity) in group.check_shards().enumerate() {
                if let Some(bytes) = target.get(&parity.name)? {
                    if !parity.valid(&bytes)? {
                        return Err(invalid("conflicting destination parity"));
                    }
                    target.confirm_existing(&parity.name)?;
                    continue;
                }
                let mut obs = self
                    .observer
                    .lock()
                    .map_err(|_| invalid("observer poisoned"))?;
                let raw = match read::available(self.sources, &parity, &mut obs)? {
                    Some(raw) => raw,
                    None => {
                        if rebuild.is_none() {
                            rebuild = Some(group.generate(group.parity.len(), |o| o.read(target))?);
                        }
                        let raw = std::mem::take(&mut rebuild.as_mut().expect("generated")[i]);
                        if !parity.valid(&raw)? {
                            return Err(invalid("regenerated parity mismatch"));
                        }
                        obs.resolve(&parity.name, Resolution::Reconstructed)?;
                        raw
                    }
                };
                repository::publish(target, &parity.name, &raw)?;
            }
        }
        for (id, _) in &c.pages[..pages] {
            let (raw, _) = read_page(self.sources[*source], owner, id)?;
            for i in 0..COPIES {
                let name = page_name(id, i)?;
                if let Some(prior) = target.get(&name)? {
                    decrypt(owner, id, &prior)?;
                    target.confirm_existing(&name)?;
                } else {
                    repository::publish(target, &name, &raw)?;
                }
            }
        }
        let genesis = required(target, &commit_name(1))?;
        for i in 0..COPIES {
            repository::ensure(target, &bootstrap(i), &genesis)?;
        }
        for i in 0..COPIES {
            repository::ensure(target, &root_name(pin.sequence, c.dir.level, i), &c.dir.raw)?;
        }
        let copied = Directory::find(target, owner, pin)?
            .ok_or_else(|| invalid("missing destination protection"))?;
        if copied.head != pin || copied.level < c.dir.level {
            return Err(invalid("incomplete destination protection"));
        }
        Ok(Some(pin))
    }
}
