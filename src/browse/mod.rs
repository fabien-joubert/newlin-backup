//! Optional navigation over immutable V3 snapshots. Only the publisher can
//! certify a complete ordered projection. Restore still uses the V3 authorities.
//!
//! `ReadSession` pins one owner snapshot or one reader grant. Its default 64 MiB cache budget covers reusable page and content payloads. Allocator overhead, pinned capabilities, open handles, codec state and in-flight work are additional. Set `cache_bytes` to zero to disable optional caching. Concurrent requests for the same segment in a caching session can share the load. Errors are retried on the next independent request. Sessions are independent and do not write plaintext to disk.
//!
//! `VirtualFile` supports metadata, length, positional reads, `Read` and `Seek`. Direct reads outside a session retain no content cache. A 4 KiB read can still fetch and authenticate a full chunk. Reuse an explicit session for repeated access. Use `VirtualFile::verify_all` or a complete restore to check the entire file. Implement `Namespace` to expose a read-only tree through `session.filesystem(...)`. The caller supplies scoped directory names and native name policies. The library does not install a driver or mount a system volume.
pub use crate::catalog::{EntryKind, SnapshotEntry, SnapshotKind};
pub use crate::namespace::{Namespace, Node, VirtualFs};
pub use crate::session::{ReadOptions, ReadSession};
pub use crate::virtual_file::VirtualFile;
use crate::{
    index::{CATALOG, Tree},
    record::{array, decode, encode},
    *,
};
use std::path::Path;
mod pages;
mod proof;
mod sort;
pub(crate) use proof::CatalogProof;
pub(crate) use sort::AuditSort;
mod view;
pub use view::{BrowsePage, BrowsePosition, BrowseReport, PathLookup, SnapshotView};

/// Resource and verification choices for one view or index build.
#[derive(Clone, Copy, Debug)]
pub struct BrowseOptions {
    /// Budget for buffered sort records. At least 16 KiB. I/O buffers, pages
    /// and the independent V3 session cache have separate fixed limits.
    pub sort_bytes: usize,
    /// Allow encrypted temporary runs outside the repository. Disable to rescan.
    pub temporary: bool,
    /// Check V3 membership and the manifest of every listed entry.
    pub verify_manifests: bool,
    /// V3 lookup and payload cache used during a scan.
    pub read: ReadOptions,
}
impl Default for BrowseOptions {
    /// Select a 16 MiB sort batch and authenticated index reads in O(1).
    /// Temporary files are permitted. Manifest checks on restore are unconditional.
    fn default() -> Self {
        Self {
            sort_bytes: 16 << 20,
            temporary: true,
            verify_manifests: false,
            read: ReadOptions::default(),
        }
    }
}
impl BrowseOptions {
    fn check(self) -> Result<()> {
        if self.sort_bytes < 16384 {
            return Err(invalid("navigation sort budget below 16 KiB"));
        }
        Ok(())
    }
}
/// Work counters for one completed sort, excluding storage caches and fixed buffers.
#[derive(Debug, Clone, Copy, Default)]
pub struct SortStats {
    /// Largest accounted batch after admission.
    pub peak_batch_bytes: usize,
    /// Cumulative encrypted scratch bytes written, including intermediate merges.
    pub spill_bytes: u64,
    /// Number of source scans. Zero for an index built directly from the writer.
    pub scans: u64,
}
/// Outcome of an optional navigation index attempt, separate from data and parity.
#[derive(Debug, Clone, Copy)]
pub struct IndexAttempt {
    pub snapshot: SnapshotId,
    pub result: std::result::Result<SortStats, io::ErrorKind>,
}

pub(crate) struct Row {
    pub(crate) rank: u64,
    pub(crate) entry: SnapshotEntry,
}
fn key(parent: &str, child: &str) -> Vec<u8> {
    [parent.as_bytes(), b"\0", child.as_bytes()].concat()
}
fn tree_key(path: &str) -> Vec<u8> {
    let (parent, child) = path.rsplit_once('/').unwrap_or(("", path));
    key(parent, child)
}
fn entry_key(e: &SnapshotEntry) -> Vec<u8> {
    if e.kind == EntryKind::Stream {
        key("", &e.name)
    } else {
        tree_key(&e.name)
    }
}
pub(crate) fn encode_entry(rank: u64, e: &SnapshotEntry) -> Result<Vec<u8>> {
    Ok(encode(
        1001,
        &[
            &rank.to_be_bytes(),
            &e.version,
            &e.size.to_be_bytes(),
            &catalog::descriptor(e.kind, &e.name, e.modified)?,
        ],
    ))
}
pub(crate) fn decode_entry(id: SnapshotId, raw: &[u8]) -> Result<Row> {
    let [rank, version, size, descriptor] = decode(raw, 1001)?;
    let entry = SnapshotEntry::decode(
        &encode(40, &[&id.0, descriptor]),
        array(version)?,
        u64::from_be_bytes(array(size)?),
    )?
    .ok_or_else(|| invalid("missing navigation entry"))?;
    Ok(Row {
        rank: u64::from_be_bytes(array(rank)?),
        entry,
    })
}
fn membership(info: SnapshotInfo, e: &SnapshotEntry) -> Result<()> {
    if e.snapshot != info.id
        || (e.kind == EntryKind::Stream) != (info.kind == SnapshotKind::Streams)
    {
        return Err(invalid("wrong navigation membership"));
    }
    Ok(())
}
fn scan_owner<S: ReadStore>(
    repo: &Repository<S>,
    info: SnapshotInfo,
    options: BrowseOptions,
    add: &mut dyn FnMut(u64, &SnapshotEntry) -> Result<()>,
) -> Result<()> {
    scan_manifests(repo, info, options, &mut |rank, e, _| add(rank, e), |_| {
        Ok(())
    })
}
fn scan_manifests<S: ReadStore>(
    repo: &Repository<S>,
    info: SnapshotInfo,
    options: BrowseOptions,
    add: &mut dyn FnMut(u64, &SnapshotEntry, Digest) -> Result<()>,
    mut visit: impl FnMut(file::Manifest) -> Result<()>,
) -> Result<()> {
    let seq = info.id.sequence();
    let session = repo.read_session(options.read)?;
    let mut rank = 0u64;
    Tree::new(repo, CATALOG)?.scan(&repo.store, Some(catalog::row(seq, 0)), |k, v| {
        if k[..8] != seq.to_be_bytes() {
            return Ok(false);
        }
        rank = rank
            .checked_add(1)
            .ok_or_else(|| invalid("catalog rank overflow"))?;
        if rank > info.entries || k != catalog::row(seq, rank) {
            return Err(invalid("catalog rank gap"));
        }
        let file = session.open_file(array(v)?)?.into_manifest();
        let e = file
            .info
            .entry
            .as_ref()
            .ok_or_else(|| invalid("missing membership"))?;
        membership(info, e)?;
        add(rank, e, file.digest)?;
        visit(file)?;
        Ok(true)
    })?;
    if rank != info.entries {
        return Err(invalid("incomplete catalog"));
    }
    Ok(())
}
// Use the same validated, bounded external ordering as an unindexed browse.
// Never invoke the automatic recovery path on a strict verification.
pub(crate) fn checked_entries<S: ReadStore>(
    repo: &Repository<S>,
    info: SnapshotInfo,
    options: BrowseOptions,
    visit: impl FnMut(file::Manifest) -> Result<()>,
) -> Result<()> {
    options.check()?;
    let mut names = sort::Sorter::new(options, repo.store.local_root());
    scan_manifests(
        repo,
        info,
        options,
        &mut |rank, e, _| names.add(rank, e),
        visit,
    )?;
    sort::ordered(
        names,
        true,
        info.id,
        false,
        |_| Err(io::Error::other("temporary audit sort unavailable")),
        |_| Ok(true),
    )?;
    Ok(())
}

pub(crate) fn check_navigation<S: ReadStore>(
    repo: &Repository<S>,
    info: SnapshotInfo,
    verify: bool,
) -> Result<u64> {
    let publication = origin(repo, info.id)?;
    let index = pages::Binding::new(&repo.owner, info, publication)?
        .load(&repo.store, 1 << 20)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "navigation index not installed"))?;
    let table = Tree::new(repo, CATALOG)?;
    let session = repo.read_session(ReadOptions::default())?;
    index.search(&repo.store, &[], None, |row| {
        membership(info, &row.entry)?;
        if verify {
            view::check_rank(repo, &table, &row)?;
            view::check_entry(session.open_file(row.entry.version)?.metadata(), &row.entry)?;
        }
        Ok(true)
    })?;
    Ok(info.entries)
}

fn origin<S: ReadStore>(repo: &Repository<S>, id: SnapshotId) -> Result<Snapshot> {
    if repo.head.sequence == id.sequence() {
        return Ok(repo.head);
    }
    repo.publication_at(id.sequence())?
        .map(|(head, _)| head)
        .ok_or_else(|| invalid("missing publication"))
}

pub(crate) struct Capture(Result<sort::Sorter>);
impl Capture {
    pub(crate) fn new<S: WriteStore>(writer: &RepositoryWriter<S>) -> Self {
        Self(Ok(sort::Sorter::new(
            writer.navigation,
            writer.store.local_root(),
        )))
    }
    pub(crate) fn add(&mut self, rank: u64, e: SnapshotEntry) {
        if let Ok(sorter) = &mut self.0
            && let Err(error) = sorter.add(rank, &e)
        {
            // Never abort the authoritative commit because scratch is unavailable.
            self.0 = Err(error);
        }
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Set the sort budget and temporary-file policy for future backups. O(1).
    /// A rejected budget leaves the previous setting in force.
    pub fn set_index_options(&mut self, options: BrowseOptions) -> Result<()> {
        options.check()?;
        self.navigation = options;
        Ok(())
    }
    /// Return the most recent attempt in O(1). A new backup clears this state.
    /// An error here does not invalidate a committed backup.
    pub fn last_index_attempt(&self) -> Option<IndexAttempt> {
        self.index_attempt
    }
    pub(crate) fn after_backup(&mut self, info: SnapshotInfo, capture: Option<Capture>) {
        let result = (|| {
            let publication = self.read_recovering(|repo| origin(repo, info.id))?;
            let mut options = self.navigation;
            let source = match capture.map(|c| c.0).transpose() {
                Ok(sorter) => sorter,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => return Err(e),
                Err(_) => {
                    // Reread only committed V3 data if scratch space ran out.
                    options.temporary = false;
                    None
                }
            };
            pages::build(self, info, publication, options, source)
        })();
        self.index_attempt = Some(IndexAttempt {
            snapshot: info.id,
            result: result.map_err(|e: io::Error| e.kind()),
        });
    }
    /// Build or repair an optional signed index without a new V3 publication.
    /// Validate existing pages first. A rebuild sorts n manifests in O(n log(n+1))
    /// comparisons with bounded batches. Without scratch, expect repeated scans.
    pub fn build_path_index(
        &mut self,
        id: SnapshotId,
        options: BrowseOptions,
    ) -> Result<SortStats> {
        let result = (|| {
            options.check()?;
            self.ready()?;
            let (info, publication) =
                self.read_recovering(|repo| Ok((repo.snapshot_info_raw(id)?, origin(repo, id)?)))?;
            pages::build(self, info, publication, options, None)
        })();
        self.index_attempt = Some(IndexAttempt {
            snapshot: id,
            result: result.as_ref().copied().map_err(|e| e.kind()),
        });
        result
    }
}

pub(crate) use self::{decode_entry as restore_decode, encode_entry as restore_encode};
pub(crate) use sort::restore::{Catalog as RestoreCatalog, TreeRow};
