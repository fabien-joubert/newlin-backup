use crate::{
    crypto::hash,
    index::{BLOCKS, Roots, Tree, VERSIONS},
    repository::{commit_name, private_root, required},
    *,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

/// Signed savings. Percentages use a scale of 100 and are absent only for a zero base.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StorageGain {
    pub bytes: i128,
    /// Contribution to savings relative to logical bytes.
    pub logical_percent: Option<f64>,
    /// Savings relative to input bytes at this stage.
    pub stage_percent: Option<f64>,
}

impl StorageGain {
    fn new(input: u64, output: u64, logical: u64) -> Self {
        let bytes = i128::from(input) - i128::from(output);
        let percent = |base: u64| (base != 0).then(|| bytes as f64 * 100.0 / base as f64);
        Self {
            bytes,
            logical_percent: percent(logical),
            stage_percent: percent(input),
        }
    }
}

/// Disjoint physical byte counts outside the block payloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageOverhead {
    /// Publications, grants, inventory overflow, manifests and reference pages.
    pub metadata_bytes: u64,
    /// Published index pages, including shared checkpoints only for the global report.
    pub index_bytes: u64,
    /// Block headers and encryption overhead.
    pub envelope_bytes: u64,
    /// All published protection generations and catalogs, global only.
    pub parity_bytes: u64,
    /// Remaining bytes in published packs, e.g. unused extents after resume, global only.
    pub unattributed_bytes: u64,
}

/// Logical bytes = payload bytes + deduplication savings + Zstd savings.
/// Overhead is separate. A snapshot only accounts for its own new storage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StorageSavings {
    pub logical_bytes: u64,
    pub unique_raw_bytes: u64,
    pub payload_bytes: u64,
    pub deduplication: StorageGain,
    pub zstd: StorageGain,
    pub overhead: StorageOverhead,
}

fn add(total: &mut u64, n: u64) -> Result<()> {
    *total = total
        .checked_add(n)
        .ok_or_else(|| invalid("storage size overflow"))?;
    Ok(())
}

// Track authenticated reads by purpose. Index pages and overflow objects
// share the same namespace, so a filename prefix alone cannot classify them.
type Objects = BTreeMap<String, (Id, usize)>;
struct Meter<'a> {
    store: &'a dyn ReadStore,
    objects: Mutex<Objects>,
    ranges: Mutex<BTreeSet<(String, usize, usize)>>,
}
impl<'a> Meter<'a> {
    fn new(store: &'a dyn ReadStore) -> Self {
        Self {
            store,
            objects: Mutex::default(),
            ranges: Mutex::default(),
        }
    }
}
impl ReadStore for Meter<'_> {
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let data = self.store.get(name)?;
        if let Some(raw) = &data {
            let value = (hash(raw, None)?, raw.len());
            let mut objects = self
                .objects
                .lock()
                .map_err(|_| invalid("size inventory poisoned"))?;
            if objects
                .insert(name.to_owned(), value)
                .is_some_and(|v| v != value)
            {
                return Err(invalid("inconsistent storage object"));
            }
        }
        Ok(data)
    }
    fn range(&self, name: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        let data = self.store.range(name, offset, len)?;
        self.ranges
            .lock()
            .map_err(|_| invalid("range inventory poisoned"))?
            .insert((name.to_owned(), offset, len));
        Ok(data)
    }
}

#[derive(Default)]
struct Totals {
    versions: u64,
    logical: u64,
    raw: u64,
    payload: u64,
    overhead: StorageOverhead,
    // Keep only digests of the references, never the segment keys.
    blocks: BTreeMap<Id, (u64, bool)>,
}

impl Totals {
    fn block(&mut self, store: &Meter<'_>, repo: &Id, key: &Id, id: Id, r: &[u8]) -> Result<()> {
        let encoded = pack::read(store, repo, pack::BLOCK, r, None)?;
        let data = codec::decompress(&encoded)?;
        if hash(&data, Some(key))? != id {
            return Err(invalid("wrong block identity"));
        }
        let [_, _, body] = record::decode(&encoded, 10)?;
        let size = data.len() as u64;
        if self.blocks.insert(hash(r, None)?, (size, false)).is_some() {
            return Err(invalid("duplicate block reference"));
        }
        add(&mut self.raw, size)?;
        add(&mut self.payload, body.len() as u64)
    }

    fn version(
        &mut self,
        store: &Meter<'_>,
        source: &impl ReadStore,
        repo: &Id,
        id: Id,
        r: &[u8],
        snapshot: Option<SnapshotId>,
    ) -> Result<()> {
        let manifest = file::Manifest::load(store, repo, id, r, None)?;
        if let Some(expected) = snapshot
            && manifest.info.entry.as_ref().map(|entry| entry.snapshot) != Some(expected)
        {
            return Err(invalid("wrong snapshot manifest"));
        }
        add(&mut self.versions, 1)?;
        let size = manifest.info.size;
        add(&mut self.logical, size)?;
        pack::walk(
            store,
            repo,
            manifest.depth,
            manifest.refs(),
            (0, size),
            &mut |part, len| {
                let key = hash(part, None)?;
                if let Some((expected, seen)) = self.blocks.get_mut(&key) {
                    if len != *expected {
                        return Err(invalid("wrong block length"));
                    }
                    *seen = true;
                } else {
                    // Older blocks are input to deduplication, never to this snapshot's Zstd stage.
                    if snapshot.is_none()
                        || file::chunk(source, repo, part, None)?.len() as u64 != len
                    {
                        return Err(invalid("unaccounted block"));
                    }
                    self.blocks.insert(key, (len, true));
                }
                Ok(())
            },
        )
    }

    fn finish(self) -> Result<StorageSavings> {
        if self.raw > self.logical || self.blocks.values().any(|&(_, seen)| !seen) {
            return Err(invalid("inconsistent storage totals"));
        }
        Ok(StorageSavings {
            logical_bytes: self.logical,
            unique_raw_bytes: self.raw,
            payload_bytes: self.payload,
            deduplication: StorageGain::new(self.logical, self.raw, self.logical),
            zstd: StorageGain::new(self.raw, self.payload, self.logical),
            overhead: self.overhead,
        })
    }
}

fn account_packs(
    store: &impl ReadStore,
    packs: Objects,
    metadata: Meter<'_>,
    blocks: Meter<'_>,
    totals: &mut Totals,
    global: bool,
) -> Result<()> {
    let mut ranges = BTreeMap::new();
    for (meter, is_block) in [(metadata, false), (blocks, true)] {
        for (_, size) in meter
            .objects
            .into_inner()
            .map_err(|_| invalid("size inventory poisoned"))?
            .into_values()
        {
            add(&mut totals.overhead.metadata_bytes, size as u64)?;
        }
        for (name, offset, len) in meter
            .ranges
            .into_inner()
            .map_err(|_| invalid("range inventory poisoned"))?
        {
            if !packs.contains_key(&name)
                || ranges.insert((name, offset), (len, is_block)).is_some()
            {
                return Err(invalid("invalid pack membership"));
            }
        }
    }
    let mut ranges = ranges.into_iter().peekable();
    for (name, (digest, size)) in packs {
        let bytes = required(store, &name)?;
        if bytes.len() != size || hash(&bytes, None)? != digest {
            return Err(invalid("published pack mismatch"));
        }
        let mut end = 0;
        let mut used = 0;
        while let Some(((_, start), (len, block))) = ranges.next_if(|((n, _), _)| *n == name) {
            if start < end || start + len > size {
                return Err(invalid("invalid pack extent"));
            }
            end = start + len;
            used += len;
            let category = if block {
                &mut totals.overhead.envelope_bytes
            } else {
                &mut totals.overhead.metadata_bytes
            };
            add(category, len as u64)?;
        }
        if global {
            add(
                &mut totals.overhead.unattributed_bytes,
                (size - used) as u64,
            )?;
        }
    }
    totals.overhead.envelope_bytes = totals
        .overhead
        .envelope_bytes
        .checked_sub(totals.payload)
        .ok_or_else(|| invalid("invalid payload total"))?;
    Ok(())
}

impl<S: ReadStore> Repository<S> {
    /// Measure all published versions at this position, including standalone additions.
    /// Read and validate manifests, unique blocks, indexes and historical parity.
    /// Excludes abandoned writes and filesystem allocation. Returns an error on incomplete reads.
    /// O(B + N log(N+1)) work for B bytes read and N visited objects, rows and
    /// extents, plus four protection level probes per publication. O(N) inventory space.
    pub fn storage_savings(&self) -> Result<StorageSavings> {
        self.measure(None)
    }

    /// Measure incremental savings at the publication of this exact backup ID.
    /// Reused blocks save their full logical length. Shared checkpoints and parity
    /// belong to the global report. Fails if required data cannot be read.
    /// O(B + N log(N+1)) work for B bytes read (including the journal back to
    /// this backup) and N visited objects, rows and extents. O(N) inventory space.
    pub fn snapshot_savings(&self, id: SnapshotId) -> Result<StorageSavings> {
        self.measure(Some(self.snapshot_info(id)?))
    }

    fn measure(&self, target: Option<SnapshotInfo>) -> Result<StorageSavings> {
        let global = target.is_none();
        let mut totals = Totals::default();
        let mut packs = Objects::new();
        let indexes = Meter::new(&self.store);
        let metadata = Meter::new(&self.store);
        let blocks = Meter::new(&self.store);
        let mut parity = ParityInventory::default();
        let key = self.owner.derive(b"DEDUP001")?;
        let trees = Tree::all(&self.owner, Roots::parse(&self.state)?)?;
        let mut visited = BTreeSet::new();
        let mut head = self.head;
        while head.sequence > 0 {
            let selected = target.is_none_or(|info| info.id.sequence() == head.sequence);
            let name = commit_name(head.sequence);
            let raw = if selected {
                required(&metadata, &name)?
            } else {
                required(&self.store, &name)?
            };
            let root = private_root(&self.owner, head, &raw)?;
            if selected {
                if global {
                    parity.visit(&self.store, &self.owner, head)?;
                }
                if !root.delivery.is_empty()
                    && required(&metadata, &access::mailbox(&root.delivery)?)? != *root.delivery
                {
                    return Err(invalid("incorrect grant"));
                }
                recovery::inventory(&metadata, root.indexes.1, |id, digest, size| {
                    let value = (digest, size);
                    if packs
                        .insert(pack::name(&id), value)
                        .is_some_and(|v| v != value)
                    {
                        return Err(invalid("conflicting pack inventory"));
                    }
                    Ok(())
                })?;
                // Read block rows before manifests, even though VERSIONS is table zero.
                for i in [
                    BLOCKS,
                    VERSIONS,
                    access::RIGHTS,
                    resume::OPS,
                    index::CATALOG,
                ] {
                    let table = &root.indexes.0[i];
                    let runs = table.runs.iter().filter(|_| global).map(|&(_, id)| id);
                    for page in table.changes.iter().copied().chain(runs) {
                        if visited.insert((i, page)) {
                            trees[i].visit_pages(&indexes, page, &mut |id, r| match i {
                                BLOCKS if !global => {
                                    totals.block(&blocks, &head.repository, &key, id, r)
                                }
                                VERSIONS if !global => totals.version(
                                    &metadata,
                                    &self.store,
                                    &head.repository,
                                    id,
                                    r,
                                    target.map(|info| info.id),
                                ),
                                _ => Ok(()),
                            })?;
                        }
                    }
                }
                if !global {
                    break;
                }
            }
            head.sequence -= 1;
            head.digest = root.previous;
        }
        if let Some(info) = target {
            if head.sequence != info.id.sequence() || totals.versions != info.entries {
                return Err(invalid("incomplete snapshot inventory"));
            }
        } else {
            // Search runs merge repeated rows, including those from index rebuilds.
            trees[BLOCKS].scan(&indexes, None, |id, r| {
                totals.block(&blocks, &self.head.repository, &key, id, r)?;
                Ok(true)
            })?;
            trees[VERSIONS].scan(&indexes, None, |id, r| {
                totals.version(&metadata, &self.store, &self.head.repository, id, r, None)?;
                Ok(true)
            })?;
            totals.overhead.parity_bytes = parity.finish(&self.store)?;
        }
        for (_, size) in indexes
            .objects
            .into_inner()
            .map_err(|_| invalid("size inventory poisoned"))?
            .into_values()
        {
            add(&mut totals.overhead.index_bytes, size as u64)?;
        }
        account_packs(&self.store, packs, metadata, blocks, &mut totals, global)?;
        totals.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_gain_and_checked_accumulation() {
        let gain = StorageGain::new(100, 105, 200);
        assert_eq!(gain.bytes, -5);
        assert_eq!(gain.logical_percent, Some(-2.5));
        assert_eq!(gain.stage_percent, Some(-5.0));
        let mut bytes = u64::MAX;
        assert!(add(&mut bytes, 1).is_err());
        assert_eq!(bytes, u64::MAX);
    }
}
