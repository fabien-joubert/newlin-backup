#![doc = include_str!("../README.md")]
#![deny(unsafe_op_in_unsafe_fn)]
/// Storage format. Unknown versions must be rejected before writing.
pub const FORMAT: u16 = 3;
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
pub trait ReadStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>>;
    /// File adapters expose their canonical root to prevent self-backup.
    fn local_root(&self) -> Option<&std::path::Path> {
        None
    }
    /// Service identity and a slash-terminated namespace for overlap checks.
    fn remote_namespace(&self) -> Option<(&str, &str)> {
        None
    }
    /// Payload accounting for a whole namespace, including unreachable objects.
    fn usage(&self) -> Result<StoreUsage> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Highest visible journal sequence, zero for none. Discovery is a hint:
    /// the opener independently verifies the chain, including every predecessor.
    fn last_publication(&self) -> Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "store cannot enumerate publications",
        ))
    }
    /// Descending hints for read-only salvage. Report incomplete listings even
    /// when other sources yielded hints. Callers must authenticate each position.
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
    fn last_protection(&self) -> Result<u64> {
        Ok(0)
    }
    /// Stable caller-trusted identity of this storage location, independent of copied objects.
    fn location(&self) -> Result<Id>;
    /// Internal recovery hook for a range whose authenticated segment failed.
    /// Plain stores (including verification sources) preserve the original error.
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
    fn is_empty(&self) -> Result<bool>;
    /// Re-establish durability after an uncertain response and exact readback.
    fn confirm_existing(&self, _name: &str) -> Result<()> {
        Ok(())
    }
    fn prepare(&mut self) -> Result<()> {
        Ok(())
    }
    /// Resume a validated transfer. Stores requiring a special write probe
    /// must check the permit before preparing an incomplete namespace.
    fn prepare_resume(&mut self, _permit: &RecoveryPermit) -> Result<()> {
        self.prepare()
    }
    /// Atomic, durable, exclusive creation. Never replace an existing object.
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
mod file;
pub use file::{FileInfo, Restore};
mod backup;
mod compact;
pub use compact::{CompactionReport, Retention, StoreUsage};
mod catalog;
mod filesystem;
pub use backup::{BackupError, BackupOptions, BackupReceipt, BackupSource, Stream};
pub use catalog::{EntryKind, SnapshotEntry, SnapshotId, SnapshotInfo, SnapshotKind};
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
