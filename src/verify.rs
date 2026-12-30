//! Full checks start with an empty, operation-local ciphertext cache.
use crate::{
    crypto::hash,
    index::{BLOCKS, Roots, Tree, VERSIONS},
    record::{array, decode},
    repository::required,
    *,
};
use std::sync::Mutex;
/// Evidence of a completed strict verification at a particular location and journal position.
#[derive(Debug)]
pub struct VerificationReceipt {
    snapshot: Snapshot,
    snapshots: u64,
    location: Id,
    versions: u64,
    bytes: u64,
    packs: u64,
    blocks: u64,
}
impl VerificationReceipt {
    /// Number of complete user backups, excluding technical publications.
    /// O(1) saved counter lookup, no rescan.
    pub fn snapshots(&self) -> u64 {
        self.snapshots
    }
    /// Copy the exact journal position covered by this successful verification. O(1), no refresh.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot
    }
    /// Return the checked storage identity in O(1). The receipt does not cover a different copy.
    pub fn location(&self) -> Id {
        self.location
    }
    /// Read the number of fully verified versions in O(1) from the receipt.
    pub fn versions(&self) -> u64 {
        self.versions
    }
    /// Copy the verified logical byte count, including repeated content, in O(1).
    pub fn logical_bytes(&self) -> u64 {
        self.bytes
    }
    /// Return the stored count of verified pack visits in O(1), without listing storage.
    pub fn packs(&self) -> u64 {
        self.packs
    }
    /// Read the count of checked block index entries in O(1). Repeated file references do not
    /// increase this count.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }
}
#[derive(Default)]
struct CipherCache {
    packs: Vec<(String, Vec<u8>)>,
    last_miss: String,
    streak: u8,
}
impl CipherCache {
    fn lookup(&mut self, name: &str) -> Option<&[u8]> {
        // Keep a shared pack resident while the scan moves between manifest packs.
        let i = self.packs.iter().rposition(|(key, _)| key == name)?;
        self.packs[i..].rotate_left(1);
        self.packs.last().map(|(_, data)| data.as_slice())
    }
    fn promote(&mut self, name: &str) -> bool {
        // Isolated shared blocks cost one range. Repeated misses on the
        // same pack justify fetching it once for subsequent versions.
        if self.last_miss != name {
            name.clone_into(&mut self.last_miss);
            self.streak = 0;
        }
        self.streak += 1;
        if self.streak < 8 {
            return false;
        }
        self.streak = 0;
        true
    }
}
struct Fresh<'a, S> {
    store: &'a S,
    cache: Mutex<CipherCache>,
}
impl<S: ReadStore> Fresh<'_, S> {
    fn cache(&self) -> Result<std::sync::MutexGuard<'_, CipherCache>> {
        self.cache.lock().map_err(|_| invalid("cache poisoned"))
    }
    fn insert(&self, name: String, bytes: Vec<u8>) -> Result<()> {
        let mut cache = self.cache()?;
        if cache.packs.len() >= 4 {
            cache.packs.remove(0);
        }
        cache.packs.push((name, bytes));
        Ok(())
    }
    fn prefetch_manifest(&self, reference: &[u8]) -> Result<()> {
        let name = pack::name(&pack::Reference::parse(reference)?.id);
        if self.cache()?.lookup(&name).is_none() {
            let data = required(self.store, &name)?;
            self.insert(name, data)?;
        }
        Ok(())
    }
    fn check(&self, (id, digest, size): (Id, Id, usize)) -> Result<()> {
        let name = pack::name(&id);
        let bytes = required(self.store, &name)?;
        if bytes.len() != size || hash(&bytes, None)? != digest {
            return Err(invalid("physical pack mismatch"));
        }
        self.insert(name, bytes)
    }
}
impl<S: ReadStore> ReadStore for Fresh<'_, S> {
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.store.get(key)
    }
    fn range(&self, name: &str, start: usize, len: usize) -> Result<Vec<u8>> {
        let end = start
            .checked_add(len)
            .filter(|n| *n <= MAX_OBJECT)
            .ok_or_else(|| invalid("invalid extent"))?;
        let slice = |data: &[u8]| {
            data.get(start..end)
                .map(Vec::from)
                .ok_or_else(|| invalid("truncated pack"))
        };
        let mut cache = self.cache()?;
        if let Some(data) = cache.lookup(name) {
            return slice(data);
        }
        let promote = cache.promote(name);
        drop(cache);
        if !promote {
            return self.store.range(name, start, len);
        }
        let data = required(self.store, name)?;
        let part = slice(&data)?;
        self.insert(name.to_owned(), data)?;
        Ok(part)
    }
}

/// The current stage of a strict verification pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerificationPhase {
    History,
    Indexes,
    Versions,
    RemainingBlocks,
}
/// Cumulative completed work. Only a returned receipt certifies the snapshot.
#[derive(Clone, Copy, Debug)]
pub struct VerificationProgress {
    pub phase: VerificationPhase,
    pub publications: u64,
    pub journal_rows: u64,
    pub packs: u64,
    pub stored_bytes: u64,
    pub index_rows: u64,
    pub blocks: u64,
    pub versions: u64,
    pub logical_bytes: u64,
}

fn add(n: &mut u64, amount: u64) -> Result<u64> {
    *n = n
        .checked_add(amount)
        .ok_or_else(|| invalid("verification count overflow"))?;
    Ok(*n)
}
impl<S: ReadStore> Repository<S> {
    /// Only the returned receipt attests completion. Progress can stop at any point.
    /// Check original packs, history, grants, indexes and full versions without repair. O(bytes
    /// visited) plus index probes. Keep bounded proof and pack caches, pending headers and
    /// current names.
    pub fn verify_all(
        &self,
        limit: u64,
        mut progress: impl FnMut(u64) -> Result<()>,
    ) -> Result<VerificationReceipt> {
        let mut last = 0;
        self.verify_with_progress(limit, |p| {
            if (p.phase == VerificationPhase::RemainingBlocks
                || (p.phase == VerificationPhase::Versions && p.versions.is_multiple_of(limit)))
                && p.versions > last
            {
                progress(p.versions)?;
                last = p.versions;
            }
            Ok(())
        })
    }

    /// The first notification precedes the journal scan. Return an error from
    /// any callback to stop. No existing read session participates.
    /// Walk original history and verify every version. O(bytes visited) plus index probes. Retain
    /// up to 2^20 block proofs, four cached packs, pending headers and current names.
    pub fn verify_with_progress(
        &self,
        limit: u64,
        mut report: impl FnMut(VerificationProgress) -> Result<()>,
    ) -> Result<VerificationReceipt> {
        if limit == 0 {
            return Err(invalid("empty verification batch"));
        }
        let location = self.store.location()?;
        let mut p = VerificationProgress {
            phase: VerificationPhase::History,
            publications: 0,
            journal_rows: 0,
            packs: 0,
            stored_bytes: 0,
            index_rows: 0,
            blocks: 0,
            versions: 0,
            logical_bytes: 0,
        };
        report(p)?;
        let fresh = Fresh {
            store: &self.store,
            cache: Mutex::default(),
        };
        let mut stripe = Vec::new();
        let check = |jobs: &mut Vec<(Id, Id, usize)>, p: &mut VerificationProgress| -> Result<()> {
            let count = jobs.len();
            let bytes = jobs.iter().map(|j| j.2).sum::<usize>();
            if count < 2 || bytes < 262144 {
                for job in jobs.drain(..) {
                    fresh.check(job)?;
                }
            } else {
                file::parallel::ordered(jobs.drain(..), |job| fresh.check(job))?;
            }
            add(&mut p.packs, count as u64)?;
            add(&mut p.stored_bytes, bytes as u64)?;
            Ok(())
        };
        let indexes = Tree::all(&self.owner, Roots::parse(&self.state)?)?;
        self.history_from(self.head, |_, root| {
            let roots = root.indexes;
            let delivery = root.delivery.as_slice();
            if !delivery.is_empty()
                && required(&self.store, &access::mailbox(delivery)?)? != delivery
            {
                return Err(invalid("damaged grant"));
            }
            for (index, t) in indexes.iter().zip(roots.0) {
                for change in t.changes {
                    index.visit_pages(&self.store, change, &mut |_, _| {
                        if add(&mut p.journal_rows, 1)?.is_multiple_of(limit.min(4096)) {
                            report(p)?;
                        }
                        Ok(())
                    })?;
                }
            }
            recovery::inventory(&self.store, roots.1, |id, digest, size| {
                stripe.push((id, digest, size));
                if stripe.len() == 4 {
                    check(&mut stripe, &mut p)?;
                    report(p)?;
                }
                Ok(())
            })?;
            if add(&mut p.publications, 1)?.is_multiple_of(limit) {
                report(p)?;
            }
            Ok(true)
        })?;
        check(&mut stripe, &mut p)?;
        p.phase = VerificationPhase::Indexes;
        report(p)?;
        let (snapshots, catalog_entries) =
            self.verify_catalog(&indexes[crate::index::CATALOG], || {
                if add(&mut p.index_rows, 1)?.is_multiple_of(limit) {
                    report(p)?;
                }
                Ok(())
            })?;
        for table in [access::RIGHTS, resume::OPS] {
            indexes[table].scan(&self.store, None, |_, entry| {
                if table == resume::OPS {
                    let [op, value] = decode(entry, 30)?;
                    let _: Id = array(op)?;
                    let _: Id = array(value)?;
                } else if entry != [1] && (entry.len() != 8 || entry == [0; 8]) {
                    return Err(invalid("invalid permission record"));
                }
                if add(&mut p.index_rows, 1)?.is_multiple_of(limit) {
                    report(p)?;
                }
                Ok(true)
            })?;
        }
        // Sorted exact identities and encrypted-reference digests, capped at
        // 64 MiB plus one coverage bit per row. No probabilistic acceptance.
        const PROOFS: usize = 1 << 20;
        let mut proofs = Vec::new();
        let mut count = 0u64;
        indexes[BLOCKS].scan(&self.store, None, |id, r| {
            pack::Reference::parse(r)?;
            if proofs.len() < PROOFS {
                proofs.push((id, hash(r, None)?));
            }
            add(&mut count, 1)?;
            if add(&mut p.index_rows, 1)?.is_multiple_of(limit) {
                report(p)?;
            }
            Ok(true)
        })?;
        let mut seen = vec![0u64; proofs.len().div_ceil(64)];
        let key = self.owner.derive(b"DEDUP001")?;
        p.phase = VerificationPhase::Versions;
        report(p)?;
        let mut linked = 0u64;
        indexes[VERSIONS].scan(&self.store, None, |id, r| {
            fresh.prefetch_manifest(r)?;
            let info = file::restore(
                &fresh,
                &self.head.repository,
                id,
                r,
                io::sink(),
                Parallelism::default(),
                |part, data| {
                    let k = hash(data, Some(key.as_ref()))?;
                    match proofs.binary_search_by_key(&k, |row| row.0) {
                        Ok(i) if proofs[i].1 == hash(part, None)? => {
                            let mask = 1u64 << (i % 64);
                            if seen[i / 64] & mask == 0 {
                                seen[i / 64] |= mask;
                                add(&mut p.blocks, 1)?;
                            }
                        }
                        Err(_)
                            if count > PROOFS as u64
                                && indexes[BLOCKS]
                                    .get(&self.store, &k)?
                                    .as_deref()
                                    .map(Vec::as_slice)
                                    == Some(part) => {}
                        _ => return Err(invalid("unindexed block")),
                    }
                    let prior = p.logical_bytes >> 26;
                    if add(&mut p.logical_bytes, data.len() as u64)? >> 26 != prior {
                        report(p)?;
                    }
                    Ok(())
                },
            )?;
            if info.entry.is_some() {
                add(&mut linked, 1)?;
            }
            if add(&mut p.versions, 1)?.is_multiple_of(limit) {
                report(p)?;
            }
            Ok(true)
        })?;
        if !p.versions.is_multiple_of(limit) {
            report(p)?;
        }
        // Unreferenced rows and the paged tail still require independent
        // plaintext verification. Scan only if the coverage is incomplete.
        p.phase = VerificationPhase::RemainingBlocks;
        report(p)?;
        if p.blocks < count {
            let (after, mut row) = if p.blocks == proofs.len() as u64 {
                (proofs.last().map(|r| r.0), p.blocks)
            } else {
                (None, 0)
            };
            indexes[BLOCKS].scan(&self.store, after, |id, r| {
                let i = row as usize;
                add(&mut row, 1)?;
                if i >= proofs.len() || seen[i / 64] & (1 << (i % 64)) == 0 {
                    let data = file::chunk(&fresh, &self.head.repository, r, None)?;
                    if hash(&data, Some(key.as_ref()))? != id {
                        return Err(invalid("incorrect block index"));
                    }
                    if add(&mut p.blocks, 1)?.is_multiple_of(limit) {
                        report(p)?;
                    }
                }
                Ok(true)
            })?;
            if row != count || p.blocks != count {
                return Err(invalid("incomplete block verification"));
            }
            report(p)?;
        }
        if linked != catalog_entries {
            return Err(invalid("unlisted snapshot entries"));
        }
        if self.store.location()? != location {
            return Err(invalid("storage identity changed"));
        }
        Ok(VerificationReceipt {
            snapshot: self.head,
            snapshots,
            location,
            versions: p.versions,
            bytes: p.logical_bytes,
            packs: p.packs,
            blocks: p.blocks,
        })
    }
}
