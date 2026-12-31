//! Full checks start with an empty, operation-local ciphertext cache.
use crate::audit::decision::{self, Completion};
use crate::{
    crypto::hash,
    index::{BLOCKS, Roots, Tree, VERSIONS},
    record::{array, decode},
    repository::required,
    *,
};
use std::sync::Mutex;

// Strict verification forwards plain reads only. Internal repair hooks
// retain their default error behavior, even for a custom store.
struct Originals<'a, S>(&'a S);
impl<S: ReadStore> ReadStore for Originals<'_, S> {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(name)
    }
    fn range(&self, name: &str, offset: usize, length: usize) -> Result<Vec<u8>> {
        self.0.range(name, offset, length)
    }
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn local_root(&self) -> Option<&std::path::Path> {
        self.0.local_root()
    }
}

#[derive(Debug)]
pub(crate) struct Scan {
    pub snapshots: u64,
    pub versions: u64,
    pub blocks: u64,
    pub bytes: u64,
    packs: u64,
    location: Id,
}

/// Evidence of a completed strict verification at a particular location and journal position.
#[derive(Debug)]
pub struct VerificationReceipt {
    snapshot: Snapshot,
    scan: Scan,
    _permit: decision::Permit,
}
impl VerificationReceipt {
    /// Number of complete user backups, excluding technical publications.
    /// O(1) saved counter lookup, no rescan.
    pub fn snapshots(&self) -> u64 {
        self.scan.snapshots
    }
    /// Copy the exact journal position covered by this successful verification. O(1), no refresh.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot
    }
    /// Return the checked storage identity in O(1). The receipt does not cover a different copy.
    pub fn location(&self) -> Id {
        self.scan.location
    }
    /// Read the number of fully verified versions in O(1) from the receipt.
    pub fn versions(&self) -> u64 {
        self.scan.versions
    }
    /// Copy the verified logical byte count, including repeated content, in O(1).
    pub fn logical_bytes(&self) -> u64 {
        self.scan.bytes
    }
    /// Return the stored count of verified pack visits in O(1), without listing storage.
    pub fn packs(&self) -> u64 {
        self.scan.packs
    }
    /// Read the count of checked block index entries in O(1). Repeated file references do not
    /// increase this count.
    pub fn blocks(&self) -> u64 {
        self.scan.blocks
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
pub(crate) struct Fresh<'a, S> {
    store: &'a S,
    cache: Mutex<CipherCache>,
    pages: Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
}
impl<S: ReadStore> Fresh<'_, S> {
    pub(crate) fn new(store: &S) -> Fresh<'_, S> {
        Fresh {
            store,
            cache: Mutex::default(),
            pages: Mutex::default(),
        }
    }
    fn cache(&self) -> Result<std::sync::MutexGuard<'_, CipherCache>> {
        self.cache.lock().map_err(|_| invalid("cache poisoned"))
    }
    fn insert(&self, name: String, bytes: Vec<u8>) -> Result<()> {
        let mut cache = self.cache()?;
        cache.packs.retain(|(k, _)| k != &name);
        if cache.packs.len() >= 4 {
            cache.packs.remove(0);
        }
        cache.packs.push((name, bytes));
        Ok(())
    }
    pub(crate) fn prefetch_manifest(&self, reference: &[u8]) -> Result<()> {
        let name = pack::name(&pack::Reference::parse(reference)?.id);
        if self.cache()?.lookup(&name).is_none() {
            let data = required(self.store, &name)?;
            self.insert(name, data)?;
        }
        Ok(())
    }
    fn check(&self, (id, digest, size): (Id, Id, usize)) -> Result<()> {
        let name = pack::name(&id);
        let mut bytes = required(self.store, &name)?;
        if bytes.len() != size || hash(&bytes, None)? != digest {
            bytes = self.store.repair_object(
                crate::audit::Repair,
                &name,
                invalid("physical pack mismatch"),
            )?;
            if bytes.len() != size || hash(&bytes, None)? != digest {
                return Err(invalid("recovered pack mismatch"));
            }
        }
        self.insert(name, bytes)
    }
}
impl<S: ReadStore> ReadStore for Fresh<'_, S> {
    fn local_root(&self) -> Option<&std::path::Path> {
        self.store.local_root()
    }
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        if !key.starts_with('o') {
            return self.store.get(key);
        }
        let pages = || {
            self.pages
                .lock()
                .map_err(|_| invalid("page cache poisoned"))
        };
        if let Some(data) = pages()?.get(key) {
            return Ok(Some(data.clone()));
        }
        let result = self.store.get(key)?;
        if let Some(data) = &result
            && data.len() <= 65536
        {
            let mut cache = pages()?;
            if cache.len() >= 128 {
                cache.clear()
            }
            cache.insert(key.to_owned(), data.clone());
        }
        Ok(result)
    }
    // A repaired pack can leave the four-pack window before the
    // manifest pass. Only the internal healing adapter can replace it.
    // The segment reader then checks its digest and AEAD binding again.
    fn repair_range(
        &self,
        name: &str,
        start: usize,
        len: usize,
        error: io::Error,
    ) -> Result<Vec<u8>> {
        let end = start
            .checked_add(len)
            .filter(|n| *n <= MAX_OBJECT)
            .ok_or_else(|| invalid("invalid extent"))?;
        let data = self
            .store
            .repair_object(crate::audit::Repair, name, error)?;
        let part = data
            .get(start..end)
            .ok_or_else(|| invalid("truncated replacement"))?
            .to_vec();
        self.insert(name.to_owned(), data)?;
        Ok(part)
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
            let result = slice(data);
            drop(cache);
            return result.or_else(|e| self.repair_range(name, start, len, e));
        }
        let promote = cache.promote(name);
        drop(cache);
        if !promote {
            return self.store.range(name, start, len);
        }
        let data = required(self.store, name)?;
        let part = match slice(&data) {
            Ok(bytes) => bytes,
            Err(e) => return self.repair_range(name, start, len, e),
        };
        self.insert(name.to_owned(), data)?;
        Ok(part)
    }
}

// Manifest IDs are uniformly distributed. Sorting by physical pack and
// offset prevents a whole-pack reload per version above the cache capacity.
pub(crate) fn ordered_versions(
    store: &impl ReadStore,
    tree: &Tree,
    mut visit: impl FnMut(Id, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut order = browse::AuditSort::new(store.local_root());
    tree.scan(store, None, |id, part| {
        let p = pack::Reference::parse(part)?;
        order.push([p.id.as_slice(), &part[64..72], &id, part].concat())?;
        Ok(true)
    })?;
    order.finish(|row| visit(array(&row[40..72])?, &row[72..]))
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
    /// visited) plus index probes and O(n log(n+1)) comparisons for n version and catalog rows.
    /// Keep bounded proof and pack caches. Large sorts use encrypted temporary files.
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
    /// Walk original history and verify every version. O(bytes visited) plus index probes and
    /// O(n log(n+1)) comparisons for n version and catalog rows. Use bounded pack and proof
    /// caches, including an overflow cache, and encrypted runs for large sorts.
    pub fn verify_with_progress(
        &self,
        limit: u64,
        report: impl FnMut(VerificationProgress) -> Result<()>,
    ) -> Result<VerificationReceipt> {
        self.verify_bounded(limit, 1 << 20, report)
    }

    pub(crate) fn verify_bounded(
        &self,
        limit: u64,
        proofs_limit: usize,
        report: impl FnMut(VerificationProgress) -> Result<()>,
    ) -> Result<VerificationReceipt> {
        let view = self.on_store(Originals(&self.store))?;
        let (scan, completion) = view.scan(limit, proofs_limit, true, report)?;
        let Completion::Strict(permit) = completion else {
            return Err(invalid("strict verification incomplete"));
        };
        Ok(VerificationReceipt {
            snapshot: self.head,
            scan,
            _permit: permit,
        })
    }

    pub(crate) fn audit_scan(
        &self,
        limit: u64,
        report: impl FnMut(VerificationProgress) -> Result<()>,
    ) -> Result<Scan> {
        let (scan, completion) = self.scan(limit, 1 << 20, false, report)?;
        if !matches!(completion, Completion::Counts) {
            return Err(invalid("audit traversal incomplete"));
        }
        Ok(scan)
    }

    fn scan(
        &self,
        limit: u64,
        proofs_limit: usize,
        strict: bool,
        mut report: impl FnMut(VerificationProgress) -> Result<()>,
    ) -> Result<(Scan, Completion)> {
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
        let fresh = Fresh::new(&self.store);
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
            if !delivery.is_empty() {
                let name = access::mailbox(delivery)?;
                if required(&self.store, &name)? != delivery
                    && self.store.repair_object(
                        crate::audit::Repair,
                        &name,
                        invalid("damaged grant"),
                    )? != delivery
                {
                    return Err(invalid("unexpected grant"));
                }
            }
            for (index, t) in indexes.iter().zip(roots.0) {
                for change in t.changes {
                    index.visit_pages(&fresh, change, &mut |_, _| {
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
        let fresh = &fresh;
        let mut catalog = browse::CatalogProof::read(
            fresh,
            &indexes[crate::index::CATALOG],
            self.head.sequence,
            || {
                if add(&mut p.index_rows, 1)?.is_multiple_of(limit) {
                    report(p)?;
                }
                Ok(())
            },
        )?;
        for table in [access::RIGHTS, resume::OPS] {
            indexes[table].scan(fresh, None, |_, entry| {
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

        let mut proofs = Vec::new();
        let mut count = 0u64;
        indexes[BLOCKS].scan(fresh, None, |id, r| {
            pack::Reference::parse(r)?;
            if proofs.len() < proofs_limit {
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

        // Exact overflow proofs cut repeated lookups for hot blocks beyond the
        // sorted prefix. Eviction only costs work in the remaining-block pass.
        let mut hot = std::collections::BTreeMap::new();
        ordered_versions(fresh, &indexes[VERSIONS], |id, r| {
            fresh.prefetch_manifest(r)?;
            let info = file::restore(
                fresh,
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
                        Err(_) if count > proofs_limit as u64 => {
                            let digest = hash(part, None)?;
                            if let Some(expected) = hot.get(&k) {
                                if *expected != digest {
                                    return Err(invalid("unindexed block"));
                                }
                            } else {
                                if indexes[BLOCKS]
                                    .get(fresh, &k)?
                                    .as_deref()
                                    .map(Vec::as_slice)
                                    != Some(part)
                                {
                                    return Err(invalid("unindexed block"));
                                }
                                if hot.len() == 16384 {
                                    hot.clear();
                                }
                                hot.insert(k, digest);
                            }
                        }
                        _ => return Err(invalid("unindexed block")),
                    }
                    let prior = p.logical_bytes >> 26;
                    if add(&mut p.logical_bytes, data.len() as u64)? >> 26 != prior {
                        report(p)?;
                    }
                    Ok(())
                },
            )?;
            if let Some(e) = info.entry {
                catalog.manifest(&e)?;
            }
            if add(&mut p.versions, 1)?.is_multiple_of(limit) {
                report(p)?;
            }
            Ok(())
        })?;
        let snapshots = catalog.finish(self.store.local_root(), self.head.sequence)?;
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
            indexes[BLOCKS].scan(fresh, after, |id, r| {
                let i = row as usize;
                add(&mut row, 1)?;
                if i >= proofs.len() && hot.get(&id) == Some(&hash(r, None)?) {
                    add(&mut p.blocks, 1)?;
                } else if i >= proofs.len() || seen[i / 64] & (1 << (i % 64)) == 0 {
                    let data = file::chunk(fresh, &self.head.repository, r, None)?;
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
        let completion = decision::finish_scan(
            strict,
            self.store.location()? == location,
            p.publications,
            self.head.sequence,
            p.blocks,
            count,
        );
        if matches!(completion, Completion::Invalid) {
            return Err(invalid("storage identity changed or incomplete scan"));
        }
        Ok((
            Scan {
                snapshots,
                location,
                versions: p.versions,
                bytes: p.logical_bytes,
                packs: p.packs,
                blocks: p.blocks,
            },
            completion,
        ))
    }
}
