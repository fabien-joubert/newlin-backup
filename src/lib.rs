#![doc = include_str!("../README.md")]
#![deny(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]
/// Storage format. Unknown versions must be rejected before writing.
pub const FORMAT: u16 = 3;
mod assembly;
mod unlock;
pub use unlock::Credentials;
mod record;
pub use record::Snapshot;
use std::io::{self, Result};
/// A fixed-width opaque identifier.
pub type Id = [u8; 32];
/// Upper bound for an individual storage request.
pub const MAX_OBJECT: usize = 16 * 1024 * 1024;
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// A single namespace. Implementations must reject objects over MAX_OBJECT.
/// A missing key is distinct from a denied or inconclusive read.
/// The hidden `repair_range` hook is internal. Its default returns the original error in O(1).
pub trait ReadStore: Send + Sync {
    /// Read a bounded object, returning None only when absent. O(object bytes) transfer and space
    /// on built-in adapters. Authorization and transport errors propagate.
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>>;
    /// File adapters expose their canonical root to prevent self-backup.
    /// Built-ins return a borrowed path or None in O(1), without I/O.
    fn local_root(&self) -> Option<&std::path::Path> {
        None
    }
    /// Service identity and a slash-terminated namespace for overlap checks.
    /// Built-ins return borrowed strings or None in O(1), without I/O.
    fn remote_namespace(&self) -> Option<(&str, &str)> {
        None
    }
    /// Stream physical keys, including unreachable objects. O(names) enumeration and one
    /// page plus continuation-token checks on S3. Incomplete listings must return an error.
    fn visit_names(&self, _visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Payload accounting for a whole namespace, including unreachable objects.
    /// Disk scans O(names) entries with O(1) counters. S3 retains a page and token hashes, adding
    /// O(p log(p+1)) checks for p pages. Unsupported by default.
    fn usage(&self) -> Result<StoreUsage> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Highest visible journal sequence, zero for none. The opener verifies the chain independently.
    /// Scan O(listed names) on a healthy local store. S3 retains page tokens for cycle checks and
    /// can rescan protection names for gaps.
    fn last_publication(&self) -> Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "store cannot enumerate publications",
        ))
    }
    /// Descending hints for read-only salvage. Report incomplete listings even
    /// when other sources yielded hints. Callers must authenticate each position.
    /// Built-ins collect n hints in a sorted set using O(n log(n+1)) insertion time and O(n)
    /// space plus listing. The default streams a descending range.
    fn salvage_candidates(
        &self,
        issue: &mut dyn FnMut(io::ErrorKind),
    ) -> Result<Box<dyn Iterator<Item = u64>>> {
        let last = match (self.last_publication(), self.last_protection()) {
            (Ok(a), Ok(b)) => a.max(b),
            (Ok(n), Err(e)) | (Err(e), Ok(n)) if n > 0 => {
                issue(e.kind());
                n
            }
            (Err(e), _) | (_, Err(e)) => return Err(e),
        };
        Ok(Box::new((1..=last).rev()))
    }
    /// Optional discovery hint for a protected tail with missing publications.
    /// Exact pins do not require enumeration of protection records.
    /// Default to zero in O(1). Disk scans names. S3 lists protection keys, retaining a page and
    /// O(p) token hashes for p pages with ordered cycle checks.
    fn last_protection(&self) -> Result<u64> {
        Ok(0)
    }
    /// Stable caller-trusted identity of this storage location, independent of copied objects.
    /// Disk copies a saved ID in O(1). S3 hashes its URL and prefix in O(address length) time and
    /// space.
    fn location(&self) -> Result<Id>;
    /// Internal fallback for a complete object that failed its expected binding.
    /// The caller checks the replacement again. Plain stores preserve the error in O(1).
    #[doc(hidden)]
    fn repair_object(
        &self,
        _: crate::audit::Repair,
        _name: &str,
        error: io::Error,
    ) -> Result<Vec<u8>> {
        Err(error)
    }
    /// Internal recovery hook for a range whose authenticated segment failed.
    /// Plain stores (including verification sources) preserve the original error in O(1).
    #[doc(hidden)]
    fn repair_range(
        &self,
        _name: &str,
        _offset: usize,
        _length: usize,
        error: io::Error,
    ) -> Result<Vec<u8>> {
        Err(error)
    }
    /// Return exactly the requested bytes or fail. The default fetches and slices a whole object
    /// in O(object bytes) time and space. Built-ins can read O(range bytes) directly.
    fn range(&self, name: &str, offset: usize, length: usize) -> Result<Vec<u8>> {
        let end = offset
            .checked_add(length)
            .filter(|n| *n <= MAX_OBJECT)
            .ok_or_else(|| invalid("invalid object range"))?;
        let data = self.get(name)?.ok_or_else(|| invalid("missing object"))?;
        data.get(offset..end)
            .map(Vec::from)
            .ok_or_else(|| invalid("truncated object"))
    }
}
/// Create-only object transport. Access alone carries no signing authority.
pub trait WriteStore: ReadStore {
    /// Return true only if there are no data or unknown objects.
    /// Disk probes one entry in O(1). S3 checks all pages, allowing only known probe names.
    /// Retain one page and O(p) token hashes for p pages.
    fn is_empty(&self) -> Result<bool>;
    /// Re-establish durability after an uncertain response and exact readback.
    /// Default O(1) no-op. Disk checks the root and syncs the file and directories on Unix.
    /// Device flush cost varies.
    fn confirm_existing(&self, _name: &str) -> Result<()> {
        Ok(())
    }
    /// Prepare exclusive creates. Default O(1) no-op. S3 checks the namespace and probes a random
    /// key with two conditional writes, plus a possible listing.
    fn prepare(&mut self) -> Result<()> {
        Ok(())
    }
    /// Resume a validated transfer. Stores requiring a special write probe
    /// must check the permit before preparing an incomplete namespace.
    /// Default to prepare. S3 validates a location-bound marker, then performs O(1) bounded probe
    /// requests and retains one object at a time.
    fn prepare_resume(&mut self, _permit: &RecoveryPermit) -> Result<()> {
        self.prepare()
    }
    /// Atomic, durable, exclusive creation. Never replace an existing object.
    /// O(bytes) transfer for a flushed local file or conditional S3 upload with readback. At most
    /// one bounded object is needed for comparison.
    fn create(&self, name: &str, bytes: &[u8]) -> Result<()>;
}
mod anchor;
pub use anchor::{AnchorStore, FileAnchor};
mod crypto;
pub use crypto::{Digest, Owner, ViewKey};
mod namespace;
pub use namespace::{Namespace, Node, VirtualFs};
mod session;
pub use session::{ReadOptions, ReadSession};
mod virtual_file;
pub use virtual_file::VirtualFile;
mod audit;
pub use audit::{
    AuditBudget, AuditLevel, AuditOptions, AuditReport, AuditSample, AuditStatus, AuditTarget,
    AuditTraffic, InventoryReport, OriginalState, RecoveryState,
};
mod verify;
pub use verify::{VerificationPhase, VerificationProgress, VerificationReceipt};
mod recovery;
pub use recovery::{
    RecoveryMode, RecoveryPermit, RecoveryReport, recover_resumable, recover_to,
    recover_with_options,
};
mod salvage;
pub use salvage::{Extraction, Salvage, SalvageEntry, SalvageIssue};
mod parity;
mod publication;
#[cfg(test)]
mod publication_races;
mod repository;
pub use parity::{
    CheckScope, Damage, GroupMargin, Incident, IntegrityCallback, IntegrityError, IntegrityEvent,
    IntegrityReport, IntegrityResult, ObjectKind, Parity, Phase, ProtectionCacheStats,
    ProtectionCost, ProtectionCoverage, ProtectionError, ProtectionReceipt, ProtectionRequest,
    ProtectionStatus, RecoverySource, Resolution,
};
pub use repository::{Repository, RepositoryWriter};
mod disk;
pub use disk::Disk;
mod diff;
pub use diff::{
    ByteChange, ByteRange, ChangeKind, DiffBytes, DiffFile, DiffIssue, DiffMode, DiffReport,
    DiffSide, DiffView, EntryChange, HistoryGroup, HistoryItem, RestoreCheck, RestoreStatus,
    RestoreVerification, RestoredTree, diff_files, diff_repositories, diff_snapshots,
};
mod file;
pub use file::{FileInfo, Restore};
mod backup;
mod compact;
pub use compact::{CompactionReport, Retention, StoreUsage};
mod browse;
pub use browse::{
    BrowseOptions, BrowsePage, BrowsePosition, BrowseReport, IndexAttempt, PathLookup,
    SnapshotView, SortStats,
};
mod catalog;
mod filesystem;
#[doc = include_str!("../PREVIEW.md")]
mod preview;
pub use backup::{BackupError, BackupOptions, BackupReceipt, BackupSource, Stream};
pub use catalog::{EntryKind, SnapshotEntry, SnapshotId, SnapshotInfo, SnapshotKind};
pub use filesystem::{
    BackupDiagnostics, BackupIssue, BackupIssueKind, NameProblem, RenameEvent, RenameReason,
    ResumeAction, ResumeEvent, ResumeReport, SourceOperation, TreeRestoreOptions,
    TreeRestoreReport, diagnose_tree,
};
pub use preview::{
    DryRun, DryRunEvent, DryRunLevel, DryRunOptions, DryRunReport, DryRunStatus, ExecutionMode,
    PathRisk, PlanIssue, PlanResult, PlannedEntry, RestorePlan, VolumeEstimate,
};
mod codec;
pub use codec::Compression;
mod index;
mod pack;
pub use file::{Batch, ParallelInput, Parallelism, Stats};
mod access;
pub use access::{GrantReceipt, Reader, ReaderKey, Recipient};
mod resume;
pub use resume::{OperationId, Source};
#[cfg(test)]
mod qualification;
#[cfg(feature = "s3")]
pub mod s3;
