#![doc = include_str!("../README.md")]
#![deny(unsafe_op_in_unsafe_fn)]
/// Storage format. Unknown versions must be rejected before writing.
pub const FORMAT: u16 = 2;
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
    /// Stable caller-trusted identity of this storage location, independent of copied objects.
    fn location(&self) -> Result<Id>;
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
mod repository;
pub use repository::{Repository, RepositoryWriter};
mod disk;
pub use disk::Disk;
mod file;
pub use file::FileInfo;
mod codec;
pub use codec::Compression;
mod index;
mod pack;
pub use file::{Batch, ParallelInput, Parallelism, Stats};
mod access;
pub use access::{GrantReceipt, Reader, ReaderKey, Recipient};
mod resume;
pub use resume::{OperationId, Source};
#[cfg(feature = "s3")]
pub mod s3;
