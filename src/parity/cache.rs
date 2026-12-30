//! Disposable acceleration for a writer. Never consulted by a reader,
//! recovery, inspection, explicit retry, or change of protection rate.
use super::*;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// Writer index allocation, saturation and observed sources of protection pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProtectionCacheStats {
    pub index_bytes: usize,
    pub saturated: bool,
    pub hits: u64,
    pub local_pages: u64,
    pub repository_pages: u64,
}

// Fixed-size rows keep the index allocation (including growth) within budget.
// Keys identify names, not content. An occupied row also checks content and size.
#[derive(Clone, Copy, Default)]
struct Row {
    name: Id,
    digest: Id,
    size: u32,
}
impl Row {
    fn slot(&self, rows: &[Row]) -> usize {
        let start = u64::from_le_bytes(self.name[..8].try_into().unwrap()) as usize;
        let mut i = start & (rows.len() - 1);
        while rows[i].size != 0 && rows[i].name != self.name {
            i = (i + 1) & (rows.len() - 1);
        }
        i
    }
}
#[derive(Default)]
struct Index {
    rows: Vec<Row>,
    used: usize,
    // Set only after validating the complete directory and publishing its successor.
    binding: Option<(Snapshot, Parity, Id)>,
    totals: ProtectionCost,
    genesis: Option<Object>,
}
impl Index {
    fn grow(&mut self, limit: usize) -> bool {
        let n = self.rows.len().saturating_mul(2).max(16);
        if n.saturating_add(self.rows.capacity()) > limit / size_of::<Row>() {
            return false;
        }
        let mut rows = Vec::new();
        if rows.try_reserve_exact(n).is_err() {
            return false;
        }
        rows.resize(n, Row::default());
        for row in self.rows.iter().filter(|r| r.size != 0) {
            let i = row.slot(&rows);
            rows[i] = *row;
        }
        self.rows = rows;
        true
    }
}
struct Local {
    root: PathBuf,
    location: Id,
}
impl Local {
    fn address(&self, key: &ViewKey, id: &Id) -> Result<(PathBuf, Vec<u8>)> {
        let aad = [
            b"steady-parity-cache-v1".as_slice(),
            &key.repository,
            &self.location,
            id,
        ]
        .concat();
        let name = bin2hex(&hash(&aad, None)?);
        Ok((self.root.join(name), aad))
    }
    fn get(&self, owner: &ViewKey, id: &Id) -> Result<(Vec<u8>, Plain)> {
        disk::dir(&self.root)?;
        let (path, aad) = self.address(owner, id)?;
        let file = disk::checked_file(&path)?;
        let mut bytes = Vec::new();
        file.take(256 * 1024 + 256).read_to_end(&mut bytes)?;
        let raw = crypto::open(&*owner.derive(b"PRTYCA01")?, &aad, &bytes)?;
        let plain = decrypt(owner, id, &raw)?;
        Ok((raw.to_vec(), plain))
    }
    fn put(&self, owner: &ViewKey, id: &Id, raw: &[u8]) -> Result<()> {
        let (path, aad) = self.address(owner, id)?;
        let bytes = crypto::seal(&*owner.derive(b"PRTYCA01")?, &aad, raw)?;
        disk::atomic(&path, |f| f.write_all(&bytes))
    }
}

pub(crate) struct Cache {
    limit: usize,
    index: Index,
    local: Option<Local>,
    stats: ProtectionCacheStats,
}
impl Default for Cache {
    fn default() -> Self {
        Self::new(64 << 20, None)
    }
}
impl Cache {
    fn new(limit: usize, local: Option<Local>) -> Self {
        Self {
            limit,
            local,
            index: Index::default(),
            stats: ProtectionCacheStats::default(),
        }
    }
    pub(super) fn disabled() -> Self {
        Self::new(0, None)
    }
    pub(super) fn reset(&mut self) {
        self.index = Index::default();
        self.stats.saturated = false;
    }
    pub(super) fn insert(&mut self, obj: &Object) -> Result<()> {
        if self.stats.saturated {
            return Ok(());
        }
        if self.index.used * 4 >= self.index.rows.len() * 3 && !self.index.grow(self.limit) {
            self.index = Index::default();
            self.stats.saturated = true;
            return Ok(());
        }
        let row = Row {
            name: hash(obj.name.as_bytes(), None)?,
            digest: obj.digest,
            size: obj.size as u32,
        };
        let i = row.slot(&self.index.rows);
        if self.index.rows[i].size != 0 {
            return Err(invalid("duplicate protected object"));
        }
        self.index.rows[i] = row;
        self.index.used += 1;
        Ok(())
    }
    pub(super) fn reuse(
        &mut self,
        store: &dyn ReadStore,
        owner: &ViewKey,
        dir: &Directory,
        new: &mut BTreeMap<String, Object>,
    ) -> Result<Option<(ProtectionCost, Object)>> {
        if self.index.binding != Some((dir.head, dir.level, dir.tail)) {
            return Ok(None);
        }
        // Never extend a missing tip solely because a cache remembers it.
        self.stats.repository_pages += 1;
        read_page(store, owner, &dir.tail)?;
        let mut covered = Vec::new();
        for obj in new.values() {
            let name = hash(obj.name.as_bytes(), None)?;
            let slot = Row {
                name,
                ..Default::default()
            }
            .slot(&self.index.rows);
            let old = self.index.rows[slot];
            if old.size != 0 {
                if old.digest != obj.digest || old.size as usize != obj.size {
                    return Err(invalid("conflicting protected object"));
                }
                covered.push(obj.name.clone());
            }
        }
        for name in covered {
            new.remove(&name);
        }
        self.stats.hits += 1;
        let first = self
            .index
            .genesis
            .clone()
            .ok_or_else(|| invalid("missing cached genesis"))?;
        Ok(Some((self.index.totals, first)))
    }
    pub(super) fn bind(
        &mut self,
        head: Snapshot,
        rate: Parity,
        tail: Id,
        genesis: Object,
        mut totals: ProtectionCost,
    ) {
        if self.stats.saturated || self.index.rows.is_empty() {
            return;
        }
        totals.added_bytes = 0;
        totals.added_parity_bytes = 0;
        self.index.binding = Some((head, rate, tail));
        self.index.genesis = Some(genesis);
        self.index.totals = totals;
    }
    pub(super) fn persist(&self, owner: &ViewKey, id: &Id, raw: &[u8]) {
        if let Some(local) = &self.local {
            let _ = local.put(owner, id, raw);
        }
    }
    pub(super) fn page(
        &mut self,
        store: &dyn ReadStore,
        owner: &ViewKey,
        id: &Id,
        tip: bool,
    ) -> Result<(Vec<u8>, Plain)> {
        if !tip
            && let Some(local) = &self.local
            && let Ok(pair) = local.get(owner, id)
        {
            self.stats.local_pages += 1;
            return Ok(pair);
        }
        self.stats.repository_pages += 1;
        let pair = read_page(store, owner, id)?;
        self.persist(owner, id, &pair.0);
        Ok(pair)
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Limit index allocation, not working buffers. Supply a separate, existing
    /// private directory to opt into encrypted disk caching across sessions.
    /// Replace the cache and validate its path. O(path length) time and space plus adapter
    /// identity work. A full index falls back to repository reads.
    pub fn configure_protection_cache(&mut self, bytes: usize, path: Option<&Path>) -> Result<()> {
        let local = if let Some(path) = path {
            disk::dir(path)?;
            let root = path.canonicalize()?;
            if self
                .store
                .local_root()
                .is_some_and(|p| root.starts_with(p) || p.starts_with(&root))
            {
                return Err(invalid("cache overlaps repository"));
            }
            Some(Local {
                root,
                location: self.store.location()?,
            })
        } else {
            None
        };
        self.parity_cache = Cache::new(bytes, local);
        Ok(())
    }
    /// Copy current cache counters without reading or verifying storage. O(1).
    pub fn protection_cache_stats(&self) -> ProtectionCacheStats {
        let cache = &self.parity_cache;
        ProtectionCacheStats {
            index_bytes: cache.index.rows.capacity() * size_of::<Row>(),
            ..cache.stats
        }
    }
}
