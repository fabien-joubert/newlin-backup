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
    if let Some(raw) = candidate(store, &commit_name(1))?.0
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
    found.ok_or_else(|| invalid("missing or invalid signed genesis"))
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
        let catalog = if let Some(head) = pin {
            Catalog::for_restore(store, owner, head)?
        } else {
            let mut found = None;
            for seq in (sequence..=last).rev() {
                if let Some(dir) = Directory::at(store, owner, seq)? {
                    found = Some(Catalog::load(store, owner, dir)?);
                    break;
                }
            }
            found
        }
        .ok_or_else(|| invalid("no protection for missing journal entry"))?;
        let (g, o) = catalog
            .member(&name)
            .ok_or_else(|| invalid("missing journal descriptor"))?;
        reconstruct(&[store], g, o, &mut observer)?
    };
    incidents.extend(observer.report.incidents);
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
    match g.recover(o, |other| available(sources, other, observer)) {
        Ok(raw) => {
            observer.resolve(&o.name, Resolution::Reconstructed)?;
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
    lazy: std::sync::OnceLock<Option<Directory>>,
    observer: Mutex<&'a mut Observer<'b>>,
    pack: Mutex<Option<(String, Vec<u8>)>>,
}
impl Healing<'_, '_> {
    fn recover(&self, name: &str, error: io::Error) -> Result<Vec<u8>> {
        let mut observer = self
            .observer
            .lock()
            .map_err(|_| invalid("observer poisoned"))?;
        if damage_kind(&error).is_none() {
            observer.damage(name, Damage::Unreadable)?;
            return Err(error);
        }
        let loaded;
        let member = if let Some(c) = self.checked {
            c.member(name)
        } else {
            if self.lazy.get().is_none() {
                let found = match Directory::for_read(self.store, self.owner, self.head) {
                    Ok(c) => c,
                    Err(e) => {
                        observer.damage(
                            "q",
                            if e.kind() == io::ErrorKind::InvalidData {
                                Damage::Corrupt
                            } else {
                                Damage::Unreadable
                            },
                        )?;
                        return Err(e);
                    }
                };
                observer.report.protected_through = found.as_ref().map(|c| {
                    if c.head.sequence > self.head.sequence {
                        self.head
                    } else {
                        c.head
                    }
                });
                let _ = self.lazy.set(found);
            }
            loaded = match self.lazy.get().and_then(Option::as_ref) {
                Some(dir) => dir
                    .group_for(self.store, self.owner, name)
                    .inspect_err(|_| {
                        let _ = observer.damage("k", Damage::Unreadable);
                    })?,
                None => None,
            };
            loaded
                .as_ref()
                .and_then(|g| g.objects().find(|o| o.name == name).map(|o| (g, o)))
        };
        let Some((group, object)) = member else {
            observer.damage(name, damage_kind(&error).unwrap_or(Damage::Unreadable))?;
            return Err(error);
        };
        if let Some(raw) = available(&[self.store], object, &mut observer)? {
            // A faulty range response can coexist with a healthy whole
            // object. Notify the caller even when no parity was needed.
            if self.checked.is_none() {
                observer.damage(name, Damage::Corrupt)?;
                observer.resolve(name, Resolution::Reread)?;
            }
            return Ok(raw);
        }
        reconstruct(&[self.store], group, object, &mut observer)
    }
}
impl ReadStore for Healing<'_, '_> {
    fn local_root(&self) -> Option<&Path> {
        self.store.local_root()
    }
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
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
                lazy: Default::default(),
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
        let mut observer = Observer::new(self.head, scope, callback);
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
    pub fn restore_tree_with_report(
        &self,
        id: SnapshotId,
        path: impl AsRef<Path>,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<()> {
        self.with_recovery(CheckScope::Tree, callback, |repo| {
            repo.restore_tree_raw(id, path)
        })
    }
    pub fn check_file(
        &self,
        version: Id,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        self.restore_with_report(version, io::sink(), callback)
    }
    pub fn check(&self) -> std::result::Result<IntegrityReport, IntegrityError> {
        self.check_integrity(None)
    }
    /// Read all original objects, including redundant copies, with fresh caches.
    /// Successful logical verification of a repaired view is not a receipt for the source.
    pub fn check_integrity(
        &self,
        callback: IntegrityCallback<'_>,
    ) -> std::result::Result<IntegrityReport, IntegrityError> {
        let mut observer = Observer::new(self.head, CheckScope::Repository, callback);
        let result = (|| {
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
                for g in &c.groups {
                    let mut missing = Vec::new();
                    for o in g.objects() {
                        if available(&[&self.store], o, &mut observer)?.is_none() {
                            missing.push(o);
                        }
                    }
                    for o in g.check_shards() {
                        available(&[&self.store], &o, &mut observer)?;
                    }
                    for o in missing {
                        match reconstruct(&[&self.store], g, o, &mut observer) {
                            Ok(_) => {}
                            Err(e) if e.kind() == io::ErrorKind::InvalidData => failed = true,
                            Err(e) => return Err(e),
                        }
                    }
                    observer.report.checked_groups += 1;
                    observer.send(IntegrityEvent::GroupChecked(observer.report.checked_groups))?;
                }
                if failed {
                    return Err(invalid("unrecoverable protected objects"));
                }
            } else if enabled(&self.store)? {
                observer.damage("q", Damage::Missing)?;
            }
            let view = self.healing(catalog.as_ref(), &mut observer)?;
            view.verify_with_progress(4096, |p| {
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
            let gap = covered < self.head.sequence
                && view.snapshots_raw()?.iter().any(|info| {
                    info.id.sequence() > covered && info.requested_parity != Parity::Off
                });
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
