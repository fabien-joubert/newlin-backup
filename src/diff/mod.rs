//! Read-only comparisons. Each input keeps its own authority and integrity record.
//!
//! ## Compare a saved version with a local file
//!
//! ```rust,no_run
//! use steady_backup::{diff::DiffView, diff::DiffFile, diff::DiffBytes, Id, store::ReadStore, Repository, diff};
//! use std::{io, path::Path};
//!
//! fn changed(repo: &Repository<impl ReadStore>, saved: Id, path: &Path) -> io::Result<bool> {
//!     let view = DiffView::Repository(repo);
//!     let report = diff::files(view.version(saved), DiffFile::external(path),
//!                             DiffBytes::Positions, |_| Ok(()))?;
//!     Ok(report.changes != 0)
//! }
//! ```
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

mod bytes;
mod catalog;
mod history;
pub(crate) mod restored;
mod snapshots;
pub use bytes::{ByteChange, ByteRange, DiffBytes, DiffFile, files};
pub use history::{HistoryGroup, HistoryItem, repositories};
pub use snapshots::{EntryChange, snapshots};

/// One pinned repository or the union of explicitly selected reader deliveries.
/// A grant may contain versions from several snapshots. Duplicate versions count once.
pub enum DiffView<'a, S: ReadStore> {
    /// All user snapshots of this open view.
    Repository(&'a Repository<S>),
    /// Authorized projections only. Use one-based delivery ordinals.
    Granted(&'a Reader<S>, &'a [u64]),
}

/// How much data to check during snapshot, history and restored tree comparisons.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum DiffMode {
    /// Authenticate manifests and compare declared content digests. Restored trees also hash local files. Repository payload availability is unknown.
    #[default]
    Fast,
    /// Also restore selected payloads. For a restored tree, compare paired files byte for byte.
    Verify,
}

/// An operation from the left input to the right input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
    /// Same path, different entry types.
    TypeChanged,
    /// The content matches but timestamps or application metadata differ.
    Metadata,
    /// A one-sided entry with no proof of absence on the other side.
    OnlyVisible,
    /// Incomplete evidence, including a failed full read.
    Unverified,
}

/// One failed comparison or an unreadable part of a view. No file contents are retained.
#[derive(Debug)]
pub struct DiffIssue {
    pub snapshot: Option<SnapshotId>,
    pub version: Option<Id>,
    pub grant: Option<u64>,
    pub cause: io::Error,
}

/// Scope and diagnostics for one side. Reconstructions are recorded even on success.
#[derive(Default, Debug)]
pub struct DiffSide {
    pub restricted: bool,
    /// Full header for a selected owner snapshot. Reader grants expose no header.
    pub selected: Option<SnapshotInfo>,
    pub issues: Vec<DiffIssue>,
    pub incidents: Vec<Incident>,
    pub recoveries: Vec<RecoverySource>,
}

impl DiffSide {
    fn issue(&mut self, snapshot: Option<SnapshotId>, version: Option<Id>, cause: io::Error) {
        self.issues.push(DiffIssue {
            snapshot,
            version,
            grant: None,
            cause,
        });
    }

    fn integrity(&mut self, report: IntegrityReport) {
        self.incidents.extend(report.incidents);
        self.recoveries.extend(report.recoveries);
    }
}

/// A finished comparison. Inspect mode, both scopes and issues before claiming equality.
/// A file error returns an error instead. An inventory keeps independent successful results.
#[derive(Debug)]
pub struct DiffReport {
    pub mode: DiffMode,
    pub left: DiffSide,
    pub right: DiffSide,
    /// Number of changed ranges, entries or history groups, including uncertain differences.
    pub changes: u64,
}

impl DiffReport {
    /// Both selected scopes finished without a gap. O(1). Restricted scopes stay partial
    /// views of the repository, and fast mode only checks declared content.
    pub fn complete(&self) -> bool {
        self.left.issues.is_empty() && self.right.issues.is_empty()
    }
}
