//! Read-only preparation, separate from the authority to publish a restore.
use crate::{
    crypto::{self, Key, hash},
    record::encode,
    *,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;
mod destination;
mod execute;
pub(crate) mod gates;
mod run;
pub use destination::VolumeEstimate;
use destination::*;
pub(crate) use destination::{Names, PrivateDir, check_scratch};

/// The strongest evidence requested for this selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DryRunLevel {
    /// Prefer the signed navigation index. Availability of payloads is unknown.
    #[default]
    Fast,
    /// Authenticate the selected V5 manifests.
    Metadata,
    /// Decode to a sink, checking each complete length and digest.
    Full,
}
/// Paths explicitly supplied by a caller are always exact.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExecutionMode {
    #[default]
    Adaptive,
    Strict,
}
/// No destination writes by default. Local scratch and progress are separate.
#[derive(Clone, Debug, Default)]
pub struct DryRunOptions {
    pub level: DryRunLevel,
    pub tree: TreeRestoreOptions,
    /// Create empty placeholders in a private directory on the target volume.
    pub probe: bool,
    /// Per pass, including fallback. None selects backend and level defaults.
    pub budget: Option<AuditBudget>,
    /// Existing private directory outside the repository and destination.
    /// Use a fresh directory for a fresh observation. Single writer only.
    pub progress: Option<PathBuf>,
}
/// A pause, an incomplete result and a completed inspection are distinct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DryRunStatus {
    #[default]
    Incomplete,
    Paused,
    BudgetTooSmall,
    Complete,
}
/// A passive comparison is conservative. Observed names are never reserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathRisk {
    Unchecked,
    PossibleCollision,
    Length,
    Observed,
    NotApplicable,
}
/// One authorized item. A missing size is never counted as zero.
#[derive(Clone, Debug)]
pub struct PlannedEntry {
    pub version: Id,
    pub kind: Option<EntryKind>,
    pub original: Option<String>,
    /// Tree paths are relative. Explicit file destinations are absolute.
    pub destination: Option<PathBuf>,
    pub size: Option<u64>,
    pub risk: PathRisk,
    pub content_verified: bool,
    pub error: Option<io::ErrorKind>,
}
/// Destination and selection diagnostics, separate from source integrity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanIssue {
    Occupied(PathBuf),
    Unsafe(PathBuf),
    ReadOnly(PathBuf),
    Unavailable(PathBuf, io::ErrorKind),
    InsufficientSpace(PathBuf),
    InsufficientEntries(PathBuf),
    UnknownCapacity(PathBuf),
    InventoryGaps(usize),
    Unreadable(Id, io::ErrorKind),
}
/// Progress is per scan. Entry callbacks start only after selection validation.
/// Renamed and Deviation are execution events only.
#[derive(Clone, Debug)]
pub enum DryRunEvent {
    Progress(u64),
    Fallback(io::ErrorKind),
    Issue(PlanIssue),
    Entry(PlannedEntry),
    Renamed(RenameEvent),
    Deviation {
        original: String,
        expected: String,
        actual: String,
    },
}
/// Summary of the most recent pass. No unbounded vector of paths is retained.
#[derive(Debug, Default)]
pub struct DryRunReport {
    pub status: DryRunStatus,
    pub level: DryRunLevel,
    pub indexed: bool,
    pub manifests_checked: bool,
    pub files: u64,
    pub directories: u64,
    pub logical_bytes: u128,
    pub unknown_sizes: u64,
    pub verified_files: u64,
    pub unreadable: u64,
    pub risks: u64,
    pub changed: u64,
    pub blockers: u64,
    pub volumes: Vec<VolumeEstimate>,
    pub traffic: AuditTraffic,
    pub sort: SortStats,
    pub incidents: Vec<Incident>,
    pub recoveries: Vec<RecoverySource>,
    /// Includes the actual I/O error kind on an interrupted validation.
    pub failure: Option<io::ErrorKind>,
}
impl DryRunReport {
    /// Check completion and known blockers in O(1). Estimates never reserve space.
    pub fn is_ready(&self) -> bool {
        gates::ready(
            matches!(
                self.status,
                DryRunStatus::Paused | DryRunStatus::BudgetTooSmall
            ),
            self.status == DryRunStatus::Complete,
            self.blockers != 0,
        )
    }
}
/// Output from one explicit execution. Inspect each salvage result.
#[cfg_attr(
    windows,
    allow(
        clippy::large_enum_variant,
        reason = "One result per plan, never per file. Keep the public reports inline."
    )
)]
pub enum PlanResult {
    Tree(TreeRestoreReport, IntegrityReport),
    File(FileInfo),
    Salvage(Vec<Extraction>),
}

pub(crate) enum Target<'a, S> {
    Tree(&'a Repository<S>, SnapshotId),
    Version(&'a Repository<S>, Id),
    Grant(&'a Reader<S>, u64, Id),
    Named(&'a Repository<S>, SnapshotId, String),
    Scoped(&'a Reader<S>, SnapshotId, Vec<(u64, Snapshot)>, String),
    Salvage(&'a Salvage<S>, Vec<Id>),
}
impl<'a, S: ReadStore> Target<'a, S> {
    fn store(&self) -> &'a S {
        match self {
            Self::Tree(r, _) | Self::Version(r, _) | Self::Named(r, ..) => &r.store,
            Self::Grant(r, ..) | Self::Scoped(r, ..) => &r.store,
            Self::Salvage(s, _) => &s.store,
        }
    }
    fn binding(&self) -> Result<(Key, Vec<u8>)> {
        let reader = |r: &Reader<S>| crypto::Secret::new(r.key.secret())?.derive(b"DRYGRN01");
        Ok(match self {
            Self::Tree(r, id) => (
                r.owner.derive(b"DRYOWN01")?,
                encode(1201, &[&r.head.to_bytes(), &id.0]),
            ),
            Self::Version(r, id) => (
                r.owner.derive(b"DRYOWN01")?,
                encode(1202, &[&r.head.to_bytes(), id]),
            ),
            Self::Named(r, id, n) => (
                r.owner.derive(b"DRYOWN01")?,
                encode(1203, &[&r.head.to_bytes(), &id.0, n.as_bytes()]),
            ),
            Self::Grant(r, o, v) => (
                reader(r)?,
                encode(1204, &[&r.key.repo, &o.to_be_bytes(), v]),
            ),
            Self::Scoped(r, id, g, n) => {
                let mut scope = hash(&encode(1205, &[&r.key.repo, &id.0, n.as_bytes()]), None)?;
                for (o, s) in g {
                    scope = hash(
                        &encode(1206, &[&scope, &o.to_be_bytes(), &s.to_bytes()]),
                        None,
                    )?;
                }
                (reader(r)?, scope.to_vec())
            }
            Self::Salvage(s, ids) => {
                let mut scope = [0; 32];
                for v in ids {
                    let e = s.selected(v)?;
                    scope = hash(
                        &encode(
                            1207,
                            &[
                                &scope,
                                v,
                                &e.source.to_bytes(),
                                &e.grant.unwrap_or(0).to_be_bytes(),
                            ],
                        ),
                        None,
                    )?;
                }
                (s.plan_key.clone(), scope.to_vec())
            }
        })
    }
}

/// A simulation session borrows its original read authority. Drop it to cancel.
pub struct DryRun<'a, S: ReadStore> {
    target: Target<'a, S>,
    dest: Option<PathBuf>,
    options: DryRunOptions,
    source: audit::Source<'a>,
    names: Names,
    ready: bool,
    version: Option<Id>,
}
/// The executable selection is private. Editing a report cannot change the plan.
pub struct RestorePlan<'a, S: ReadStore>(DryRun<'a, S>);
impl<'a, S: ReadStore> DryRun<'a, S> {
    fn new(target: Target<'a, S>, dest: Option<&Path>, mut options: DryRunOptions) -> Result<Self> {
        let store = target.store();
        if options.tree.batch_size == 0 || options.tree.metadata_bytes < 16384 {
            return Err(invalid("invalid preview limits"));
        }
        let dest = dest.map(destination::absolute).transpose()?;
        if let Some(path) = &mut options.tree.report_path {
            *path = std::path::absolute(&*path)?;
        }
        let log = if let Some(dir) = &options.progress {
            let disk = Disk::new(dir)?;
            let dir = disk.local_root().unwrap();
            options.progress = Some(dir.to_owned());
            check_scratch(store, dest.as_deref(), dir, true)?;
            let (key, selection) = target.binding()?;
            let bytes = |p: &Path| p.as_os_str().as_encoded_bytes().to_vec();
            let scope = hash(
                &encode(
                    1208,
                    &[
                        &store.location()?,
                        &selection,
                        &[
                            options.level as u8,
                            options.probe as u8,
                            dest.is_some() as u8,
                        ],
                        &dest.as_deref().map(bytes).unwrap_or_default(),
                        &options
                            .tree
                            .report_path
                            .as_deref()
                            .map(bytes)
                            .unwrap_or_default(),
                    ],
                ),
                None,
            )?;
            Some(audit::Log::preview(disk, key, &scope)?)
        } else {
            None
        };
        let source = audit::Source::new(store, log, AuditBudget::default());
        Ok(Self {
            target,
            dest,
            options,
            source,
            names: Names::default(),
            ready: false,
            version: None,
        })
    }
    /// Change the next pass limits in O(1), without changing the selected scope.
    pub fn set_budget(&mut self, budget: AuditBudget) {
        self.options.budget = Some(budget);
    }
    /// Consume the validated session in O(1). A paused or blocked report grants no authority.
    pub fn into_plan(self) -> Result<RestorePlan<'a, S>> {
        if !self.ready {
            return Err(invalid("no completed executable plan"));
        }
        Ok(RestorePlan(self))
    }
}
impl<S: ReadStore> Repository<S> {
    /// Start a tree preview in O(path length). Advance prepares the bounded external sort.
    pub fn dry_run_tree(
        &self,
        id: SnapshotId,
        dest: impl AsRef<Path>,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        DryRun::new(Target::Tree(self, id), Some(dest.as_ref()), options)
    }
    /// Select an immutable version and an exact new path in O(path length).
    pub fn dry_run_file(
        &self,
        version: Id,
        dest: impl AsRef<Path>,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        DryRun::new(Target::Version(self, version), Some(dest.as_ref()), options)
    }
    /// Plan a version without a destination writer. O(1) setup plus optional progress opening.
    pub fn dry_run_stream(&self, version: Id, options: DryRunOptions) -> Result<DryRun<'_, S>> {
        DryRun::new(Target::Version(self, version), None, options)
    }
    /// Prepare a named application stream in O(name length). No path interpretation.
    pub fn dry_run_named(
        &self,
        id: SnapshotId,
        name: &str,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        DryRun::new(Target::Named(self, id, name.to_owned()), None, options)
    }
}
impl<S: ReadStore> Reader<S> {
    /// Select a granted version and exact output in O(path length). Advance checks the grant.
    pub fn dry_run_file(
        &self,
        ordinal: u64,
        version: Id,
        dest: impl AsRef<Path>,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        DryRun::new(
            Target::Grant(self, ordinal, version),
            Some(dest.as_ref()),
            options,
        )
    }
    /// Select a granted stream in O(1). No owner index or recovery key is used.
    pub fn dry_run_stream(
        &self,
        ordinal: u64,
        version: Id,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        DryRun::new(Target::Grant(self, ordinal, version), None, options)
    }
}
impl<S: ReadStore> SnapshotView<'_, S> {
    /// Select one exact snapshot path. O(path length + selected deliveries) setup.
    pub fn dry_run_file(
        &self,
        path: &str,
        dest: impl AsRef<Path>,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        filesystem::validate_path(path)?;
        self.preview_named(path, Some(dest.as_ref()), options)
    }
    /// Select one opaque name. O(name length + selected deliveries) setup.
    pub fn dry_run_stream(&self, name: &str, options: DryRunOptions) -> Result<DryRun<'_, S>> {
        self.preview_named(name, None, options)
    }
    fn preview_named(
        &self,
        name: &str,
        dest: Option<&Path>,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        let target = self.preview_target(name);
        DryRun::new(target, dest, options)
    }
}
impl<S: ReadStore> Salvage<S> {
    /// Plan selected candidates, or all non-directory candidates with None.
    /// O(k log(n+1)) selection work and O(k) IDs for k of n candidates.
    pub fn dry_run_extract(
        &self,
        selected: Option<&[Id]>,
        dest: impl AsRef<Path>,
        options: DryRunOptions,
    ) -> Result<DryRun<'_, S>> {
        let ids = match selected {
            Some(ids) => ids.to_vec(),
            None => self
                .entries()
                .filter(|e| {
                    !e.manifest
                        .as_ref()
                        .and_then(|m| m.entry.as_ref())
                        .is_some_and(|e| e.kind == EntryKind::Directory)
                })
                .map(|e| e.version)
                .collect(),
        };
        let mut unique = BTreeSet::new();
        if ids.is_empty()
            || ids
                .iter()
                .any(|id| !unique.insert(*id) || self.selected(id).is_err())
        {
            return Err(invalid("invalid salvage selection"));
        }
        DryRun::new(Target::Salvage(self, ids), Some(dest.as_ref()), options)
    }
}
type Emit<'a> = dyn FnMut(DryRunEvent) -> Result<()> + 'a;
