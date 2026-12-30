//! Scoped diagnostics. Only the original strict verifier can issue a receipt.
use crate::{
    crypto::{hash, random_id},
    file::Manifest,
    index::{BLOCKS, CATALOG, Roots, Tree, VERSIONS},
    record::{array, decode},
    *,
};
use std::{path::Path, time::SystemTime};

// Only internal read adapters can opt in to full-object reconstruction.
// An external ReadStore cannot supply a repair implementation to a strict pass.
pub struct Repair;

mod history;
mod store;
pub use history::InventoryReport;
pub(crate) use store::Source;

/// A file is addressed by its immutable version. A file block contains a logical byte offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditTarget {
    Block(Id),
    FileBlock { version: Id, offset: u64 },
    File(Id),
    Snapshot(SnapshotId),
    Metadata,
    Indexes,
    Navigation(SnapshotId),
    Journal,
    Parity,
    Repository,
}

/// Only recoverability permits parity reconstruction. All levels leave storage untouched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuditLevel {
    Structure,
    #[default]
    Integrity,
    Recoverability,
}

/// Uniform draws without replacement. Sampling replaces the repository-wide traversal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditSample {
    Blocks(usize),
    Versions(usize),
}

/// Select a level and optional repository sample or independent decoder exercise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuditOptions {
    pub level: AuditLevel,
    pub sample: Option<AuditSample>,
    pub simulate_loss: bool,
}
impl AuditOptions {
    /// Select k distinct block identities in O(1). The subsequent draw scans the block index.
    pub fn sample(k: usize) -> Self {
        Self {
            sample: Some(AuditSample::Blocks(k)),
            ..Self::default()
        }
    }
    fn validate(self, t: AuditTarget) -> Result<()> {
        if self.simulate_loss
            && (self.level != AuditLevel::Recoverability
                || !matches!(t, AuditTarget::Parity | AuditTarget::Repository)
                || self.sample.is_some())
            || self.sample.is_some()
                && (t != AuditTarget::Repository || self.level == AuditLevel::Structure)
            || matches!(
                self.sample,
                Some(AuditSample::Blocks(0) | AuditSample::Versions(0))
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "inapplicable audit options",
            ));
        }
        Ok(())
    }
}

/// Upper bounds for fresh source reads in one pass. A full GET reserves MAX_OBJECT.
/// Provider retries and directory listings are outside these adapter-level limits.
#[derive(Clone, Copy, Debug)]
pub struct AuditBudget {
    pub requests: u64,
    pub bytes: u64,
}
impl Default for AuditBudget {
    /// Use unlimited adapter reads and payload bytes in O(1).
    fn default() -> Self {
        Self {
            requests: u64::MAX,
            bytes: u64::MAX,
        }
    }
}

/// Successful response bytes exclude HTTP headers. Attempts include failed reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuditTraffic {
    pub gets: u64,
    pub ranges: u64,
    /// Adapter errors. A missing full object returns None and is counted separately.
    pub failed: u64,
    pub absent: u64,
    pub bytes: u64,
    pub replayed_bytes: u64,
    pub protection_lookups: u64,
}

/// Completion concerns only the selected evidence. Inspect incidents and coverage separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditStatus {
    Complete,
    Paused,
    BudgetTooSmall,
    Incomplete(io::ErrorKind),
}

/// Evidence about original bytes within the selected scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginalState {
    Checked,
    Damaged,
    Inconclusive,
}
/// Recovery is separate from coverage. A recovered range cannot attest a whole file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryState {
    NotAttempted,
    Verified,
    SearchIncomplete,
    Unavailable,
}
/// Evidence for the stated target, never a strict verification receipt. Counts are cumulative
/// for the logical traversal. Traffic describes only the current invocation.
#[derive(Debug)]
pub struct AuditReport {
    pub target: AuditTarget,
    pub options: AuditOptions,
    pub snapshot: Snapshot,
    pub location: Id,
    pub started: SystemTime,
    pub ended: SystemTime,
    pub status: AuditStatus,
    pub originals: OriginalState,
    pub restoration: RecoveryState,
    /// Independent of an optional protection inspection.
    pub logical_complete: bool,
    pub opening: Vec<Incident>,
    pub recovery: Option<IntegrityReport>,
    pub parity: Option<IntegrityReport>,
    pub recalculated_groups: u64,
    pub simulated_groups: u64,
    pub publications: u64,
    pub snapshots: u64,
    pub versions: u64,
    pub blocks: u64,
    pub logical_bytes: u64,
    pub index_rows: u64,
    pub population: u64,
    pub selected: Vec<Id>,
    pub unreadable: u64,
    pub selection_traffic: AuditTraffic,
    pub traffic: AuditTraffic,
    /// First source key with a failed read or failed segment authentication, if known.
    pub first_damage: Option<(String, Damage)>,
    /// Authenticated file prefix staged for a pending final ordered digest.
    pub staged_bytes: u64,
}
impl AuditReport {
    pub(crate) fn new(
        snapshot: Snapshot,
        location: Id,
        target: AuditTarget,
        options: AuditOptions,
    ) -> Self {
        let now = SystemTime::now();
        Self {
            snapshot,
            location,
            target,
            options,
            started: now,
            ended: now,
            status: AuditStatus::Paused,
            originals: OriginalState::Inconclusive,
            restoration: RecoveryState::NotAttempted,
            logical_complete: false,
            opening: vec![],
            recovery: None,
            parity: None,
            recalculated_groups: 0,
            simulated_groups: 0,
            publications: 0,
            snapshots: 0,
            versions: 0,
            blocks: 0,
            logical_bytes: 0,
            index_rows: 0,
            population: 0,
            selected: vec![],
            unreadable: 0,
            selection_traffic: AuditTraffic::default(),
            traffic: AuditTraffic::default(),
            first_damage: None,
            staged_bytes: 0,
        }
    }
    fn finish(&mut self, src: &Source<'_>, result: Result<()>) -> Result<()> {
        self.ended = SystemTime::now();
        self.traffic = src.traffic()?;
        self.first_damage = src.damage()?;
        self.status = match result {
            Ok(()) => AuditStatus::Complete,
            Err(e) if src.paused()? && e.kind() == io::ErrorKind::WouldBlock => {
                if self.traffic.gets + self.traffic.ranges == 0 {
                    AuditStatus::BudgetTooSmall
                } else {
                    AuditStatus::Paused
                }
            }
            Err(e) => AuditStatus::Incomplete(e.kind()),
        };
        let evidence = self.recovery.iter().chain(self.parity.iter());
        let damaged = evidence
            .clone()
            .flat_map(|r| &r.incidents)
            .chain(&self.opening)
            .any(|i| i.damage != Damage::Unreadable)
            || self
                .first_damage
                .as_ref()
                .is_some_and(|(_, d)| *d != Damage::Unreadable);
        self.originals = if damaged {
            OriginalState::Damaged
        } else if self.status == AuditStatus::Complete
            && self.first_damage.is_none()
            && !evidence.clone().any(|e| {
                !e.incidents.is_empty()
                    || !e.gaps.is_empty()
                    || e.protection == ProtectionStatus::Incomplete
            })
        {
            OriginalState::Checked
        } else {
            OriginalState::Inconclusive
        };
        if self.options.level == AuditLevel::Recoverability
            && evidence
                .clone()
                .any(|e| !e.incidents.is_empty() || e.search_incomplete)
        {
            self.restoration = if evidence.clone().any(|e| e.search_incomplete)
                || matches!(
                    self.status,
                    AuditStatus::Paused | AuditStatus::BudgetTooSmall
                ) {
                RecoveryState::SearchIncomplete
            } else if (self.logical_complete
                || self.target == AuditTarget::Parity && self.status == AuditStatus::Complete)
                && evidence.clone().any(|e| {
                    e.incidents.iter().any(|i| {
                        matches!(
                            i.resolution,
                            Resolution::Reconstructed | Resolution::Replica | Resolution::Reread
                        )
                    })
                })
            {
                RecoveryState::Verified
            } else if !self.logical_complete && self.status != AuditStatus::Complete {
                RecoveryState::Unavailable
            } else {
                RecoveryState::NotAttempted
            };
        }
        if src.location()? != self.location {
            return Err(invalid("audit storage identity changed"));
        }
        Ok(())
    }
}

impl<S: ReadStore> Repository<S> {
    /// Authenticate a scoped view without writing the source. Check the returned status and
    /// incidents. O(bytes visited) plus index probes and sorting for global consistency checks.
    pub fn audit(&self, target: AuditTarget, options: AuditOptions) -> Result<AuditReport> {
        self.audit_inner(target, options, None, AuditBudget::default())
    }
    /// Resume this exact audit using a dedicated private directory outside the repository.
    /// O(new response bytes) network payload plus local replay, O(observed bytes) encrypted disk.
    /// Use a fresh directory for a fresh observation. Inspect status before relying on any counts.
    pub fn audit_pass(
        &self,
        target: AuditTarget,
        options: AuditOptions,
        directory: impl AsRef<Path>,
        budget: AuditBudget,
    ) -> Result<AuditReport> {
        self.audit_inner(target, options, Some(directory.as_ref()), budget)
    }
    fn audit_inner(
        &self,
        target: AuditTarget,
        options: AuditOptions,
        directory: Option<&Path>,
        budget: AuditBudget,
    ) -> Result<AuditReport> {
        options.validate(target)?;
        let mut r = AuditReport::new(self.head, self.store.location()?, target, options);
        r.opening = self.opening.clone();
        let log = directory
            .map(|p| store::Log::open(self, p, &mut r))
            .transpose()?;
        let seed = log.as_ref().map_or_else(random_id, |l| l.seed);
        let source = Source::new(&self.store, log, budget);
        let repo = self.on_store(source)?;
        let logical = if target == AuditTarget::Parity {
            Ok(())
        } else if options.level == AuditLevel::Recoverability {
            // A scoped recovery report can never satisfy healthy().
            let scope = if matches!(
                target,
                AuditTarget::File(_) | AuditTarget::FileBlock { .. } | AuditTarget::Block(_)
            ) {
                CheckScope::File
            } else {
                CheckScope::Tree
            };
            match repo.with_recovery(scope, None, |view| run(view, &repo.store, &mut r, seed)) {
                Ok(((), evidence)) => {
                    r.recovery = Some(evidence);
                    Ok(())
                }
                Err(e) => {
                    r.recovery = Some(*e.report);
                    Err(e.cause)
                }
            }
        } else {
            run(&repo, &repo.store, &mut r, seed)
        };
        r.logical_complete = logical.is_ok() && target != AuditTarget::Parity;
        // A corrupt logical object does not hide an independently inspectable
        // protection margin. Never keep issuing reads after a pause or outage.
        let inspect = matches!(target, AuditTarget::Parity | AuditTarget::Repository)
            && options.sample.is_none()
            && logical.as_ref().err().is_none_or(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidData
                        | io::ErrorKind::UnexpectedEof
                )
            });
        let parity = if inspect {
            match repo.scrub_parity(&mut r) {
                Ok(((), evidence)) => {
                    r.parity = Some(evidence);
                    Ok(())
                }
                Err(e) => {
                    r.parity = Some(*e.report);
                    Err(e.cause)
                }
            }
        } else {
            Ok(())
        };
        let result = logical.and(parity);
        r.finish(&repo.store, result)?;
        Ok(r)
    }
    /// Enumerate distinct block identities from the authenticated V3 index in key order.
    /// O(rows) plus run merging with a cursor per run. Callback errors stop the scan.
    pub fn visit_blocks(&self, mut visit: impl FnMut(Id) -> Result<()>) -> Result<()> {
        Tree::new(self, BLOCKS)?.scan(&self.store, None, |id, _| {
            visit(id)?;
            Ok(true)
        })
    }
}

fn run<S: ReadStore>(
    repo: &Repository<S>,
    source: &Source<'_>,
    r: &mut AuditReport,
    seed: Id,
) -> Result<()> {
    use AuditTarget::*;
    let deep = r.options.level != AuditLevel::Structure;
    if let Some(sample) = r.options.sample {
        return sample_items(repo, source, r, sample, seed);
    }
    match r.target {
        Block(id) => block(repo, &Tree::new(repo, BLOCKS)?, id, r),
        File(id) | FileBlock { version: id, .. } => {
            let cap = repo.key_for(&id)?;
            let m = Manifest::load(&repo.store, &repo.head.repository, id, &cap, None)?;
            if let FileBlock { offset, .. } = r.target
                && deep
            {
                let (part, n) = locate(&repo.store, &repo.head.repository, &m, offset)?;
                let data = file::chunk(&repo.store, &repo.head.repository, &part, None)?;
                let id = hash(&data, Some(repo.owner.derive(b"DEDUP001")?.as_ref()))?;
                let indexed = Tree::new(repo, BLOCKS)?.get(&repo.store, &id)?;
                if indexed.as_deref() != Some(&*part) || n != data.len() as u64 {
                    return Err(invalid("wrong file block"));
                }
                r.logical_bytes = n;
                r.blocks = 1;
                return Ok(());
            }
            if matches!(r.target, File(_)) && deep && source.log.is_some() {
                source.stage(repo, &m, r)?;
            }
            version(&repo.store, &repo.head.repository, m, r)
        }
        Snapshot(id) => {
            let info = repo.snapshot_info_raw(id)?;
            browse::checked_entries(repo, info, BrowseOptions::default(), |m| {
                version(&repo.store, &repo.head.repository, m, r)
            })?;
            r.snapshots = 1;
            Ok(())
        }
        Navigation(id) => {
            r.index_rows = browse::check_navigation(repo, repo.snapshot_info_raw(id)?, deep)?;
            r.snapshots = 1;
            Ok(())
        }
        Metadata => history::metadata(repo, r),
        Indexes | Journal => history::check(repo, r),
        Repository => {
            history::check(repo, r)?;
            if !deep {
                return history::metadata(repo, r);
            }
            repo.verify_with_progress(1, |p| {
                // Intra-file notifications include bytes awaiting the final digest.
                if p.versions > r.versions {
                    r.versions = p.versions;
                    r.logical_bytes = p.logical_bytes;
                }
                r.blocks = p.blocks;
                Ok(())
            })
            .map(|v| {
                r.snapshots = v.snapshots();
                r.versions = v.versions();
                r.blocks = v.blocks();
                r.logical_bytes = v.logical_bytes();
            })
        }
        Parity => unreachable!(),
    }
}

fn block<S: ReadStore>(
    repo: &Repository<S>,
    tree: &Tree,
    id: Id,
    r: &mut AuditReport,
) -> Result<()> {
    let part = tree
        .get(&repo.store, &id)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    pack::Reference::parse(&part)?;
    if r.options.level != AuditLevel::Structure {
        let data = file::chunk(&repo.store, &repo.head.repository, &part, None)?;
        if hash(&data, Some(repo.owner.derive(b"DEDUP001")?.as_ref()))? != id {
            return Err(invalid("wrong block identity"));
        }
        add(&mut r.logical_bytes, data.len() as u64)?;
    }
    r.blocks += 1;
    Ok(())
}
fn add(n: &mut u64, amount: u64) -> Result<()> {
    *n = n
        .checked_add(amount)
        .ok_or_else(|| invalid("audit counter overflow"))?;
    Ok(())
}
fn version(store: &impl ReadStore, repo: &Id, m: Manifest, r: &mut AuditReport) -> Result<()> {
    let deep = r.options.level != AuditLevel::Structure;
    if let AuditTarget::FileBlock { offset, .. } = r.target {
        let part = locate(store, repo, &m, offset)?;
        pack::Reference::parse(&part.0)?;
        if deep {
            let bytes = file::chunk(store, repo, &part.0, None)?;
            if bytes.len() as u64 != part.1 {
                return Err(invalid("wrong block length"));
            }
            r.logical_bytes = part.1;
        }
        r.blocks = 1;
        return Ok(());
    }
    if !deep || r.target == AuditTarget::Metadata {
        pack::walk(
            store,
            repo,
            m.depth,
            m.refs(),
            (0, m.info.size),
            &mut |part, _| {
                pack::Reference::parse(part)?;
                Ok(())
            },
        )?;
    } else {
        let limits = if matches!(r.target, AuditTarget::File(_)) {
            Parallelism {
                workers: 1,
                queue_bytes: codec::MAX,
            }
        } else {
            Parallelism::default()
        };
        let info = file::restore_manifest(store, repo, m, io::sink(), limits, |_, _| Ok(()))?;
        add(&mut r.logical_bytes, info.size)?;
    }
    r.versions += 1;
    Ok(())
}
fn locate(
    store: &impl ReadStore,
    repo: &Id,
    m: &Manifest,
    offset: u64,
) -> Result<(crypto::Plain, u64)> {
    if offset >= m.info.size {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bounds = (0, m.info.size);
    let mut page = None;
    for depth in (0..=m.depth).rev() {
        let refs = page
            .as_ref()
            .map_or(m.refs(), |v: &crypto::Plain| v.as_slice());
        let rows = pack::entries(refs, depth, bounds)?;
        let i = rows.partition_point(|row| pack::end(row) <= offset);
        bounds = (
            if i == 0 {
                bounds.0
            } else {
                pack::end(&rows[i - 1])
            },
            pack::end(&rows[i]),
        );
        let part = &rows[i][8..];
        if depth == 0 {
            return Ok((zeroize::Zeroizing::new(part.to_vec()), bounds.1 - bounds.0));
        }
        page = Some(pack::read(store, repo, pack::PAGE, part, None)?);
    }
    Err(invalid("missing file extent"))
}

// Reservoir sampling. Rejection avoids bias when the population is not
// a power of two. The campaign seed fixes the draw across process restarts.
fn draw(seed: &Id, counter: &mut u64, n: u64) -> Result<u64> {
    loop {
        let h = hash(&counter.to_be_bytes(), Some(seed))?;
        add(counter, 1)?;
        let x = u64::from_be_bytes(array(&h[..8])?);
        if x >= n.wrapping_neg() % n {
            return Ok(x % n);
        }
    }
}
fn sample_items<S: ReadStore>(
    repo: &Repository<S>,
    source: &Source<'_>,
    r: &mut AuditReport,
    sample: AuditSample,
    seed: Id,
) -> Result<()> {
    let (table, k) = match sample {
        AuditSample::Blocks(k) => (BLOCKS, k as u64),
        AuditSample::Versions(k) => (VERSIONS, k as u64),
    };
    let tree = Tree::new(repo, table)?;
    let mut counter = 0;
    let selection = tree.scan(&repo.store, None, |id, part| {
        if table == VERSIONS {
            let m = Manifest::load(&repo.store, &repo.head.repository, id, part, None)?;
            if m.info.entry.is_some_and(|e| e.kind == EntryKind::Directory) {
                return Ok(true);
            }
        }
        add(&mut r.population, 1)?;
        if r.population <= k {
            r.selected.push(id)
        } else {
            let i = draw(&seed, &mut counter, r.population)?;
            if i < k {
                r.selected[i as usize] = id
            }
        }
        Ok(true)
    });
    r.selection_traffic = source.traffic()?;
    selection?;
    let mut first = None;
    for i in 0..r.selected.len() {
        let id = r.selected[i];
        let result = if table == BLOCKS {
            block(repo, &tree, id, r)
        } else {
            (|| {
                let cap = tree
                    .get(&repo.store, &id)?
                    .ok_or_else(|| invalid("missing sampled version"))?;
                let m = Manifest::load(&repo.store, &repo.head.repository, id, &cap, None)?;
                version(&repo.store, &repo.head.repository, m, r)
            })()
        };
        if let Err(e) = result {
            if source.paused()? {
                return Err(e);
            }
            r.unreadable += 1;
            first.get_or_insert(e);
        }
    }
    first.map_or(Ok(()), Err)
}

impl<S: ReadStore> Reader<S> {
    /// Audit one granted version, one of its blocks or the metadata in this grant.
    /// O(grant size + selected bytes) work and bounded buffers. No owner indexes or parity.
    pub fn audit(
        &self,
        ordinal: u64,
        target: AuditTarget,
        level: AuditLevel,
    ) -> Result<AuditReport> {
        if !matches!(
            target,
            AuditTarget::File(_) | AuditTarget::FileBlock { .. } | AuditTarget::Metadata
        ) || level == AuditLevel::Recoverability
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let source = Source::new(&self.store, None, AuditBudget::default());
        let location = source.location()?;
        let (caps, head) = self
            .envelope_from(&source, ordinal)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let mut r = AuditReport::new(
            head,
            location,
            target,
            AuditOptions {
                level,
                ..AuditOptions::default()
            },
        );
        let result = (|| {
            for cap in caps.chunks_exact(pack::WIDTH) {
                let id = pack::version(cap)?;
                if let AuditTarget::File(want) | AuditTarget::FileBlock { version: want, .. } =
                    target
                    && id != want
                {
                    continue;
                }
                let m = Manifest::load(&source, &self.key.repo, id, cap, None)?;
                version(&source, &self.key.repo, m, &mut r)?;
                if target != AuditTarget::Metadata {
                    return Ok(());
                }
            }
            if target != AuditTarget::Metadata {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        })();
        r.logical_complete = result.is_ok();
        r.finish(&source, result)?;
        Ok(r)
    }
}
