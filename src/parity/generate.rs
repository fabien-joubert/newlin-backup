use super::*;
use crate::index::{Roots, Tree};

/// Capture authenticated physical metadata reads, including inventory
/// overflow objects and internal index pages, not only their leaf rows.
struct Inventory<'a> {
    store: &'a dyn ReadStore,
    found: Mutex<BTreeMap<String, Object>>,
}
impl Inventory<'_> {
    fn add(&self, obj: Object) -> Result<()> {
        let mut map = self
            .found
            .lock()
            .map_err(|_| invalid("inventory poisoned"))?;
        if map.get(&obj.name).is_some_and(|existing| *existing != obj) {
            return Err(invalid("inconsistent physical identity"));
        }
        map.insert(obj.name.clone(), obj);
        Ok(())
    }
}
impl ReadStore for Inventory<'_> {
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let raw = self.store.get(key)?;
        if let Some(bytes) = &raw {
            if bytes.is_empty() || bytes.len() > MAX_OBJECT {
                return Err(invalid("invalid protected object size"));
            }
            self.add(Object {
                name: key.to_owned(),
                digest: hash(bytes, None)?,
                size: bytes.len(),
            })?;
        }
        Ok(raw)
    }
}

fn collect(
    store: &dyn ReadStore,
    owner: &ViewKey,
    mut head: Snapshot,
    prior: Option<&Catalog>,
) -> Result<Vec<Object>> {
    let inventory = Inventory {
        store,
        found: Mutex::default(),
    };
    let trees = Tree::all(owner, Roots::default())?;
    let mut visited = BTreeSet::new();
    let covered = prior.map(|p| p.dir.head);
    while head.sequence > covered.map_or(0, |p| p.sequence) {
        let raw = required(&inventory, &commit_name(head.sequence))?;
        let root = private_root(owner, head, &raw)?;
        if !root.delivery.is_empty()
            && required(&inventory, &access::mailbox(&root.delivery)?)? != *root.delivery
        {
            return Err(invalid("undelivered grant"));
        }
        recovery::inventory(&inventory, root.indexes.1, |id, digest, size| {
            inventory.add(Object {
                name: pack::name(&id),
                digest,
                size,
            })
        })?;
        for (i, t) in root.indexes.0.into_iter().enumerate() {
            for page in t
                .changes
                .into_iter()
                .chain(t.runs.into_iter().map(|(_, id)| id))
            {
                if visited.insert((i, page))
                    && !prior.is_some_and(|p| p.members.contains_key(&file::object(&page)))
                {
                    trees[i].visit_pages(&inventory, page, &mut |_, _| Ok(()))?;
                }
            }
        }
        head.sequence -= 1;
        head.digest = root.previous;
    }
    if covered.is_some_and(|pin| pin != head) {
        return Err(invalid("unrelated protection history"));
    }
    let mut new = Vec::new();
    for obj in inventory
        .found
        .into_inner()
        .map_err(|_| invalid("inventory poisoned"))?
        .into_values()
    {
        if let Some((_, existing)) = prior.and_then(|catalog| catalog.member(&obj.name)) {
            if existing != &obj {
                return Err(invalid("conflicting protected object"));
            }
        } else {
            new.push(obj);
        }
    }
    Ok(new)
}

/// Both estimation and publication use the exact same descriptors and sizes.
/// Randomized ciphertext is reused by authenticated plaintext identity on retry.
struct Output<'a, S> {
    writer: &'a RepositoryWriter<S>,
    write: bool,
    cost: ProtectionCost,
}
impl<S: WriteStore> Output<'_, S> {
    fn put(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        let store = &self.writer.store;
        if let Some(existing) = store.get(name)? {
            if existing != bytes {
                return Err(invalid("conflicting protection object"));
            }
            if self.write {
                store.confirm_existing(name)?;
            }
        } else {
            if self.write {
                repository::publish(store, name, bytes)?;
            }
            self.cost.added_bytes += bytes.len() as u64;
            if name.starts_with('y') {
                self.cost.added_parity_bytes += bytes.len() as u64;
            }
        }
        if !name.starts_with('y') {
            self.cost.catalog_bytes += bytes.len() as u64;
        }
        Ok(())
    }
    fn page(&mut self, plain: &[u8]) -> Result<Id> {
        let owner = &self.writer.owner;
        let id = page_id(owner, plain)?;
        let mut raw = None;
        for i in 0..COPIES {
            if let Some(existing) = self.writer.store.get(&page_name(&id, i)?)? {
                if decrypt(owner, &id, &existing)?.as_slice() != plain {
                    return Err(invalid("conflicting page"));
                }
                raw = Some(existing);
                break;
            }
        }
        let bytes = match raw {
            Some(v) => v,
            None => crypto::seal(&*owner.derive(b"PRTYPG01")?, &page_aad(owner, &id), plain)?,
        };
        for i in 0..COPIES {
            self.put(&page_name(&id, i)?, &bytes)?;
        }
        Ok(id)
    }
    fn run(
        mut self,
        request: ProtectionRequest,
        previous: &mut Option<Snapshot>,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<ProtectionReceipt> {
        let w = self.writer;
        let store = &w.store;
        let head = request.snapshot;
        let level = request.level;
        let prior = Catalog::find(store, &w.owner, head)?;
        *previous = prior.as_ref().map(|p| p.dir.head);
        let new = collect(store, &w.owner, head, prior.as_ref())?;
        let mut groups = Vec::new();
        let mut tail = [0; 32];
        let mut keep = 0;
        let mut existing = None;
        if let Some(old) = prior {
            groups = old.groups;
            if groups
                .iter()
                .all(|g| g.parity.len() >= level.shards(g.units.len()).unwrap_or(usize::MAX))
            {
                tail = old.dir.tail;
                keep = groups.len();
                for (id, len) in old.pages {
                    if head == old.dir.head {
                        // A prior attempt may have lost the last acknowledgment.
                        let (raw, _) = read_page(store, &w.owner, &id)?;
                        for i in 0..COPIES {
                            self.put(&page_name(&id, i)?, &raw)?;
                        }
                    } else {
                        self.cost.catalog_bytes += (len * COPIES as usize) as u64;
                    }
                }
            }
            if head == old.dir.head && level <= old.dir.level {
                existing = Some(old.dir);
            }
        }
        groups.extend(group(new));
        for (index, g) in groups.iter_mut().enumerate() {
            let target = level.shards(g.units.len())?;
            let m = target.max(g.parity.len());
            self.cost.record(g, target);
            if m > g.parity.len() || existing.is_some() {
                let checks = g.generate(m, |o| o.read(store))?;
                for (i, buf) in checks.into_iter().enumerate() {
                    let digest = hash(&buf, None)?;
                    if let Some(old) = g.parity.get(i) {
                        if *old != digest {
                            return Err(invalid("parity position changed"));
                        }
                    } else {
                        g.parity.push(digest);
                    }
                    self.put(&parity_name(&digest), &buf)?;
                }
            }
            progress(callback, Phase::Protection, (index + 1) as u64)?;
        }
        tail = pages(&groups[keep..], tail, |bytes| self.page(bytes))?;
        let genesis = required(store, &commit_name(1))?;
        let obj = groups
            .iter()
            .flat_map(Group::objects)
            .find(|o| o.name == commit_name(1))
            .ok_or_else(|| invalid("missing protected genesis"))?;
        if !obj.valid(&genesis)? {
            return Err(invalid("genesis changed"));
        }
        for i in 0..COPIES {
            self.put(&bootstrap(i), &genesis)?;
        }
        let (rate, raw) = match existing {
            Some(d) => (d.level, d.raw),
            None => (
                level,
                w.authority.sign(&Directory::body(head, level, &tail))?,
            ),
        };
        // A signed entry point can only refer to durable, verified payloads.
        for i in 0..COPIES {
            self.put(&root_name(head.sequence, rate, i), &raw)?;
        }
        Ok(ProtectionReceipt {
            request,
            cost: self.cost,
        })
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Set the policy for subsequent high-level backups on this handle.
    /// Persisted with the next user snapshot. Use configure_parity for an immediate publication.
    pub fn set_parity(&mut self, level: Parity) {
        self.parity = level;
    }
    pub fn parity(&self) -> Parity {
        self.parity
    }
    pub fn last_protection(&self) -> Option<ProtectionReceipt> {
        self.protection
    }
    /// Read and encode without creating, confirming or preparing any objects.
    pub fn estimate_protection(&self, level: Parity) -> Result<ProtectionCost> {
        if level == Parity::Off {
            let mut cost = ProtectionCost::default();
            if let Some(c) = Catalog::find(&self.store, &self.owner, self.head)? {
                for g in &c.groups {
                    cost.record(g, 0);
                }
                let (_, genesis) = c
                    .member(&commit_name(1))
                    .ok_or_else(|| invalid("missing genesis binding"))?;
                let page_bytes: usize = c.pages.iter().map(|(_, size)| *size).sum();
                cost.catalog_bytes =
                    (page_bytes as u64 + genesis.size as u64 + c.dir.raw.len() as u64)
                        * COPIES as u64;
            }
            return Ok(cost);
        }
        let request = ProtectionRequest::new(&self.authority, self.head, None, level)?;
        Ok(Output {
            writer: self,
            write: false,
            cost: Default::default(),
        }
        .run(request, &mut None, &mut None)?
        .cost)
    }
    pub(crate) fn protect_backup(
        &mut self,
        info: SnapshotInfo,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<Option<ProtectionReceipt>> {
        let id = info.id;
        let level = self.parity.max(info.requested_parity);
        if level == Parity::Off {
            return Ok(None);
        }
        let snapshot = if self.head.sequence == id.sequence() {
            self.head
        } else {
            self.publication_at(id.sequence())?
                .ok_or_else(|| invalid("missing backup position"))?
                .0
        };
        self.resume_inner(
            ProtectionRequest::new(&self.authority, snapshot, Some(id), level)?,
            callback,
        )
        .map(Some)
    }
    /// Protect the current journal without creating another user backup.
    pub fn protect(&mut self, level: Parity) -> Result<ProtectionReceipt> {
        self.resume_protection(ProtectionRequest::new(
            &self.authority,
            self.head,
            None,
            level,
        )?)
    }
    pub fn resume_protection(&mut self, request: ProtectionRequest) -> Result<ProtectionReceipt> {
        self.resume_inner(request, &mut None)
    }
    pub fn resume_with_progress(
        &mut self,
        request: ProtectionRequest,
        mut callback: IntegrityCallback<'_>,
    ) -> Result<ProtectionReceipt> {
        self.resume_inner(request, &mut callback)
    }
    fn resume_inner(
        &mut self,
        request: ProtectionRequest,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<ProtectionReceipt> {
        let pin = request.snapshot;
        if ProtectionRequest::new(&self.authority, pin, request.backup, request.level)? != request
            || pin.repository != self.head.repository
            || pin.sequence == 0
            || pin.sequence > self.head.sequence
            || request.level == Parity::Off
            || (pin != self.head && self.publication_at(pin.sequence)?.map(|x| x.0) != Some(pin))
            || request
                .backup
                .is_some_and(|id| id.sequence() != pin.sequence)
        {
            return Err(invalid("invalid protection request"));
        }
        let mut previous = self.protection.map(|r| r.request.snapshot);
        let result = (|| {
            self.ready()?;
            if let Some(id) = request.backup {
                self.snapshot_info_raw(id)?;
            }
            Output {
                writer: self,
                write: true,
                cost: Default::default(),
            }
            .run(request, &mut previous, callback)
        })();
        let receipt = result.map_err(|cause: io::Error| {
            io::Error::new(
                cause.kind(),
                ProtectionError {
                    request,
                    previous,
                    cause,
                },
            )
        })?;
        self.protection = Some(receipt);
        Ok(receipt)
    }
}

impl ProtectionCost {
    fn record(&mut self, g: &Group, target: usize) {
        for obj in g.objects() {
            if obj.name.starts_with('p') {
                self.pack_bytes += obj.size as u64;
            } else {
                self.metadata_bytes += obj.size as u64;
            }
        }
        self.groups += 1;
        self.incomplete_groups += usize::from(g.units.len() < 20);

        let total = target.max(g.parity.len());
        self.retained_parity_bytes += ((total - target) * g.width()) as u64;
        self.parity_bytes += (total * g.width()) as u64;
    }
}
