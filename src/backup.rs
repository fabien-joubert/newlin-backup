//! Both adapters feed one batch. The journal root publishes the versions,
//! their catalog and the optional retry result together.
//!
//! ## Lower-level operations
//!
//! `SnapshotId` selects a backup. The low-level `Snapshot` returned by `snapshot()` identifies an exact journal publication. `Repository::open_at` opens an explicitly selected position. Use these lower-level APIs for individual versions, sharing and optional replication.
//!
//! | Need | API and contract |
//! | --- | --- |
//! | New independent version | `add` or `add_with` consumes a stream to EOF. Use `Batch::add_checked` for a known length and BLAKE2b-256 digest. |
//! | Resume one stable seekable source | Save an `OperationId` and use `resume`. Reopen the writer after an uncertain publication. `completed(id.0)` checks the single-file outcome. A new `resume_attempt` number bypasses broken staging without changing the source binding. |
//! | Atomic group | `batch` commits all versions together. Keep returned handles provisional until it succeeds. `batch_once` binds ordered source descriptors and returns the same committed versions on retry. |
//! | Concurrent additions | `add_parallel` accepts per-input IDs, lengths, digests and metadata. Independent producers feed a single ordered coordinator. If an input fails, earlier commits remain valid. Retry with the same IDs. |
//! | Scoped rights | Persist an ID and use `grant_once`, `grant_delegable_once`, `accept_once` and `revoke_once`. Retrying an identical committed decision recovers its original outcome. |
//!
//! Each plain `add`, `batch` or convenience grant call expresses a new intent. Repeating one after a lost response can produce another version or decision. Use the ID-bearing forms where automatic retries are required. A durable intent cannot be reused with changed parameters, even after input failure. Uncommitted ciphertext may remain forever.
//!
//! `Compression::Raw` disables compression. `Compression::Zstd(level)` accepts −5 through −1 and 1 through 9. The default is 1. Lower levels favor speed. Metadata is opaque and limited to 32 KiB. An unexpected EOF on a stream with no independently known length is indistinguishable from normal completion.
pub use crate::codec::Compression;
pub use crate::crypto::Digest;
pub use crate::file::{Batch, ParallelInput, Parallelism, Stats};
pub use crate::filesystem::{
    BackupDiagnostics, BackupIssue, BackupIssueKind, NameProblem, SourceOperation, diagnose_tree,
};
pub use crate::resume::{OperationId, Source};
use crate::{
    crypto::failure,
    index::{CATALOG, Tree},
    record::{array, encode},
    *,
};
use libsodium_rs::crypto_generichash::State;
use std::{
    collections::BTreeSet,
    io::Read,
    path::Path,
    sync::atomic::AtomicBool,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

// Capture the source error before a chunker can translate it. Backend and
// observer failures must propagate immediately, even in diagnostic mode.
pub(crate) struct CheckedInput<R> {
    input: R,
    pub(crate) remaining: u64,
    pub(crate) issue: Option<BackupIssueKind>,
}
impl<R> CheckedInput<R> {
    pub(crate) fn new(input: R, remaining: u64) -> Self {
        Self {
            input,
            remaining,
            issue: None,
        }
    }
}
impl<R: Read> Read for CheckedInput<R> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let limit = crate::length::limit(self.remaining, buf.len());
        loop {
            match self.input.read(&mut buf[..limit]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.issue = Some(BackupIssueKind::Unreadable {
                        operation: SourceOperation::Read,
                        error: e.kind(),
                    });
                    return Err(e);
                }
                Ok(n) => {
                    let Some(remaining) = crate::length::advance(self.remaining, n) else {
                        self.issue = Some(BackupIssueKind::Changed);
                        return Err(invalid("source length changed during read"));
                    };
                    self.remaining = remaining;
                    return Ok(n);
                }
            }
        }
    }
}

/// An application stream need not implement Seek. Supply independent bounds
/// when an early EOF must be distinguished from a valid shorter stream.
pub struct Stream<'a> {
    pub name: &'a str,
    pub input: &'a mut dyn Read,
    pub metadata: &'a [u8],
    /// Exact length. A longer input is rejected on the first excess byte.
    pub size: Option<u64>,
    pub digest: Option<Digest>,
}
impl<'a> Stream<'a> {
    /// Borrow a named input without reading it. O(1). Length and digest checks are opt-in, so EOF
    /// alone can end the stream.
    pub fn new(name: &'a str, input: &'a mut dyn Read) -> Self {
        Self {
            name,
            input,
            metadata: &[],
            size: None,
            digest: None,
        }
    }
}
/// A directory or a collection of named streams for one snapshot.
pub enum BackupSource<'a, 'b> {
    Directory(&'a Path),
    Streams(&'a mut [Stream<'b>]),
}

impl<'a> From<&'a Path> for BackupSource<'a, 'a> {
    /// Borrow a directory path without traversing it. O(1), no filesystem validation yet.
    fn from(p: &'a Path) -> Self {
        Self::Directory(p)
    }
}
impl<'a> From<&'a std::path::PathBuf> for BackupSource<'a, 'a> {
    /// Borrow a path buffer as a directory source. O(1), no allocation or I/O.
    fn from(p: &'a std::path::PathBuf) -> Self {
        Self::Directory(p)
    }
}
impl<'a, 'b> From<&'a mut [Stream<'b>]> for BackupSource<'a, 'b> {
    /// Wrap a mutable stream slice in its existing order. O(1), no bytes consumed.
    fn from(streams: &'a mut [Stream<'b>]) -> Self {
        Self::Streams(streams)
    }
}
impl<'a, 'b, const N: usize> From<&'a mut [Stream<'b>; N]> for BackupSource<'a, 'b> {
    /// Borrow a fixed stream array as a slice without reordering. O(1), no bytes consumed.
    fn from(streams: &'a mut [Stream<'b>; N]) -> Self {
        Self::Streams(streams)
    }
}

/// Compression and optional retry identity for a single backup.
#[derive(Clone, Copy, Debug, Default)]
pub struct BackupOptions {
    pub compression: Compression,
    /// Save this before starting if you need to retry a lost publication response.
    pub operation: Option<OperationId>,
}

/// The published snapshot, its protection result and evidence about the preceding backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackupReceipt {
    pub snapshot: SnapshotInfo,
    /// A receipt for this operation only. None when parity was disabled.
    pub protection: Option<ProtectionReceipt>,
    /// Signed coverage of the previous backup if it requested parity. No physical scan.
    /// An error here is an inconclusive observation, not a failed new publication.
    pub previous: std::result::Result<Option<crate::ProtectionCoverage>, io::ErrorKind>,
}
impl std::ops::Deref for BackupReceipt {
    type Target = SnapshotInfo;
    /// Borrow this publication’s snapshot information directly in O(1). Protection status stays
    /// on the receipt.
    fn deref(&self) -> &SnapshotInfo {
        &self.snapshot
    }
}
/// Distinguishes a failed operation, uncertain publication and pending protection.
#[derive(Debug)]
pub enum BackupError {
    Failed(io::Error),
    /// Reopen before retrying with the same operation ID.
    PublicationUncertain {
        operation: Option<OperationId>,
        cause: io::Error,
    },
    /// The snapshot exists. Resume the request without reading the input.
    ProtectionIncomplete(Box<ProtectionError>),
}
impl BackupError {
    /// Borrow the underlying I/O error by matching the failure stage. O(1). Inspect the variant
    /// before retrying.
    pub fn cause(&self) -> &io::Error {
        match self {
            Self::Failed(e) | Self::PublicationUncertain { cause: e, .. } => e,
            Self::ProtectionIncomplete(e) => &e.cause,
        }
    }
}
impl std::fmt::Display for BackupError {
    /// Format the recorded failure stage or wrapped cause. O(1) dispatch plus the cause
    /// formatter, no storage reads.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(e) => e.fmt(f),
            Self::PublicationUncertain { .. } => {
                f.write_str("publication uncertain, reopen before retrying")
            }
            Self::ProtectionIncomplete(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for BackupError {
    /// Expose the saved I/O cause by reference in O(1). No retry is performed.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause())
    }
}
impl From<BackupError> for io::Error {
    /// Convert by matching the variant in O(1). Keeps a protection failure as an inner error but
    /// loses the operation ID for an uncertain publication.
    fn from(err: BackupError) -> Self {
        match err {
            BackupError::Failed(e) | BackupError::PublicationUncertain { cause: e, .. } => e,
            BackupError::ProtectionIncomplete(e) => io::Error::new(e.cause.kind(), *e),
        }
    }
}
pub(crate) struct Transaction<'a, 'b, S> {
    callback: &'a mut IntegrityCallback<'b>,
    batch: Option<Batch<'a, S>>,
    catalog: Tree,
    info: SnapshotInfo,
    fingerprint: State,
    capture: Option<browse::Capture>,
}

impl<S: WriteStore> Transaction<'_, '_, S> {
    pub(crate) fn add(
        &mut self,
        kind: EntryKind,
        modified: Option<SystemTime>,
        source: Stream<'_>,
    ) -> Result<()> {
        let Stream {
            name,
            input,
            metadata,
            size,
            digest,
        } = source;
        if metadata.len() > file::MAX_METADATA {
            return Err(invalid("metadata limit"));
        }
        let details = Zeroizing::new(catalog::descriptor(kind, name, modified)?);
        self.info.entries = self
            .info
            .entries
            .checked_add(1)
            .ok_or_else(|| invalid("too many entries"))?;
        // Bound streams before ingestion or identified replay can read ahead.
        // The filesystem scanner already wraps files to collect diagnostics.
        // Keep the independent final length check for every entry below.
        let mut checked;
        let input: &mut dyn Read = if let (EntryKind::Stream, Some(size)) = (kind, size) {
            checked = CheckedInput::new(input, size);
            &mut checked
        } else {
            input
        };
        let (actual, len) = if let Some(batch) = &mut self.batch {
            let context = Zeroizing::new(encode(40, &[&self.info.id.0, &details]));
            let (version, len, actual) =
                batch.ingest(input, metadata, &AtomicBool::new(false), &context)?;
            let key = catalog::row(self.info.id.sequence(), self.info.entries);
            self.catalog
                .insert(&batch.repo.store, key, Zeroizing::new(version.to_vec()))?;
            if let Some(capture) = &mut self.capture {
                capture.add(
                    self.info.entries,
                    SnapshotEntry {
                        snapshot: self.info.id,
                        version,
                        name: name.to_owned(),
                        kind,
                        size: len,
                        modified,
                    },
                );
            }
            (actual, len)
        } else {
            // Validate an identified replay without creating even orphan packs.
            resume::fingerprint_stream(input)?
        };
        if size.is_some_and(|s| len != s) || digest.is_some_and(|d| d.0 != actual) {
            return Err(invalid("backup source length or digest mismatch"));
        }
        self.fingerprint.update(&Zeroizing::new(encode(
            42,
            &[&details, metadata, &len.to_be_bytes(), &actual],
        )));
        parity::progress(self.callback, Phase::Backup, self.info.entries)
    }
}

impl<S: WriteStore> RepositoryWriter<S> {
    /// Publish one tree or stream set. FastCDC scans O(bytes) with bounded blocks. Add name
    /// sorting, index merges and optional parity. `ProtectionIncomplete` means the snapshot already
    /// exists.
    pub fn backup<'a, 'b: 'a>(
        &mut self,
        source: impl Into<BackupSource<'a, 'b>>,
    ) -> std::result::Result<BackupReceipt, BackupError> {
        self.backup_with_options(source, BackupOptions::default(), None)
    }
    /// Bind retries to an optional operation ID and report progress. O(bytes) chunking plus name
    /// sorting, index merges and parity. Retain active names, worker buffers and indexes. A retry
    /// rereads the input.
    pub fn backup_with_options<'a, 'b: 'a>(
        &mut self,
        source: impl Into<BackupSource<'a, 'b>>,
        options: BackupOptions,
        callback: IntegrityCallback<'_>,
    ) -> std::result::Result<BackupReceipt, BackupError> {
        self.backup_impl(source.into(), options, callback, None)
    }

    /// Check and ingest a directory in one sorted pass. Stream every reachable
    /// source problem and fail before publication on any issue. Earlier staged
    /// objects can remain unreachable. Observer or backend errors stop the pass.
    /// O(bytes + sum of sibling sorting costs) plus indexing and protection.
    /// Keeps pending names and bounded content buffers. Use diagnose_tree for
    /// a read-only check.
    pub fn backup_tree_checked(
        &mut self,
        path: impl AsRef<Path>,
        mut on_issue: impl FnMut(BackupIssue) -> Result<()>,
    ) -> std::result::Result<BackupReceipt, BackupError> {
        self.backup_impl(
            BackupSource::Directory(path.as_ref()),
            BackupOptions::default(),
            None,
            Some(&mut on_issue),
        )
    }

    fn backup_impl(
        &mut self,
        source: BackupSource<'_, '_>,
        options: BackupOptions,
        mut callback: IntegrityCallback<'_>,
        issues: Option<&mut filesystem::IssueCallback<'_>>,
    ) -> std::result::Result<BackupReceipt, BackupError> {
        self.index_attempt = None;
        let previous = self.previous_coverage().map_err(|e| e.kind());
        let (snapshot, capture) = self
            .transaction(
                source,
                options.compression,
                options.operation,
                &mut callback,
                issues,
            )
            .map_err(|cause| {
                if self.uncertain {
                    BackupError::PublicationUncertain {
                        operation: options.operation,
                        cause,
                    }
                } else {
                    BackupError::Failed(cause)
                }
            })?;
        let protection = self.protect_backup(snapshot, &mut callback).map_err(|e| {
            match e.downcast::<ProtectionError>() {
                Ok(p) => BackupError::ProtectionIncomplete(Box::new(p)),
                Err(e) => BackupError::Failed(e),
            }
        })?;
        self.after_backup(snapshot, capture);
        Ok(BackupReceipt {
            previous,
            snapshot,
            protection,
        })
    }
    /// Publish a sorted directory walk with default compression. O(bytes) chunking plus sorting,
    /// index merges and parity. Keep unvisited siblings and bounded block buffers. Use backup for
    /// a full receipt.
    pub fn backup_tree(&mut self, path: impl AsRef<Path>) -> Result<SnapshotInfo> {
        Ok(self.backup(path.as_ref())?.snapshot)
    }
    /// Reject duplicate names before a single publication. For n streams, O(n log(n+1)) name
    /// comparisons and O(bytes) chunking plus indexing and parity. Keep n names and block
    /// buffers.
    pub fn backup_streams(&mut self, streams: &mut [Stream<'_>]) -> Result<SnapshotInfo> {
        Ok(self.backup(streams)?.snapshot)
    }
    /// Retry this exact ordered set of inputs. New backups need no saved ID.
    /// Recheck a replay by hashing the input. O(bytes) plus traversal, index and protection work.
    /// Keep active names and bounded streaming buffers.
    pub fn backup_once(
        &mut self,
        operation: OperationId,
        source: BackupSource<'_, '_>,
    ) -> Result<SnapshotInfo> {
        let options = BackupOptions {
            operation: Some(operation),
            ..Default::default()
        };
        Ok(self.backup_with_options(source, options, None)?.snapshot)
    }
    fn transaction(
        &mut self,
        source: BackupSource<'_, '_>,
        compression: Compression,
        operation: Option<OperationId>,
        callback: &mut IntegrityCallback<'_>,
        issues: Option<&mut filesystem::IssueCallback<'_>>,
    ) -> Result<(SnapshotInfo, Option<browse::Capture>)> {
        compression.validate()?;
        let kind = match &source {
            BackupSource::Directory(root) => {
                if issues.is_none() {
                    filesystem::check_source(root, self.storage().local_root())?;
                }
                SnapshotKind::Tree
            }
            BackupSource::Streams(sources) => {
                if sources.is_empty() {
                    return Err(invalid("empty stream set"));
                }
                let mut names = BTreeSet::new();
                for s in sources.iter() {
                    if s.metadata.len() > file::MAX_METADATA || !names.insert(s.name) {
                        return Err(invalid("duplicate stream or oversized metadata"));
                    }
                    catalog::descriptor(EntryKind::Stream, s.name, None)?;
                }
                SnapshotKind::Streams
            }
        };
        let store = self.storage().local_root().map(Path::to_owned);
        self.publish_snapshot(
            kind,
            None,
            BackupOptions {
                compression,
                operation,
            },
            callback,
            |tx| {
                match source {
                    BackupSource::Directory(root) => {
                        filesystem::walk(root, store.as_deref(), tx, issues)?
                    }
                    BackupSource::Streams(streams) => {
                        for s in streams {
                            tx.add(
                                EntryKind::Stream,
                                None,
                                Stream {
                                    name: s.name,
                                    input: &mut *s.input,
                                    metadata: s.metadata,
                                    size: s.size,
                                    digest: s.digest,
                                },
                            )?;
                        }
                    }
                }
                Ok(())
            },
        )
    }

    pub(crate) fn import_snapshot<T: ReadStore>(
        &mut self,
        source: &Repository<T>,
        info: SnapshotInfo,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<SnapshotInfo> {
        let entries = source.entries_raw(info.id)?;
        let session = source.read_session(ReadOptions::default())?;
        let (saved, capture) = self.publish_snapshot(
            info.kind,
            Some(info.created_unix_seconds),
            BackupOptions::default(),
            callback,
            |tx| {
                for entry in entries {
                    let mut file = session.open_file(entry.version)?;
                    let digest = file.expected_digest();
                    let metadata = Zeroizing::new(file.metadata().metadata.clone());
                    tx.add(
                        entry.kind,
                        entry.modified,
                        Stream {
                            name: &entry.name,
                            input: &mut file,
                            metadata: &metadata,
                            size: Some(entry.size),
                            digest: Some(digest),
                        },
                    )?;
                }
                Ok(())
            },
        )?;
        self.after_backup(saved, capture);
        Ok(saved)
    }

    fn publish_snapshot(
        &mut self,
        kind: SnapshotKind,
        created: Option<u64>,
        options: BackupOptions,
        callback: &mut IntegrityCallback<'_>,
        build: impl FnOnce(&mut Transaction<'_, '_, S>) -> Result<()>,
    ) -> Result<(SnapshotInfo, Option<browse::Capture>)> {
        let BackupOptions {
            compression,
            operation,
        } = options;
        self.ready()?;
        let replay = if let Some(op) = operation {
            self.lookup(&op.0)?.is_some()
        } else {
            false
        };
        let batch = if replay {
            None
        } else {
            let mut b = Batch::new(self, compression)?;
            b.set_parallelism(4, 4 * codec::MAX)?;
            Some(b)
        };
        let mut fingerprint = State::new(None, 32).map_err(failure)?;
        fingerprint.update(&[kind as u8]);
        fingerprint.update(&compression.level().to_be_bytes());
        let info = SnapshotInfo {
            requested_parity: self.parity,
            id: SnapshotId::new(self.head.next_sequence()?),
            created_unix_seconds: match created {
                Some(t) => t,
                None => SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_secs(),
            },
            entries: 0,
            kind,
        };
        let mut tx = Transaction {
            capture: (!replay).then(|| browse::Capture::new(self)),
            callback,
            batch,
            catalog: Tree::new(self, CATALOG)?,
            info,
            fingerprint,
        };

        build(&mut tx)?;
        let Transaction {
            batch,
            capture,
            mut catalog,
            info,
            mut fingerprint,
            ..
        } = tx;
        let params: Id = array(&fingerprint.finalize())?;
        let Some(batch) = batch else {
            let op = operation.ok_or_else(|| invalid("missing replay operation"))?;
            let (_, value) = self.inspect(op, 6, &params)?;
            let id = SnapshotId(value.ok_or_else(|| invalid("missing replay outcome"))?);
            let session = self.read_session(ReadOptions::default())?;
            for entry in self.entries(id)? {
                session.open_file(entry.version)?.verify_all()?;
            }
            let info = self.snapshot_info(id)?;
            return Ok((info, None));
        };
        let mut roots = batch.finish()?;
        info.insert(&mut catalog, &self.store)?;
        catalog.flush(&self.store)?;
        roots.0[CATALOG] = catalog.root;
        if let Some(op) = operation {
            // A non-seekable source can be bound only once its final digest is known.
            let (intent, prior) = self.begin(op, 6, &params)?;
            if prior.is_some() {
                return Err(invalid("unexpected replay"));
            }
            self.commit_operation(roots, &intent, info.id.0, vec![])?;
        } else {
            self.commit(roots.bytes())?;
        }
        Ok((info, capture))
    }
}

#[cfg(test)]
#[path = "browse/scale.rs"]
mod scale;

#[cfg(test)]
#[path = "filesystem/tree_tests.rs"]
mod tree_tests;
