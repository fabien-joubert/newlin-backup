use super::*;
use std::{io::Write, path::Path};

// A failed local medium can erase a single object just as effectively as
// unlinking it. Never convert access denial or a transport outage to absence.
pub(super) fn damage_kind(e: &io::Error) -> Option<Damage> {
    #[cfg(unix)]
    if e.raw_os_error() == Some(libc::EIO) {
        return Some(Damage::Unreadable);
    }
    #[cfg(windows)]
    if matches!(e.raw_os_error(), Some(23 | 27 | 30 | 1117)) {
        // CRC, sector not found, read fault, I/O device error
        return Some(Damage::Unreadable);
    }
    match e.kind() {
        io::ErrorKind::NotFound => Some(Damage::Missing),
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => Some(Damage::Corrupt),
        _ => None,
    }
}

pub(super) fn candidate(store: &dyn ReadStore, name: &str) -> Result<(Option<Vec<u8>>, Damage)> {
    match store.get(name) {
        Ok(Some(raw)) => Ok((Some(raw), Damage::Corrupt)),
        Ok(None) => Ok((None, Damage::Missing)),
        Err(e) => Ok((None, damage_kind(&e).ok_or(e)?)),
    }
}

pub(crate) fn genesis_bytes(store: &dyn ReadStore) -> Result<Vec<u8>> {
    opening_genesis(store, &mut Vec::new())
}
pub(crate) fn opening_genesis(
    store: &dyn ReadStore,
    incidents: &mut Vec<Incident>,
) -> Result<Vec<u8>> {
    let (primary, damage) = candidate(store, &commit_name(1))?;
    if let Some(raw) = primary
        && repository::genesis(&raw).is_ok()
    {
        return Ok(raw);
    }
    let mut found = None;
    for i in 0..COPIES {
        if let Some(raw) = candidate(store, &bootstrap(i))?.0
            && repository::genesis(&raw).is_ok()
        {
            if found.as_ref().is_some_and(|r| *r != raw) {
                return Err(invalid("conflicting bootstrap copies"));
            }
            found = Some(raw);
        }
    }
    let raw = found.ok_or_else(|| invalid("missing or invalid signed genesis"))?;
    incidents.push(Incident {
        object: commit_name(1),
        kind: ObjectKind::Journal,
        damage,
        resolution: Resolution::Replica,
    });
    Ok(raw)
}

pub(crate) fn open_root(
    store: &dyn ReadStore,
    owner: &ViewKey,
    sequence: u64,
    last: u64,
    pin: Option<Snapshot>,
    incidents: &mut Vec<Incident>,
) -> Result<(Snapshot, repository::Root)> {
    let name = commit_name(sequence);
    let read = |raw: &[u8]| {
        let head = Snapshot::for_root(owner.repository, sequence, raw)?;
        if pin.is_some_and(|p| p != head) {
            return Err(invalid("different journal pin"));
        }
        Ok((head, private_root(owner, head, raw)?))
    };
    let (raw, damage) = candidate(store, &name)?;
    if let Some(bytes) = &raw
        && let Ok(root) = read(bytes)
    {
        return Ok(root);
    }
    let mut observer = Observer::new(
        pin.unwrap_or(Snapshot {
            repository: owner.repository,
            sequence: last,
            digest: [0; 32],
        }),
        CheckScope::Repository,
        None,
    );
    observer.damage(&name, damage)?;
    let replacement = if sequence == 1 {
        let bytes = genesis_bytes(store)?;
        observer.resolve(&name, Resolution::Replica)?;
        bytes
    } else {
        search::journal(store, owner, sequence, last, pin, &mut observer)?
    };
    for i in observer.report.incidents {
        if sequence != 1 || incidents.first() != Some(&i) {
            incidents.push(i)
        }
    }
    read(&replacement)
}

pub(super) fn available(
    sources: &[&dyn ReadStore],
    o: &Object,
    observer: &mut Observer<'_>,
) -> Result<Option<Vec<u8>>> {
    let mut error = None;
    for store in sources {
        let damage = match store.get(&o.name) {
            Ok(Some(bytes)) if o.valid(&bytes)? => {
                observer.resolve(&o.name, Resolution::Replica)?;
                return Ok(Some(bytes));
            }
            Ok(Some(_)) => Damage::Corrupt,
            Ok(None) => Damage::Missing,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(e),
            Err(e) => damage_kind(&e).unwrap_or_else(|| {
                error = Some(e.kind());
                Damage::Unreadable
            }),
        };
        observer.damage(&o.name, damage)?;
    }
    if o.name == commit_name(1) {
        for src in sources {
            for i in 0..COPIES {
                if let Some(raw) = candidate(*src, &bootstrap(i))?.0
                    && o.valid(&raw)?
                {
                    observer.resolve(&o.name, Resolution::Replica)?;
                    return Ok(Some(raw));
                }
            }
        }
    }
    if let Some(kind) = error {
        return Err(io::Error::new(kind, "inconclusive protected read"));
    }
    Ok(None)
}
pub(super) fn reconstruct(
    sources: &[&dyn ReadStore],
    g: &Group,
    o: &Object,
    observer: &mut Observer<'_>,
) -> Result<Vec<u8>> {
    if let Some((_, bytes)) = observer.repaired.iter().find(|(name, _)| name == &o.name)
        && o.valid(bytes)?
    {
        return Ok(bytes.clone());
    }
    match g.recover(o, |other| available(sources, other, observer)) {
        Ok(raw) => {
            observer.resolve(&o.name, Resolution::Reconstructed)?;
            if observer.repaired.len() >= 2 {
                observer.repaired.pop_front();
            }
            observer.repaired.push_back((o.name.clone(), raw.clone()));
            Ok(raw)
        }
        Err(e) => {
            if e.kind() == io::ErrorKind::InvalidData {
                observer.resolve(&o.name, Resolution::Unrecoverable)?;
            }
            Err(e)
        }
    }
}

// Healthy reads never open the parity catalog. When an authenticated extent
// fails, keep one reconstructed ciphertext pack for the rest of the operation.
pub(crate) struct Healing<'a, 'b> {
    store: &'a dyn ReadStore,
    owner: &'a ViewKey,
    head: Snapshot,
    checked: Option<&'a Catalog>,
    salvage: Option<u64>,
    observer: Mutex<&'a mut Observer<'b>>,
    pack: Mutex<Option<(String, Vec<u8>)>>,
}
impl Healing<'_, '_> {
    fn recover(&self, name: &str, error: io::Error) -> Result<Vec<u8>> {
        let mut observer = self
            .observer
            .lock()
            .map_err(|_| invalid("observer poisoned"))?;
        if error.kind() == io::ErrorKind::WouldBlock {
            return Err(error);
        }
        if damage_kind(&error).is_none() {
            observer.report.search_incomplete = true;
            observer.damage(name, Damage::Unreadable)?;
            return Err(error);
        }
        let Some(c) = self.checked else {
            observer.damage(name, damage_kind(&error).unwrap_or(Damage::Unreadable))?;
            return search::object(
                self.store,
                self.owner,
                self.head,
                self.salvage,
                name,
                &mut observer,
            )
            .inspect_err(|_| {
                observer.report.search_incomplete = true;
                if let Some(item) = observer
                    .report
                    .incidents
                    .iter_mut()
                    .find(|i| i.object == name && i.resolution == Resolution::Unrecoverable)
                {
                    item.resolution = Resolution::Pending;
                }
            })?
            .ok_or(error);
        };
        let Some((group, object)) = c.member(name) else {
            observer.damage(name, damage_kind(&error).unwrap_or(Damage::Unreadable))?;
            return Err(error);
        };
        if let Some(raw) = available(&[self.store], object, &mut observer)? {
            return Ok(raw);
        }
        reconstruct(&[self.store], group, object, &mut observer)
    }
}
pub(crate) fn salvage_read<T>(
    store: &dyn ReadStore,
    owner: &ViewKey,
    head: Snapshot,
    last: u64,
    sources: &mut Vec<RecoverySource>,
    read: impl FnOnce(&Healing<'_, '_>) -> Result<T>,
) -> Result<T> {
    let mut observer = Observer::new(head, CheckScope::File, None);
    let result = read(&Healing {
        store,
        owner,
        head,
        checked: None,
        salvage: Some(last),
        observer: Mutex::new(&mut observer),
        pack: Mutex::default(),
    });
    sources.extend(observer.report.recoveries);
    result
}
impl ReadStore for Healing<'_, '_> {
    fn local_root(&self) -> Option<&Path> {
        self.store.local_root()
    }
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn repair_object(
        &self,
        _: crate::audit::Repair,
        name: &str,
        error: io::Error,
    ) -> Result<Vec<u8>> {
        self.recover(name, error)
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        // Navigation probes optional slots. Their absence carries no claim
        // about V3 data, and no V3 directory protects these projections.
        if name.starts_with(['i', 'j']) {
            return self.store.get(name);
        }
        if name.starts_with('p')
            && self.checked.is_none()
            && let Some((_, bytes)) = self
                .observer
                .lock()
                .map_err(|_| invalid("observer poisoned"))?
                .repaired
                .iter()
                .find(|(key, _)| key == name)
        {
            return Ok(Some(bytes.clone()));
        }
        let raw = self.store.get(name);
        let error = match raw {
            Ok(Some(bytes)) => {
                let valid = if let Some((_, o)) = self.checked.and_then(|c| c.member(name)) {
                    o.valid(&bytes)?
                } else {
                    !name.starts_with('o')
                        || (bytes.len() <= MAX_OBJECT && file::object(&hash(&bytes, None)?) == name)
                };
                if valid {
                    return Ok(Some(bytes));
                }
                invalid("damaged protected object")
            }
            Ok(None) => io::Error::new(io::ErrorKind::NotFound, "missing object"),
            Err(e) => e,
        };
        self.recover(name, error).map(Some)
    }
    fn range(&self, name: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        if name.starts_with('j') {
            return self.store.range(name, offset, len);
        }
        if self.checked.is_some_and(|c| c.members.contains_key(name))
            || self
                .pack
                .lock()
                .map_err(|_| invalid("pack cache poisoned"))?
                .as_ref()
                .is_some_and(|(key, _)| key == name)
        {
            return self.repair_range(name, offset, len, invalid("cached reconstruction"));
        }
        self.store
            .range(name, offset, len)
            .or_else(|e| self.repair_range(name, offset, len, e))
    }
    fn repair_range(
        &self,
        name: &str,
        offset: usize,
        len: usize,
        error: io::Error,
    ) -> Result<Vec<u8>> {
        let end = offset
            .checked_add(len)
            .filter(|n| *n <= MAX_OBJECT)
            .ok_or_else(|| invalid("invalid range"))?;
        let mut cache = self
            .pack
            .lock()
            .map_err(|_| invalid("pack cache poisoned"))?;
        if cache.as_ref().is_none_or(|(k, _)| k != name) {
            *cache = Some((name.to_owned(), self.recover(name, error)?));
        }
        cache
            .as_ref()
            .and_then(|(_, buf)| buf.get(offset..end))
            .map(Vec::from)
            .ok_or_else(|| invalid("truncated protected pack"))
    }
}
impl<S: ReadStore> Repository<S> {
    fn healing<'a, 'b>(
        &'a self,
        catalog: Option<&'a Catalog>,
        observer: &'a mut Observer<'b>,
    ) -> Result<Repository<Healing<'a, 'b>>> {
        observer.report.protected_through = catalog.map(|c| c.dir.head);
        Ok(Repository {
            store: Healing {
                store: &self.store,
                checked: catalog,
                owner: &self.owner,
                head: self.head,
                salvage: None,
                observer: Mutex::new(observer),
                pack: Mutex::default(),
            },
            owner: ViewKey::from_secret(self.head.repository, self.owner.secret())?,
            head: self.head,
            state: self.state.clone(),
            delivery: self.delivery.clone(),
            opening: Vec::new(),
        })
    }
    pub(crate) fn with_recovery<T>(
        &self,
        scope: CheckScope,
        callback: IntegrityCallback<'_>,
        restore: impl FnOnce(&Repository<Healing<'_, '_>>) -> Result<T>,
    ) -> IntegrityResult<T> {
        self.with_search_budget(scope, None, callback, restore)
    }

    fn with_search_budget<T>(
        &self,
        scope: CheckScope,
        budget: Option<u64>,
        callback: IntegrityCallback<'_>,
        restore: impl FnOnce(&Repository<Healing<'_, '_>>) -> Result<T>,
    ) -> IntegrityResult<T> {
        let mut observer = Observer::new(self.head, scope, callback);
        observer.budget = budget;
        let result = (|| {
            for i in &self.opening {
                observer.damage(&i.object, i.damage)?;
                observer.resolve(&i.object, i.resolution)?;
            }
            restore(&self.healing(None, &mut observer)?)
        })();
        observer.finish(result)
    }

    pub(crate) fn read_recovering<T>(
        &self,
        read: impl FnOnce(&Repository<Healing<'_, '_>>) -> Result<T>,
    ) -> Result<T> {
        self.with_recovery(CheckScope::Tree, None, read)
            .map(|r| r.0)
            .map_err(|e| e.cause)
    }
    pub(crate) fn restore_recovering(
        &self,
        version: Id,
        out: impl Write,
        limits: Parallelism,
    ) -> Result<FileInfo> {
        self.with_recovery(CheckScope::File, None, |repo| {
            repo.restore_raw(version, out, limits)
        })
        .map(|r| r.0)
        .map_err(|e| e.cause)
    }
    /// Stream one version, checking the final length and digest. O(bytes) decoding with bounded
    /// blocks plus a report proportional to incidents. Discard partial output on error.
    pub fn restore_with_report(
        &self,
        version: Id,
        out: impl Write,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        self.with_recovery(CheckScope::File, callback, |repo| {
            repo.restore_raw(version, out, Parallelism::default())
        })
    }
    /// Optional total position budget across this file. None searches exhaustively.
    /// Returning an error from a Searching event also stops the search.
    /// Stream a verified version in O(bytes) decoding time. Each damaged object can add a journal
    /// and parity scan, retaining visited page IDs and incidents.
    pub fn restore_with_search(
        &self,
        version: Id,
        out: impl Write,
        positions: Option<u64>,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        self.with_search_budget(CheckScope::File, positions, callback, |repo| {
            repo.restore_raw(version, out, Parallelism::default())
        })
    }
    /// Stage verified bytes and install exclusively. O(bytes) streaming and output space, bounded
    /// block buffers plus incidents. Reconstruction leaves the source unchanged.
    pub fn restore_file_with_report(
        &self,
        version: Id,
        path: impl AsRef<Path>,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        self.with_recovery(CheckScope::File, callback, |repo| {
            if let Some(root) = self.store.local_root()
                && std::path::absolute(path.as_ref())?
                    .parent()
                    .ok_or_else(|| invalid("missing destination parent"))?
                    .canonicalize()?
                    .starts_with(root)
            {
                return Err(invalid("cannot restore into the repository"));
            }
            disk::atomic(path.as_ref(), |f| {
                repo.restore_raw(version, f, Parallelism::default())
            })
        })
    }
    /// Resolve n entries and report reconstruction for a named stream. O(n log(n+1)) name
    /// comparisons, n lookups and O(bytes) decoding. Retain names, buffers and incidents.
    pub fn restore_stream_with_report(
        &self,
        id: SnapshotId,
        name: &str,
        out: impl Write,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        self.with_recovery(CheckScope::File, callback, |repo| {
            repo.restore_stream_raw(id, name, out)
        })
    }
    /// Stage files individually and report damage. O(n log(n+1)) name comparisons and n lookups
    /// for n entries plus O(bytes) decoding. Bound sort batches and retain incidents. Earlier files may
    /// survive an error.
    pub fn restore_tree_with_report(
        &self,
        id: SnapshotId,
        path: impl AsRef<Path>,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<()> {
        self.with_recovery(CheckScope::Tree, callback, |repo| {
            repo.restore_tree_raw(id, path.as_ref(), Default::default(), &mut |_| Ok(()))
                .map(|_| ())
        })
    }
    /// Restore one version into a sink and report its integrity. O(bytes) decoding with bounded
    /// buffers plus incidents. No output file is created.
    pub fn check_file(
        &self,
        version: Id,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        self.restore_with_report(version, io::sink(), callback)
    }
    /// Inspect originals and parity, then verify the readable view. O(bytes visited) decoding
    /// plus index probes, sorting and recovery work. Retain the protection map and report. Check healthy() even
    /// on success.
    pub fn check(&self) -> std::result::Result<IntegrityReport, IntegrityError> {
        self.check_integrity(None)
    }
    /// Read all original objects, including redundant copies, with fresh caches.
    /// Successful logical verification of a repaired view is not a receipt for the source.
    /// Scan groups and verify with progress. O(bytes visited) decoding plus index, sorting and
    /// reconstruction work. Keep the protection map, verifier state and incidents.
    pub fn check_integrity(
        &self,
        callback: IntegrityCallback<'_>,
    ) -> std::result::Result<IntegrityReport, IntegrityError> {
        let view = self
            .on_store(audit::Source::fresh(&self.store))
            .map_err(|cause| IntegrityError {
                cause,
                report: Box::new(IntegrityReport::new(self.head, CheckScope::Repository)),
            })?;
        view.inspect_cached(callback)
    }
    fn inspect_cached(
        &self,
        callback: IntegrityCallback<'_>,
    ) -> std::result::Result<IntegrityReport, IntegrityError> {
        let mut observer = Observer::new(self.head, CheckScope::Repository, callback);
        let result = (|| {
            for i in &self.opening {
                observer.damage(&i.object, i.damage)?;
                observer.resolve(&i.object, i.resolution)?;
            }
            observer.report.inspection =
                Some((self.store.location()?, std::time::SystemTime::now()));
            let catalog = Catalog::find(&self.store, &self.owner, self.head).inspect_err(|e| {
                let _ = observer.damage(
                    "q",
                    if e.kind() == io::ErrorKind::InvalidData {
                        Damage::Corrupt
                    } else {
                        Damage::Unreadable
                    },
                );
            })?;
            if let Some(c) = &catalog {
                observer.report.protected_through = Some(c.dir.head);
                observer.report.active = Some(c.dir.level);
                c.check_copies(&self.store, &self.owner, &mut observer)?;
                let mut failed = false;
                for (index, g) in c.groups.iter().enumerate() {
                    let missing = inspect::group(&self.store, g, index, &mut observer)?;
                    for o in missing {
                        match reconstruct(&[&self.store], g, o, &mut observer) {
                            Ok(_) => {}
                            Err(e) if e.kind() == io::ErrorKind::InvalidData => failed = true,
                            Err(e) => return Err(e),
                        }
                    }
                }
                if failed {
                    return Err(invalid("unrecoverable protected objects"));
                }
            } else if enabled(&self.store)? {
                observer.damage("q", Damage::Missing)?;
            }
            let view = self.healing(catalog.as_ref(), &mut observer)?;
            view.audit_scan(4096, |p| {
                view.store
                    .observer
                    .lock()
                    .map_err(|_| invalid("observer poisoned"))?
                    .send(IntegrityEvent::Verification {
                        phase: p.phase,
                        publications: p.publications,
                        versions: p.versions,
                        logical_bytes: p.logical_bytes,
                    })
            })?;
            let covered = catalog.as_ref().map_or(0, |c| c.dir.head.sequence);
            let configured = view.policy_raw()?;
            let snapshots = view.snapshots_raw()?;
            if snapshots.iter().any(|b| {
                b.requested_parity != Parity::Off
                    && (b.id.sequence() > covered
                        || Some(b.requested_parity) > catalog.as_ref().map(|c| c.dir.level))
            }) {
                observer.report.gaps = view.coverage(&self.store, snapshots, true)?;
            }
            let gap = !observer.report.gaps.is_empty();
            observer.report.configured = Some(configured);
            observer.report.protection = if gap
                || (configured != Parity::Off
                    && (covered < self.head.sequence || observer.report.active < Some(configured)))
            {
                ProtectionStatus::Incomplete
            } else if configured == Parity::Off && covered < self.head.sequence {
                ProtectionStatus::Disabled
            } else {
                ProtectionStatus::Complete
            };
            for idx in 0..observer.report.incidents.len() {
                let i = &observer.report.incidents[idx];
                if i.resolution == Resolution::Pending {
                    observer.resolve(&i.object.clone(), Resolution::Degraded)?;
                }
            }
            Ok(())
        })();
        observer.finish(result).map(|(_, r)| r)
    }
}
impl Catalog {
    fn check_copies(
        &self,
        store: &dyn ReadStore,
        owner: &ViewKey,
        observer: &mut Observer<'_>,
    ) -> Result<()> {
        let (_, first) = self
            .member(&commit_name(1))
            .ok_or_else(|| invalid("missing genesis binding"))?;
        for i in 0..COPIES {
            available(
                &[store],
                &Object {
                    name: bootstrap(i),
                    ..first.clone()
                },
                observer,
            )?;
        }
        for i in 0..COPIES {
            available(
                &[store],
                &Object {
                    name: root_name(self.dir.head.sequence, self.dir.level, i),
                    digest: hash(&self.dir.raw, None)?,
                    size: self.dir.raw.len(),
                },
                observer,
            )?;
        }
        for (id, _) in &self.pages {
            for i in 0..COPIES {
                let name = page_name(id, i)?;
                let (raw, damage) = candidate(store, &name)?;
                match raw {
                    Some(raw) if decrypt(owner, id, &raw).is_ok() => {}
                    Some(_) => observer.damage(&name, Damage::Corrupt)?,
                    None => observer.damage(&name, damage)?,
                }
            }
        }
        Ok(())
    }
}
