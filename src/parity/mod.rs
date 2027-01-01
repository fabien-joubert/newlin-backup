//! Optional protection of immutable ciphertext and all signed history.
//!
//! ## Select the recommended policy and observe a restore
//!
//! ```rust,no_run
//! use newlin::{parity::*, restore::*, *};
//! use std::{io::Result, path::Path};
//!
//! fn save(repo: &mut RepositoryWriter<Disk>, source: &Path) -> Result<SnapshotInfo> {
//!     repo.set_parity(Parity::RECOMMENDED);
//!     let saved = repo.backup(source)?;
//!     assert_eq!(saved.protection.unwrap().request.backup, Some(saved.id));
//!     Ok(saved.snapshot)
//! }
//!
//! fn extract(repo: &Repository<Disk>, version: Id, to: &Path) -> IntegrityResult<FileInfo> {
//!     let mut events = Vec::new();
//!     repo.restore_file_with_report(version, to, Some(&mut |event| {
//!         events.push(event);
//!         Ok(())
//!     }))
//! }
//! ```
use crate::{
    crypto::{Plain, hash},
    record::{array, decode, encode},
    repository::{commit_name, private_root, required},
    *,
};
use libsodium_rs::utils::bin2hex;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

mod cache;
mod catalog;
pub(crate) use cache::Cache;
pub use cache::ProtectionCacheStats;
mod codec;
mod generate;
mod inspect;
mod positions;
pub use inspect::{GroupMargin, ProtectionCoverage};
mod read;
mod repair;
mod savings;
pub(crate) use savings::ParityInventory;
mod scrub;
mod search;
mod weights;
pub(crate) use catalog::signed_hint;
use catalog::*;
pub(crate) use catalog::{bootstrap, last_hint, root_sequence};
use codec::*;
pub(crate) use read::{genesis_bytes, open_root, opening_genesis, salvage_read};
pub(crate) use repair::Rescue;

#[doc = include_str!("../../docs/reference/PARITY.md")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Parity {
    #[default]
    Off = 0,
    Five = 5,
    Ten = 10,
    Fifteen = 15,
    Twenty = 20,
}
impl Parity {
    /// Ten percent, which adds two checks to a full group of twenty data units.
    pub const RECOMMENDED: Self = Self::Ten;
    pub(crate) fn active(rate: u8) -> Result<Self> {
        LEVELS
            .into_iter()
            .find(|p| p.percent() == rate)
            .ok_or_else(|| invalid("invalid parity level"))
    }
    /// Return the configured percentage by enum conversion in O(1). Actual storage overhead
    /// depends on group sizes.
    pub fn percent(self) -> u8 {
        self as u8
    }
    /// Count for a single group, including an incomplete final group.
    /// Round units times percentage up to a whole check count. O(1) integer arithmetic. More than
    /// 20 units fails.
    pub fn shards(self, units: usize) -> Result<usize> {
        if units > 20 {
            return Err(invalid("parity group exceeds 20 units"));
        }
        Ok((units * self as usize).div_ceil(100))
    }
}

/// A request can be retried after reopening, without the input streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectionRequest {
    pub snapshot: Snapshot,
    pub backup: Option<SnapshotId>,
    pub level: Parity,
    binding: Id,
}
impl ProtectionRequest {
    fn body(snapshot: Snapshot, backup: Option<SnapshotId>, level: Parity) -> Vec<u8> {
        encode(
            48,
            &[
                &snapshot.to_bytes(),
                backup.as_ref().map_or(&[][..], |id| &id.0),
                &[level.percent()],
            ],
        )
    }
    fn new(
        owner: &Owner,
        snapshot: Snapshot,
        backup: Option<SnapshotId>,
        level: Parity,
    ) -> Result<Self> {
        let binding = hash(
            &Self::body(snapshot, backup, level),
            Some(owner.derive(b"PRTYRQ01")?.as_ref()),
        )?;
        Ok(Self {
            snapshot,
            backup,
            level,
            binding,
        })
    }
    /// Save a retry token without keeping the writer or the input stream alive.
    /// O(1) bounded CBOR encoding includes the authenticated binding, snapshot and requested
    /// level.
    pub fn to_bytes(self) -> Vec<u8> {
        encode(
            49,
            &[
                &Self::body(self.snapshot, self.backup, self.level),
                &self.binding,
            ],
        )
    }
    /// Parse the token. The writer authenticates its binding before resuming.
    /// Check bounded CBOR shapes and reject inactive rates. O(1) fixed-field processing.
    pub fn from_bytes(raw: &[u8]) -> Result<Self> {
        let [body, binding] = decode(raw, 49)?;
        let [snapshot, backup, rate] = decode(body, 48)?;
        let [rate] = array(rate)?;
        Ok(Self {
            snapshot: Snapshot::from_bytes(snapshot)?,
            backup: if backup.is_empty() {
                None
            } else {
                Some(SnapshotId(array(backup)?))
            },
            level: Parity::active(rate)?,
            binding: array(binding)?,
        })
    }
}
/// Payload bytes and group counts for protection, separating new writes from retained data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProtectionCost {
    pub pack_bytes: u64,
    pub metadata_bytes: u64,
    pub groups: usize,
    pub incomplete_groups: usize,
    /// All active parity, including stronger groups retained after a decrease.
    pub parity_bytes: u64,
    /// Portion of parity_bytes retained above a lower requested level.
    pub retained_parity_bytes: u64,
    /// Active catalog pages, signed heads and bootstrap copies.
    pub catalog_bytes: u64,
    /// New physical payload bytes for this operation. Excludes filesystem overhead.
    pub added_bytes: u64,
    pub added_parity_bytes: u64,
}
impl ProtectionCost {
    /// Divide active parity and catalog bytes by protected payload bytes. O(1) arithmetic.
    /// Returns None for zero payload.
    pub fn overhead_percent(self) -> Option<f64> {
        let data = self.pack_bytes + self.metadata_bytes;
        (data != 0).then(|| (self.parity_bytes + self.catalog_bytes) as f64 * 100.0 / data as f64)
    }
}
/// A confirmed protection request and the portion inherited without physical inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectionReceipt {
    pub request: ProtectionRequest,
    pub cost: ProtectionCost,
    /// Prefix reused without a physical inspection. New objects are read back.
    pub inherited: Option<Snapshot>,
}
/// Downcast the inner error of an io::Error to recover the committed pin.
#[derive(Debug)]
pub struct ProtectionError {
    pub request: ProtectionRequest,
    pub previous: Option<Snapshot>,
    pub cause: io::Error,
}
impl std::fmt::Display for ProtectionError {
    /// Format the committed sequence and error kind without exposing the retry token. O(1)
    /// bounded formatting.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "publication {} committed, protection incomplete ({:?})",
            self.request.snapshot.sequence,
            self.cause.kind()
        )
    }
}
impl std::error::Error for ProtectionError {
    /// Borrow the original protection error’s I/O cause in O(1), leaving the request intact.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

/// The storage role of an object involved in an incident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    Pack,
    Metadata,
    Journal,
    Parity,
    Catalog,
    Bootstrap,
}
/// How an object failed its read or validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    Missing,
    Corrupt,
    Unreadable,
}
/// The result of an attempt to obtain valid bytes for a damaged object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Pending,
    Degraded,
    Reread,
    Replica,
    Reconstructed,
    Unrecoverable,
}
/// Opaque physical names only. No user paths, file keys or provider errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incident {
    pub object: String,
    pub kind: ObjectKind,
    pub damage: Damage,
    pub resolution: Resolution,
}
/// Which part of the repository a diagnostic covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckScope {
    Groups,
    File,
    Tree,
    Repository,
}
/// Coverage and physical health are distinct. A successful restore can still
/// require a new, healthy copy of the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtectionStatus {
    Unchecked,
    Disabled,
    Incomplete,
    Complete,
    Degraded,
    RepairRequired,
}
/// The signed directory and parity rate used to recover an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoverySource {
    pub object: String,
    pub directory: Snapshot,
    pub level: Parity,
}
/// Findings for a specific scope. Inspect completion and incidents even after a successful restore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrityReport {
    pub scope: CheckScope,
    pub snapshot: Snapshot,
    pub protected_through: Option<Snapshot>,
    pub incidents: Vec<Incident>,
    pub checked_groups: usize,
    /// Only groups fully examined during this call, even on interruption.
    pub margins: Vec<GroupMargin>,
    pub inspection: Option<(Id, std::time::SystemTime)>,
    pub gaps: Vec<ProtectionCoverage>,
    pub recoveries: Vec<RecoverySource>,
    pub searched_positions: u64,
    pub search_incomplete: bool,
    pub configured: Option<Parity>,
    pub active: Option<Parity>,
    pub protection: ProtectionStatus,
    pub complete: bool,
}
impl IntegrityReport {
    /// A successful reconstruction never makes the original source healthy.
    /// Require whole-repository scope and a clean, complete report. O(1) flag and
    /// collection-length checks.
    pub fn healthy(&self) -> bool {
        self.scope == CheckScope::Repository && self.scope_clean()
    }
    /// True only for the selected scope. A file check cannot certify the repository.
    /// Test completion, gaps, incidents and protection flags in O(1) without re-reading storage.
    pub fn scope_clean(&self) -> bool {
        self.complete
            && self.gaps.is_empty()
            && self.incidents.is_empty()
            && !matches!(
                self.protection,
                ProtectionStatus::Incomplete
                    | ProtectionStatus::Degraded
                    | ProtectionStatus::RepairRequired
            )
    }
    fn new(snapshot: Snapshot, scope: CheckScope) -> Self {
        Self {
            scope,
            snapshot,
            protected_through: None,
            incidents: vec![],
            checked_groups: 0,
            margins: vec![],
            inspection: None,
            gaps: vec![],
            recoveries: vec![],
            searched_positions: 0,
            search_incomplete: false,
            configured: None,
            active: None,
            protection: ProtectionStatus::Unchecked,
            complete: false,
        }
    }
}
/// The underlying I/O failure and the partial report collected before it occurred.
#[derive(Debug)]
pub struct IntegrityError {
    pub cause: io::Error,
    pub report: Box<IntegrityReport>,
}
impl std::fmt::Display for IntegrityError {
    /// Delegate to the cause without dumping the report. O(1) dispatch plus the cause formatter.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(f)
    }
}
impl std::error::Error for IntegrityError {
    /// Borrow the original I/O cause in O(1), preserving the partial report.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}
/// A result paired with its integrity report on both success and failure.
pub type IntegrityResult<T> = std::result::Result<(T, IntegrityReport), IntegrityError>;
/// The operation currently reporting progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Backup,
    Protection,
    Repair,
    Compaction,
}
pub(crate) fn progress(cb: &mut IntegrityCallback<'_>, phase: Phase, completed: u64) -> Result<()> {
    if let Some(cb) = cb {
        cb(IntegrityEvent::Progress { phase, completed })?;
    }
    Ok(())
}
/// A progress update or integrity finding delivered during an operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntegrityEvent {
    /// Cumulative completed items in the current phase.
    Progress {
        phase: Phase,
        completed: u64,
    },
    Incident(Incident),
    GroupChecked(usize),
    Searching {
        sequence: u64,
    },
    Verification {
        phase: VerificationPhase,
        publications: u64,
        versions: u64,
        logical_bytes: u64,
    },
    Finished {
        success: bool,
    },
}
/// An optional observer. Returning an error interrupts the operation.
pub type IntegrityCallback<'a> =
    Option<&'a mut (dyn FnMut(IntegrityEvent) -> Result<()> + Send + 'a)>;

struct Observer<'a> {
    positions: BTreeMap<String, usize>,
    repaired: std::collections::VecDeque<(String, Vec<u8>)>,
    report: IntegrityReport,
    callback: IntegrityCallback<'a>,
    budget: Option<u64>,
}
impl<'a> Observer<'a> {
    fn new(head: Snapshot, scope: CheckScope, callback: IntegrityCallback<'a>) -> Self {
        Self {
            positions: BTreeMap::new(),
            repaired: Default::default(),
            budget: None,
            report: IntegrityReport::new(head, scope),
            callback,
        }
    }
    fn send(&mut self, event: IntegrityEvent) -> Result<()> {
        if let Some(cb) = &mut self.callback {
            cb(event)?;
        }
        Ok(())
    }
    fn damage(&mut self, name: &str, damage: Damage) -> Result<()> {
        if self.positions.contains_key(name) {
            return Ok(());
        }
        let kind = match name.as_bytes().first() {
            Some(b'p') => ObjectKind::Pack,
            Some(b'c') => ObjectKind::Journal,
            Some(b'b') => ObjectKind::Bootstrap,
            Some(b'y') => ObjectKind::Parity,
            Some(b'q' | b'k') => ObjectKind::Catalog,
            _ => ObjectKind::Metadata,
        };
        let i = Incident {
            object: name.to_owned(),
            kind,
            damage,
            resolution: Resolution::Pending,
        };
        self.positions
            .insert(name.to_owned(), self.report.incidents.len());
        self.report.incidents.push(i.clone());
        self.send(IntegrityEvent::Incident(i))
    }
    fn resolve(&mut self, name: &str, resolution: Resolution) -> Result<()> {
        if let Some(i) = self
            .positions
            .get(name)
            .and_then(|&idx| self.report.incidents.get_mut(idx))
            && i.resolution != resolution
        {
            i.resolution = resolution;
            let event = IntegrityEvent::Incident(i.clone());
            self.send(event)?;
        }
        Ok(())
    }
    fn finish<T>(mut self, result: Result<T>) -> IntegrityResult<T> {
        if self.report.incidents.iter().any(|i| {
            matches!(
                i.kind,
                ObjectKind::Pack | ObjectKind::Metadata | ObjectKind::Journal
            ) && i.resolution != Resolution::Reread
        }) {
            self.report.protection = ProtectionStatus::RepairRequired;
        } else if !self.report.incidents.is_empty()
            && self.report.protection != ProtectionStatus::Incomplete
        {
            self.report.protection = ProtectionStatus::Degraded;
        }
        let notify = self.send(IntegrityEvent::Finished {
            success: result.is_ok(),
        });
        match result.and_then(|v| notify.map(|_| v)) {
            Ok(v) => {
                self.report.complete = true;
                Ok((v, self.report))
            }
            Err(cause) => Err(IntegrityError {
                cause,
                report: Box::new(self.report),
            }),
        }
    }
}
