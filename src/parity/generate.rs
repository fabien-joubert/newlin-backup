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
    covered: Option<Snapshot>,
) -> Result<BTreeMap<String, Object>> {
    let inventory = Inventory {
        store,
        found: Mutex::default(),
    };
    let trees = Tree::all(owner, Roots::default())?;
    let mut visited = BTreeSet::new();
    // Skip search trees already covered at the previous boundary.
    if let Some(pin) = covered
        && pin != head
    {
        let root = private_root(
            owner,
            pin,
            &store
                .get(&commit_name(pin.sequence))?
                .ok_or_else(|| invalid("missing previous publication"))?,
        )?;
        for (i, t) in root.indexes.0.into_iter().enumerate() {
            visited.extend(t.runs.into_iter().map(|(_, page)| (i, page)));
        }
    }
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
                if visited.insert((i, page)) {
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
    inventory
        .found
        .into_inner()
        .map_err(|_| invalid("inventory poisoned"))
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
    fn page(&mut self, plain: &[u8], cache: &Cache) -> Result<Id> {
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
        if self.write {
            cache.persist(owner, &id, &bytes);
        }
        Ok(id)
    }
    fn run(
        mut self,
        request: ProtectionRequest,
        previous: &mut Option<Snapshot>,
        cache: &mut Cache,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<ProtectionReceipt> {
        let w = self.writer;
        let store = &w.store;
        let head = request.snapshot;
        let level = request.level;
        let prior = Directory::find(store, &w.owner, head)?;
        *previous = prior.as_ref().map(|d| d.head);
        let mut new = collect(store, &w.owner, head, *previous)?;
        let genesis_name = commit_name(1);
        let mut first = new.get(&genesis_name).cloned();
        let mut groups = Vec::new();
        let mut tail = [0; 32];
        let mut keep = 0;
        let mut existing = None;
        let mut inherited = None;
        if prior.is_none() {
            cache.reset();
        }
        if let Some(dir) = prior {
            let append = level <= dir.level;
            let reuse = append && head != dir.head;
            if head != dir.head {
                inherited = Some(dir.head);
            }
            let stable = reuse && level == dir.level;
            if stable && let Some((cost, genesis)) = cache.reuse(store, &w.owner, &dir, &mut new)? {
                self.cost = cost;
                first = Some(genesis);
            } else {
                cache.reset();
                let old_name = commit_name(dir.head.sequence);
                let mut bound = false;
                let mut cursor = dir.pages(store, &w.owner);
                while cursor.next_id() != [0; 32] {
                    let page = cursor.decode(stable.then_some(&mut *cache))?;
                    if append {
                        if head == dir.head {
                            // A prior attempt may have lost the last acknowledgment.
                            let (raw, _) = read_page(store, &w.owner, &page.id)?;
                            for i in 0..COPIES {
                                self.put(&page_name(&page.id, i)?, &raw)?;
                            }
                        } else {
                            self.cost.catalog_bytes += (page.size * COPIES as usize) as u64;
                        }
                    }
                    for g in page.groups {
                        for obj in g.objects() {
                            cache.insert(obj)?;
                            if obj.name == old_name && obj.digest == dir.head.digest {
                                bound = true;
                            }
                            if obj.name == genesis_name {
                                first = Some(obj.clone());
                            }
                            if new.remove(&obj.name).is_some_and(|new| new != *obj) {
                                return Err(invalid("conflicting protected object"));
                            }
                        }
                        if reuse {
                            self.cost.record(&g, level.shards(g.units.len())?);
                        } else {
                            groups.push(g);
                        }
                    }
                }
                if !bound {
                    return Err(invalid("missing protected head"));
                }
            }
            if append {
                keep = groups.len();
                tail = dir.tail;
                if head == dir.head {
                    existing = Some(dir);
                }
            }
        }
        for obj in new.values() {
            cache.insert(obj)?;
        }
        groups.extend(group(new.into_values().collect()));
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
        tail = pages(&groups[keep..], tail, |bytes| self.page(bytes, cache))?;
        let totals = self.cost;
        let genesis = required(store, &commit_name(1))?;
        let obj = first.ok_or_else(|| invalid("missing protected genesis"))?;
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
        if level == rate {
            cache.bind(head, rate, tail, obj, totals);
        } else {
            cache.reset();
        }
        Ok(ProtectionReceipt {
            request,
            cost: self.cost,
            inherited,
        })
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Set the policy for subsequent high-level backups on this handle.
    /// Persisted with the next user snapshot. Use configure_parity for an immediate publication.
    /// O(1) in-memory assignment, no immediate parity writes.
    pub fn set_parity(&mut self, level: Parity) {
        self.parity = level;
    }
    /// Read the current handle’s policy in O(1). It can differ from the saved policy.
    pub fn parity(&self) -> Parity {
        self.parity
    }
    /// Copy the protection receipt held by this writer, if any. O(1) with no physical scan.
    pub fn last_protection(&self) -> Option<ProtectionReceipt> {
        self.protection
    }
    /// Read and encode without creating, confirming or preparing any objects.
    /// Model retained groups and Reed–Solomon checks. O(bytes encoded × check rows) plus catalog
    /// traversal and grouping. Keep inventory and one group of parity buffers.
    pub fn estimate_protection(&self, level: Parity) -> Result<ProtectionCost> {
        if level == Parity::Off {
            let mut cost = ProtectionCost::default();
            if let Some(dir) = Directory::find(&self.store, &self.owner, self.head)? {
                let mut first = None;
                let name = commit_name(1);
                for page in dir.pages(&self.store, &self.owner) {
                    let page = page?;
                    cost.catalog_bytes += (page.size * COPIES as usize) as u64;
                    for g in page.groups {
                        cost.record(&g, 0);
                        if let Some(o) = g.objects().find(|o| o.name == name) {
                            first = Some(o.size);
                        }
                    }
                }
                let size = first.ok_or_else(|| invalid("missing genesis binding"))?;
                cost.catalog_bytes += (size + dir.raw.len()) as u64 * COPIES as u64;
            }
            return Ok(cost);
        }
        let request = ProtectionRequest::new(&self.authority, self.head, None, level)?;
        Ok(Output {
            writer: self,
            write: false,
            cost: Default::default(),
        }
        .run(request, &mut None, &mut Cache::disabled(), &mut None)?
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
    pub(crate) fn committed_level(&self) -> Result<Parity> {
        let Some(dir) = Directory::find(&self.store, &self.owner, self.head)? else {
            return Ok(Parity::Off);
        };
        // A lower advertised rate can still reference stronger manual groups.
        // Infer the smallest rate that explains each stored shard count. A
        // singleton with one shard alone is no evidence for a 20% policy.
        let mut level = dir.level;
        for page in dir.pages(&self.store, &self.owner) {
            for group in page?.groups {
                for rate in LEVELS.into_iter().rev() {
                    if rate.shards(group.units.len())? >= group.parity.len() {
                        level = level.max(rate);
                        break;
                    }
                }
                if level == Parity::Twenty {
                    return Ok(level);
                }
            }
        }
        Ok(level)
    }
    pub(crate) fn regroup(
        &mut self,
        level: Parity,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<ProtectionReceipt> {
        self.resume_inner(
            ProtectionRequest::new(&self.authority, self.head, None, level)?,
            callback,
        )
    }
    /// Protect the current journal without creating another user backup.
    /// Encode and read back new Reed–Solomon checks. O(bytes encoded × check rows) plus grouping
    /// and catalog lookup. Keep inventory, cache and one group of buffers.
    pub fn protect(&mut self, level: Parity) -> Result<ProtectionReceipt> {
        self.resume_protection(ProtectionRequest::new(
            &self.authority,
            self.head,
            None,
            level,
        )?)
    }
    /// Authenticate the request and retry parity without reading the original files. O(bytes
    /// encoded × check rows) plus history and catalog work. Keep inventory and group buffers.
    pub fn resume_protection(&mut self, request: ProtectionRequest) -> Result<ProtectionReceipt> {
        self.resume_inner(request, &mut None)
    }
    /// Validate the bound request before resuming protection. O(bytes encoded × check rows) plus
    /// history and grouping. Retain inventory and group buffers. Cancellation leaves the snapshot
    /// committed.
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
        let mut cache = std::mem::take(&mut self.parity_cache);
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
            .run(request, &mut previous, &mut cache, callback)
        })();
        if result.is_err() {
            cache.reset();
        }
        self.parity_cache = cache;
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
