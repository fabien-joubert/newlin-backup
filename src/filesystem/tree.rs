use super::{
    queue::{Budget, Queue},
    report::Journal,
    *,
};
use crate::browse::TreeRow;

fn split(name: &str) -> (&str, &str) {
    name.rsplit_once('/').unwrap_or(("", name))
}
fn join(parent: &str, part: &str) -> String {
    if parent.is_empty() {
        part.to_owned()
    } else {
        format!("{parent}/{part}")
    }
}

// Only definitive local name refusals permit choosing a different component.
// I/O errors, damaged payloads and uncertain directory syncs propagate.
fn refusal(e: io::Error, refused: bool) -> Result<Option<RenameReason>> {
    let reason = match e.kind() {
        io::ErrorKind::AlreadyExists => Some(RenameReason::Collision),
        io::ErrorKind::InvalidFilename => Some(RenameReason::Shortened),
        #[cfg(windows)]
        _ if matches!(e.raw_os_error(), Some(123 | 206)) => Some(RenameReason::Shortened),
        _ => None,
    };
    if naming::retry(refused, reason.is_some()) {
        Ok(reason)
    } else {
        Err(e)
    }
}

fn probe(path: &Path) -> Result<Option<RenameReason>> {
    #[cfg(test)]
    if fault::SIMULATE.get() {
        if path.file_name().unwrap() == "conflict" {
            return Ok(Some(RenameReason::Collision));
        }
        if path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|p| p == "no-room")
        {
            return Ok(Some(RenameReason::Shortened));
        }
    }
    match fs::symlink_metadata(path) {
        Ok(m) if disk::linked(&m) => Err(invalid("unexpected link in restore tree")),
        Ok(_) => Ok(Some(RenameReason::Collision)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => refusal(e, true),
    }
}
fn check(path: &Path, kind: EntryKind) -> Result<Option<RenameReason>> {
    if let Some(reason) = probe(path)? {
        return Ok(Some(reason));
    }
    if kind == EntryKind::File {
        // A temporary leaf must fit in this parent even for a one-byte name.
        let stage = path.with_file_name(
            ".stage-0000000000000000000000000000000000000000000000000000000000000000",
        );
        if probe(&stage)? == Some(RenameReason::Shortened) {
            return Ok(Some(RenameReason::Shortened));
        }
    }
    Ok(None)
}
fn install<S: ReadStore>(
    session: &ReadSession<'_, S>,
    path: &Path,
    e: &SnapshotEntry,
) -> Result<Option<RenameReason>> {
    if let Some(reason) = check(path, e.kind)? {
        return Ok(Some(reason));
    }
    let mut refused = false;
    let result = match e.kind {
        EntryKind::Directory => create_dir(path)
            .inspect_err(|_| refused = true)
            .and_then(|_| disk::sync_dir(path.parent().ok_or_else(|| invalid("missing parent"))?)),
        EntryKind::File => disk::atomic_status(path, &mut refused, |file| {
            session.restore_entry(e, &mut *file)?;
            file.set_modified(e.modified.ok_or_else(|| invalid("missing timestamp"))?)
        }),
        EntryKind::Stream => return Err(invalid("stream in directory snapshot")),
    };
    #[cfg(test)]
    if result.is_ok() && fault::CUT.get() == "late-sync" {
        return refusal(io::ErrorKind::AlreadyExists.into(), refused);
    }
    match result {
        Ok(()) => Ok(None),
        Err(e) => refusal(e, refused),
    }
}

struct Change {
    entry: SnapshotEntry,
    to: String,
    reason: RenameReason,
    serial: u64,
    refusal: Option<RenameReason>,
}
struct Delivery<'a, 'b, S: ReadStore> {
    session: &'a ReadSession<'b, S>,
    log: &'a mut Journal<'b>,
    changes: &'a mut [Change],
}
impl<S: ReadStore> naming::Batch for Delivery<'_, '_, S> {
    type Error = io::Error;
    fn invalid(&self) -> io::Error {
        invalid("invalid rename batch")
    }
    fn len(&self) -> usize {
        self.changes.len()
    }
    fn intentions(&mut self) -> Result<()> {
        for c in self.changes.iter_mut() {
            c.serial = self.log.plan(&c.entry, &c.to, c.reason)?;
        }
        #[cfg(test)]
        fault::at("before-intentions");
        self.log.sync()?;
        #[cfg(test)]
        fault::at("after-intentions");
        Ok(())
    }
    fn install(&mut self, index: usize) -> Result<bool> {
        let c = &mut self.changes[index];
        c.refusal = install(self.session, &self.log.root.join(&c.to), &c.entry)?;
        #[cfg(test)]
        fault::at("after-install");
        Ok(c.refusal.is_none())
    }
    fn record(&mut self, index: usize, installed: bool) -> Result<()> {
        self.log.result(self.changes[index].serial, installed)
    }
    fn sync_results(&mut self) -> Result<()> {
        #[cfg(test)]
        fault::at("before-confirmations");
        self.log.sync()?;
        #[cfg(test)]
        fault::at("after-confirmations");
        Ok(())
    }
}

// Directory markers arrive in the same component order as the deferred rows.
// Only changed components need a mapping. Unchanged descendants inherit the
// resolved parent. Pop a frame only after every descendant has been written.
struct Frame {
    from: String,
    to: String,
    modified: Option<SystemTime>,
    mapping: Queue,
    next: Option<(String, String)>,
}
impl Frame {
    fn resolve(&mut self, name: &str) -> Result<String> {
        if self.next.is_none()
            && let Some(data) = self.mapping.next()?
        {
            let [from, to] = record::decode(&data, 1010)?;
            let string = |b: &[u8]| {
                String::from_utf8(b.to_vec()).map_err(|_| invalid("invalid name mapping"))
            };
            self.next = Some((string(from)?, string(to)?));
        }
        if self.next.as_ref().is_some_and(|(from, _)| from == name) {
            return Ok(self.next.take().unwrap().1);
        }
        Ok(join(&self.to, split(name).1))
    }
}
struct Writer<'a, S: ReadStore> {
    session: ReadSession<'a, S>,
    log: Journal<'a>,
    stack: Vec<Frame>,
    budget: Budget,
    deferred: Queue,
    batch: Vec<Change>,
    bytes: usize,
    recovered: Option<String>,
    unique: u64,
    originals_done: bool,
}
impl<S: ReadStore> Writer<'_, S> {
    fn parent(&self) -> &Frame {
        self.stack.last().unwrap()
    }
    fn number(&mut self) -> Result<u64> {
        self.unique = self
            .unique
            .checked_add(1)
            .ok_or_else(|| invalid("name space exhausted"))?;
        Ok(self.unique)
    }
    fn recovery(&mut self) -> Result<String> {
        if self.recovered.is_none() {
            for prefix in [".steady-recovered", "r"] {
                let mut n = 1u64;
                loop {
                    let dir = if n == 1 {
                        prefix.to_string()
                    } else {
                        format!("{prefix}-{n}")
                    };
                    let path = self.log.root.join(&dir);
                    match probe(&path)? {
                        Some(RenameReason::Shortened) => break,
                        Some(_) => (),
                        None => match create_dir(&path) {
                            Ok(()) => {
                                disk::sync_dir(self.log.root)?;
                                self.recovered = Some(dir);
                                break;
                            }
                            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                            Err(e) => return Err(e),
                        },
                    }
                    n = n
                        .checked_add(1)
                        .ok_or_else(|| invalid("recovery name exhausted"))?;
                }
                if self.recovered.is_some() {
                    break;
                }
            }
        }
        self.recovered
            .clone()
            .ok_or_else(|| invalid("cannot create recovery directory"))
    }
    fn alternative(
        &mut self,
        e: &SnapshotEntry,
        reason: RenameReason,
        again: bool,
    ) -> Result<(String, RenameReason)> {
        let name = split(&e.name).1;
        if reason == RenameReason::Collision {
            let (stem, ext) = match name.rfind('.') {
                Some(i) if i > 0 => name.split_at(i),
                _ => (name, ""),
            };
            // Bound common probes even for a very large equivalence class.
            for n in 2..=16 {
                let suffix = format!(" ({n}){ext}");
                if suffix.len() >= 255 {
                    break;
                }
                let mut end = stem.len().min(255 - suffix.len());
                while !stem.is_char_boundary(end) {
                    end -= 1;
                }
                if end == 0 {
                    break;
                }
                let to = join(&self.parent().to, &format!("{}{suffix}", &stem[..end]));
                match check(&self.log.root.join(&to), e.kind)? {
                    None => return Ok((to, reason)),
                    Some(RenameReason::Shortened) => break,
                    _ => (),
                }
            }
        }
        if !again || reason == RenameReason::Collision {
            loop {
                let id = self.number()?;
                let to = join(&self.parent().to, &format!("~{id}"));
                match check(&self.log.root.join(&to), e.kind)? {
                    None => {
                        return Ok((
                            to,
                            if reason == RenameReason::Collision {
                                reason
                            } else {
                                RenameReason::Shortened
                            },
                        ));
                    }
                    Some(RenameReason::Shortened) => break,
                    _ => (),
                }
            }
        }
        let dir = self.recovery()?;
        loop {
            let to = join(&dir, &self.number()?.to_string());
            match check(&self.log.root.join(&to), e.kind)? {
                None => return Ok((to, RenameReason::Recovered)),
                Some(RenameReason::Collision) => (),
                _ => return Err(invalid("recovery path too long")),
            }
        }
    }

    fn defer(&mut self, entry: &SnapshotEntry, reason: RenameReason) -> Result<()> {
        self.deferred.push(browse::restore_encode(
            u64::from(reason == RenameReason::Collision),
            entry,
        )?)
    }
    fn submit(&mut self, entry: SnapshotEntry, to: String, reason: RenameReason) -> Result<()> {
        let cost = entry.name.capacity() + to.capacity() + 2 * size_of::<Change>();
        if !self.batch.is_empty()
            && (self.batch.len() == self.log.options.batch_size
                || cost > self.log.options.metadata_bytes.saturating_sub(self.bytes))
        {
            self.flush()?;
        }
        self.bytes += cost;
        self.batch.push(Change {
            entry,
            to,
            reason,
            serial: 0,
            refusal: None,
        });
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        if self.batch.is_empty() {
            return Ok(());
        }
        let mut changes = std::mem::take(&mut self.batch);
        self.bytes = 0;
        let limit = self.log.options.batch_size;
        naming::publish(
            &mut Delivery {
                session: &self.session,
                log: &mut self.log,
                changes: &mut changes,
            },
            limit,
        )?;
        for mut c in changes {
            while let Some(reason) = c.refusal {
                if !self.originals_done {
                    self.defer(&c.entry, reason)?;
                    break;
                }
                if c.reason == RenameReason::Recovered && reason != RenameReason::Collision {
                    return Err(invalid("unusable recovery path"));
                }
                let (next, why) = self.alternative(&c.entry, reason, true)?;
                if next == c.to {
                    return Err(invalid("inconsistent name refusal"));
                }
                (c.to, c.reason) = (next, why);
                naming::publish(
                    &mut Delivery {
                        session: &self.session,
                        log: &mut self.log,
                        changes: std::slice::from_mut(&mut c),
                    },
                    limit,
                )?;
            }
            if c.refusal.is_some() {
                continue;
            }
            if self.originals_done && c.entry.kind == EntryKind::Directory {
                self.stack.last_mut().unwrap().mapping.push(record::encode(
                    1010,
                    &[c.entry.name.as_bytes(), c.to.as_bytes()],
                ))?;
            }
            self.log.changed += 1;
            (self.log.notify)(&RenameEvent {
                original: c.entry.name,
                restored: c.to,
                kind: c.entry.kind,
                reason: c.reason,
                report_path: self.log.path.clone().unwrap(),
            })?;
        }
        Ok(())
    }
    fn child(&mut self, e: SnapshotEntry) -> Result<()> {
        let (parent, part) = split(&e.name);
        if self.parent().from != parent || !naming::permitted(self.originals_done, false) {
            return Err(invalid("unexpected restore parent"));
        }
        if self.parent().to != parent {
            let to = join(&self.parent().to, part);
            self.submit(e, to, RenameReason::Parent)?;
        } else if let Some(reason) = install(&self.session, &self.log.root.join(&e.name), &e)? {
            self.defer(&e, reason)?;
        }
        Ok(())
    }
    fn finish_children(&mut self) -> Result<()> {
        self.flush()?;
        self.originals_done = true;
        while let Some(data) = self.deferred.next()? {
            let row = browse::restore_decode(self.log.id, &data)?;
            let why = if row.rank == 1 {
                RenameReason::Collision
            } else {
                RenameReason::Shortened
            };
            let (to, reason) = self.alternative(&row.entry, why, false)?;
            if !naming::permitted(self.originals_done, true) {
                return Err(invalid("early rename"));
            }
            self.submit(row.entry, to, reason)?;
        }
        self.flush()?;
        self.deferred = self.budget.queue();
        Ok(())
    }
    fn leave(&mut self) -> Result<()> {
        let mut top = self
            .stack
            .pop()
            .ok_or_else(|| invalid("missing directory"))?;
        if top.next.is_some() || top.mapping.next()?.is_some() {
            return Err(invalid("unconsumed directory mapping"));
        }
        if let Some(time) = top.modified {
            set_directory_time(&self.log.root.join(top.to), time)?;
        }
        Ok(())
    }
    fn enter(&mut self, dir: SnapshotEntry) -> Result<()> {
        self.finish_children()?;
        let parent = split(&dir.name).0;
        while self.stack.last().is_some_and(|p| p.from != parent) {
            self.leave()?;
        }
        let to = self
            .stack
            .last_mut()
            .ok_or_else(|| invalid("missing directory mapping"))?
            .resolve(&dir.name)?;
        disk::dir(&self.log.root.join(&to))?;
        self.stack.push(Frame {
            from: dir.name,
            to,
            modified: dir.modified,
            mapping: self.budget.queue(),
            next: None,
        });
        self.originals_done = false;
        Ok(())
    }
}
pub(super) fn restore<S: ReadStore>(
    repo: &Repository<S>,
    id: SnapshotId,
    root: &Path,
    options: TreeRestoreOptions,
    notify: &mut dyn FnMut(&RenameEvent) -> Result<()>,
    catalog: &mut browse::RestoreCatalog<'_, S>,
) -> Result<TreeRestoreReport> {
    let budget = Budget::new(
        options.metadata_bytes,
        options.temporary,
        repo.store.local_root(),
    );
    let mut writer = Writer {
        session: repo.read_session(ReadOptions::default())?,
        log: Journal::new(root, id, options, repo.store.local_root(), notify)?,
        stack: vec![Frame {
            from: String::new(),
            to: String::new(),
            modified: None,
            mapping: budget.queue(),
            next: None,
        }],
        deferred: budget.queue(),
        budget,
        batch: Vec::new(),
        bytes: 0,
        recovered: None,
        unique: 0,
        originals_done: false,
    };
    catalog.walk(|row| match row {
        TreeRow::Child(e) => writer.child(e),
        TreeRow::Enter(e) => writer.enter(e),
    })?;
    writer.finish_children()?;
    while !writer.stack.is_empty() {
        writer.leave()?;
    }
    disk::sync_dir(root)?;
    writer.log.finish(catalog.stats)
}
