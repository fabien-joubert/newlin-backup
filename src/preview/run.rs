use super::*;
use browse::TreeRow;

struct Pass<'a> {
    options: &'a DryRunOptions,
    dest: Option<&'a Path>,
    scratch: Option<PathBuf>,
    output: Option<usize>,
    report_volume: Option<usize>,
    report: DryRunReport,
    names: &'a mut Names,
    emit: &'a mut Emit<'a>,
    version: &'a mut Option<Id>,
}

impl<S: ReadStore> DryRun<'_, S> {
    /// Run one pass, delivering progress before any validated entries. A new
    /// pass recomputes local decisions and reuses authenticated observations.
    /// O(n log(n+1)) tree comparisons with scratch, plus O(bytes) for Full.
    /// Without scratch, explicit rescans can require a scan per bounded batch.
    /// Observer errors abort the pass. Only a ready report permits execution.
    pub fn advance(
        &mut self,
        mut emit: impl FnMut(DryRunEvent) -> Result<()>,
    ) -> Result<DryRunReport> {
        self.ready = false;
        self.version = None;
        self.names = Names::default();
        let store = self.target.store();
        let dest = self.dest.as_deref();
        let opts = &self.options;
        let budget = opts.budget.unwrap_or_else(|| {
            if opts.level == DryRunLevel::Fast && store.remote_namespace().is_some() {
                AuditBudget {
                    requests: 10_000,
                    bytes: 1 << 30,
                }
            } else {
                AuditBudget::default()
            }
        });
        let scratch = if opts.tree.temporary {
            let path = std::env::temp_dir().canonicalize();
            match path {
                Ok(p) => {
                    check_scratch(store, dest, &p, false)?;
                    Some(p)
                }
                Err(_) if opts.tree.allow_rescans => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        if let Some(p) = &opts.progress {
            check_scratch(store, dest, &p.canonicalize()?, true)?;
        }
        let limited = budget.requests != u64::MAX || budget.bytes != u64::MAX;
        self.source
            .next_pass(budget, if limited { scratch.clone() } else { None })?;
        let cancelled = std::cell::Cell::new(false);
        let mut observe = |event| emit(event).inspect_err(|_| cancelled.set(true));
        let mut pass = Pass {
            options: opts,
            dest,
            scratch,
            output: None,
            report_volume: None,
            report: DryRunReport {
                level: opts.level,
                ..Default::default()
            },
            names: &mut self.names,
            emit: &mut observe,
            version: &mut self.version,
        };
        (pass.emit)(DryRunEvent::Progress(0))?;
        pass.inspect(
            store,
            matches!(self.target, Target::Tree(..)),
            matches!(self.target, Target::Salvage(..)),
        )?;
        let result = pass.scan(&self.target, &self.source);
        pass.report.traffic = self.source.traffic()?;
        if cancelled.get() {
            result?;
            return Err(io::Error::other("observer cancelled"));
        }
        if self.source.paused()? {
            pass.report.status = if self.source.lost_prefix()?
                || (pass.report.traffic.gets == 0 && pass.report.traffic.ranges == 0)
            {
                DryRunStatus::BudgetTooSmall
            } else {
                DryRunStatus::Paused
            };
        } else {
            if let Err(e) = result {
                if matches!(self.target, Target::Tree(..)) && !self.source.interrupted() {
                    pass.report.failure = Some(e.kind());
                    return Ok(pass.report);
                }
                return Err(e);
            }
            if self.source.interrupted() {
                return Err(invalid("unavailable preview progress"));
            }
            pass.report.capacity(pass.emit)?;
            pass.report.status = DryRunStatus::Complete;
        }
        self.ready = pass.report.is_ready();
        Ok(pass.report)
    }
}

impl Pass<'_> {
    fn issue(&mut self, issue: PlanIssue, block: bool) -> Result<()> {
        self.report.blockers += u64::from(block);
        (self.emit)(DryRunEvent::Issue(issue))
    }
    fn inspect(&mut self, store: &impl ReadStore, tree: bool, salvage: bool) -> Result<()> {
        let Some(dest) = self.dest else { return Ok(()) };
        let parent = dest.parent().ok_or_else(|| invalid("missing parent"))?;
        let existing = tree && dest.is_dir() && !dest.is_symlink();
        let volume = if existing { dest } else { parent };
        self.output = Some(self.report.volume(volume));
        if let Some(issue) = destination::inspect(store, dest, tree)? {
            self.issue(issue, true)?;
        }
        self.report_volume = self.output;
        if (tree && !existing) || salvage {
            self.report.volumes[self.output.unwrap()].entries += 1;
        }
        if tree && let Some(p) = &self.options.tree.report_path {
            if destination::inside_new_root(dest, p) {
                return Ok(());
            }
            match absolute(p) {
                Ok(p) => {
                    self.report_volume = Some(self.report.volume(p.parent().unwrap()));
                    if let Some(issue) = destination::inspect(store, &p, false)? {
                        self.issue(issue, true)?;
                    }
                }
                Err(e) => self.issue(PlanIssue::Unavailable(p.clone(), e.kind()), true)?,
            }
        }
        Ok(())
    }
    fn browse(&self) -> BrowseOptions {
        BrowseOptions {
            sort_bytes: self.options.tree.metadata_bytes,
            temporary: self.scratch.is_some(),
            verify_manifests: self.options.level != DryRunLevel::Fast,
            ..Default::default()
        }
    }
    fn record(&mut self, entry: PlannedEntry) -> Result<()> {
        if entry.kind == Some(EntryKind::Directory) {
            self.report.directories += 1;
        } else {
            self.report.files += 1;
            if let Some(n) = entry.size {
                self.report.logical_bytes += u128::from(n);
            } else {
                self.report.unknown_sizes += 1;
            }
            self.report.verified_files += u64::from(entry.content_verified);
        }
        if matches!(entry.risk, PathRisk::Length | PathRisk::PossibleCollision) {
            self.report.risks += 1;
        }
        if let Some(i) = self.output {
            self.report.volumes[i].add(entry.size)?;
        }
        (self.emit)(DryRunEvent::Entry(entry))
    }
    fn evidence<T>(&mut self, result: IntegrityResult<T>) -> Result<T> {
        let (out, report) = match result {
            Ok((v, r)) => (Ok(v), r),
            Err(e) => (Err(e.cause), *e.report),
        };
        self.report.incidents.extend(report.incidents);
        self.report.recoveries.extend(report.recoveries);
        out
    }
    fn scan<S: ReadStore>(
        &mut self,
        target: &Target<'_, S>,
        meter: &audit::Source<'_>,
    ) -> Result<()> {
        let full = self.options.level == DryRunLevel::Full;
        let info = match target {
            Target::Tree(r, id) => {
                let repo = r.on_store(meter)?;
                let result =
                    repo.with_recovery(CheckScope::Tree, None, |view| self.tree(view, *id, meter));
                return self.evidence(result);
            }
            Target::Version(r, v) => {
                let repo = r.on_store(meter)?;
                self.report.manifests_checked = true;
                self.evidence(repo.with_recovery(CheckScope::File, None, |view| {
                    if full {
                        view.restore_raw(*v, io::sink(), Parallelism::default())
                    } else {
                        Ok(view.open_file(*v)?.into_manifest().info)
                    }
                }))?
            }
            Target::Grant(r, n, v) => {
                let scoped = Reader::for_salvage(
                    meter,
                    ReaderKey::from_secret(r.key.repo, r.key.secret())?,
                )?;
                self.report.manifests_checked = true;
                if full {
                    scoped.restore(*n, *v, io::sink())?
                } else {
                    scoped.open_file(*n, *v)?.into_manifest().info
                }
            }
            Target::Named(r, id, name) => {
                let repo = r.on_store(meter)?;
                let mut options = self.browse();
                options.verify_manifests = self.options.level == DryRunLevel::Metadata;
                let view = repo.browse(*id, options)?;
                self.named(&view, name, meter)?
            }
            Target::Scoped(r, id, g, name) => {
                let scoped = Reader::for_salvage(
                    meter,
                    ReaderKey::from_secret(r.key.repo, r.key.secret())?,
                )?;
                let view = scoped.browse(
                    *id,
                    &g.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
                    self.browse(),
                )?;
                if !view.matches_grants(g) {
                    return Err(invalid("changed selected grant"));
                }
                self.named(&view, name, meter)?
            }
            Target::Salvage(s, ids) => return self.salvage(s, ids, meter),
        };
        if meter.interrupted() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        *self.version = Some(info.version);
        let mut risk = PathRisk::NotApplicable;
        if let Some(dest) = self.dest {
            risk = PathRisk::Unchecked;
            if self.options.probe && self.report.blockers == 0 {
                self.probe_file(dest.parent().unwrap(), dest.file_name().unwrap())?;
                risk = PathRisk::Observed;
            }
        }
        self.record(PlannedEntry {
            version: info.version,
            kind: info.entry.as_ref().map(|e| e.kind),
            original: info.entry.map(|e| e.name),
            destination: self.dest.map(Path::to_owned),
            size: Some(info.size),
            risk,
            content_verified: full,
            error: None,
        })
    }
    fn probe_file(&mut self, parent: &Path, name: &std::ffi::OsStr) -> Result<()> {
        let trial = PrivateDir::new(parent)?;
        let result = disk::atomic(&trial.0.join(name), |_| Ok(()));
        trial.clean()?;
        result
    }
    fn named<S: ReadStore>(
        &mut self,
        view: &SnapshotView<'_, S>,
        name: &str,
        meter: &audit::Source<'_>,
    ) -> Result<FileInfo> {
        let (row, report) = view.preview_lookup(name, &mut |kind| {
            if meter.interrupted() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            (self.emit)(DryRunEvent::Fallback(kind))
        })?;
        let e = &row.entry;
        let file = self.dest.is_some();
        if e.kind
            != if file {
                EntryKind::File
            } else {
                EntryKind::Stream
            }
        {
            return Err(invalid("wrong selection type"));
        }
        self.report.indexed = report.indexed;
        self.report.sort = report.sort;
        self.report.incidents.extend(report.incidents);
        self.report.manifests_checked =
            report.manifests_checked || self.options.level == DryRunLevel::Full;
        if self.options.level == DryRunLevel::Full {
            view.extract_row(row, io::sink(), Some(&mut self.report))
        } else {
            let e = row.entry;
            Ok(FileInfo {
                version: e.version,
                size: e.size,
                entry: Some(e),
                metadata: Vec::new(),
            })
        }
    }
    fn tree<S: ReadStore>(
        &mut self,
        repo: &Repository<S>,
        id: SnapshotId,
        meter: &audit::Source<'_>,
    ) -> Result<()> {
        let (mut catalog, indexed) = browse::RestoreCatalog::preview(
            repo,
            id,
            self.browse(),
            self.options.tree.allow_rescans,
            meter,
            self.emit,
        )?;
        self.report.indexed = indexed;
        self.report.manifests_checked = !indexed;
        let full = self.options.level == DryRunLevel::Full;
        let dest = self.dest.unwrap();
        let mut seen = 0;
        if full {
            let session = repo.read_session(self.browse().read)?;
            catalog.walk(|row| {
                if let TreeRow::Child(e) = row {
                    if e.kind == EntryKind::File {
                        session.restore_entry(&e, io::sink())?;
                    }
                    seen += 1;
                }
                Ok(())
            })?;
        } else {
            seen = catalog.validated.unwrap_or_default();
        }
        if !gates::release(
            catalog.validated.is_some(),
            catalog.count(),
            seen,
            meter.interrupted(),
        ) {
            return Err(invalid("catalog not ready"));
        }
        if self.options.probe && self.report.blockers == 0 {
            let parent = if dest.is_dir() {
                dest
            } else {
                dest.parent().unwrap()
            };
            let trial = PrivateDir::new(parent)?;
            *self.names = Names::trial(self.options.tree.metadata_bytes, self.scratch.clone());
            let mut opts = self.options.tree.clone();
            opts.report_path = None;
            let result = filesystem::tree::restore(
                repo,
                id,
                &trial.0,
                opts,
                &mut |_| Ok(()),
                &mut catalog,
                filesystem::tree::Policy::Trial(self.names),
            );
            trial.clean()?;
            result?;
        }
        let mut risks = Risks::new(self.options.tree.metadata_bytes, catalog.count());
        let mut report_bytes = 0u128;
        catalog.walk(|row| {
            let TreeRow::Child(e) = row else {
                return Ok(());
            };
            self.names.digest = Names::accumulate(self.names.digest, &e)?;
            let to = self.names.path(&e.name)?;
            let risk = if self.options.probe && self.report.blockers == 0 {
                PathRisk::Observed
            } else {
                risks.check(dest, &e.name)
            };
            if to != e.name {
                self.report.changed += 1;
                report_bytes += (e.name.len() + to.len() + 160) as u128;
            }
            self.record(PlannedEntry {
                version: e.version,
                kind: Some(e.kind),
                original: Some(e.name),
                destination: Some(to.into()),
                risk,
                size: Some(e.size),
                content_verified: full && e.kind == EntryKind::File,
                error: None,
            })
        })?;
        if report_bytes > 0 {
            let v = &mut self.report.volumes[self.report_volume.unwrap()];
            v.report_bytes = report_bytes + 64;
            v.entries += 1;
        }
        self.report.sort = catalog.stats;
        if catalog.peak > 0
            && let Some(tmp) = &self.scratch
        {
            let i = self.report.volume(tmp);
            self.report.volumes[i].temporary_bytes = catalog.peak.into();
            self.report.volumes[i].live_sort_bytes = catalog.live.into();
        }
        Ok(())
    }
    fn salvage<S: ReadStore>(
        &mut self,
        s: &Salvage<S>,
        ids: &[Id],
        meter: &audit::Source<'_>,
    ) -> Result<()> {
        let full = self.options.level == DryRunLevel::Full;
        if !s.issues().is_empty() {
            self.issue(PlanIssue::InventoryGaps(s.issues().len()), false)?;
        }
        let mut rows = Vec::with_capacity(ids.len());
        let mut usable = 0;
        for &id in ids {
            let candidate = s.selected(&id)?;
            let result = if self.options.level == DryRunLevel::Fast {
                candidate
                    .manifest
                    .as_ref()
                    .map(|info| (info.size, info.entry.as_ref().map(|e| e.kind)))
                    .ok_or(io::ErrorKind::InvalidData)
            } else {
                s.inspect_candidate(meter, id, full, &mut self.report.recoveries)
                    .map(|info| (info.size, info.entry.map(|e| e.kind)))
                    .map_err(|e| e.kind())
            };
            if meter.interrupted() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            rows.push(result);
        }
        let dest = self.dest.unwrap();
        let probe = self.options.probe && self.report.blockers == 0;
        let trial = if probe {
            Some(PrivateDir::new(dest.parent().unwrap())?)
        } else {
            None
        };
        for (&version, result) in ids.iter().zip(rows) {
            let name = libsodium_rs::utils::bin2hex(&version);
            let (size, kind, error) = match result {
                Ok((size, Some(EntryKind::Directory))) => (
                    Some(size),
                    Some(EntryKind::Directory),
                    Some(io::ErrorKind::InvalidInput),
                ),
                Ok((size, kind)) => (Some(size), kind, None),
                Err(kind) => (None, None, Some(kind)),
            };
            if let Some(e) = error {
                self.report.unreadable += 1;
                self.issue(PlanIssue::Unreadable(version, e), false)?;
            } else {
                usable += 1;
                if let Some(trial) = &trial {
                    disk::atomic(&trial.0.join(&name), |_| Ok(()))?;
                }
            }
            self.record(PlannedEntry {
                version,
                kind,
                original: s
                    .selected(&version)?
                    .manifest
                    .as_ref()
                    .and_then(|f| f.entry.as_ref())
                    .map(|e| e.name.clone()),
                destination: Some(name.into()),
                risk: if probe && error.is_none() {
                    PathRisk::Observed
                } else {
                    PathRisk::Unchecked
                },
                size,
                content_verified: full && error.is_none(),
                error,
            })?;
        }
        if let Some(trial) = trial {
            trial.clean()?;
        }
        self.report.manifests_checked = self.report.unreadable == 0;
        if usable == 0 {
            self.report.blockers += 1;
        }
        Ok(())
    }
}

// Bounded Bloom filter. False positives are warnings, never rename instructions.
struct Risks {
    bits: Vec<u8>,
}
impl Risks {
    fn new(limit: usize, count: u64) -> Self {
        // Aim for sixteen bits per entry, capped by the caller's budget.
        let bytes = count.clamp(32, 8 << 20) as usize * 2;
        Self {
            bits: vec![0; limit.min(bytes)],
        }
    }
    fn check(&mut self, root: &Path, path: &str) -> PathRisk {
        let mut possible = true;
        if let Ok(digest) = hash(path.to_lowercase().as_bytes(), None) {
            for b in digest.chunks_exact(4).take(4) {
                let bit =
                    u32::from_be_bytes(b.try_into().unwrap()) as usize % (self.bits.len() * 8);
                possible &= self.bits[bit / 8] & (1 << (bit % 8)) != 0;
                self.bits[bit / 8] |= 1 << (bit % 8);
            }
        }
        if path.split('/').any(|part| part.len() > 255)
            || root.as_os_str().len() + path.len() + 74
                >= if cfg!(target_os = "linux") {
                    4096
                } else if cfg!(windows) {
                    260
                } else {
                    1024
                }
        {
            PathRisk::Length
        } else if possible || !path.is_ascii() {
            PathRisk::PossibleCollision
        } else {
            PathRisk::Unchecked
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn in_flight_reservations_cannot_overspend() -> Result<()> {
        struct Waiting(Barrier);
        impl ReadStore for Waiting {
            fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
                if name == "first" {
                    self.0.wait();
                    self.0.wait();
                }
                Ok(Some(vec![1]))
            }
            fn location(&self) -> Result<Id> {
                Ok([7; 32])
            }
        }
        let store = Waiting(Barrier::new(2));
        for budget in [
            AuditBudget {
                requests: 2,
                bytes: MAX_OBJECT as u64,
            },
            AuditBudget {
                requests: 1,
                bytes: u64::MAX,
            },
        ] {
            let source = audit::Source::new(&store, None, budget);
            std::thread::scope(|scope| {
                let first = scope.spawn(|| source.get("first"));
                store.0.wait();
                let second = source.get("second");
                store.0.wait();
                assert_eq!(second.unwrap_err().kind(), io::ErrorKind::WouldBlock);
                assert_eq!(first.join().unwrap().unwrap(), Some(vec![1]));
            });
            assert!(source.paused()?);
            assert_eq!(source.traffic()?.gets, 1);
            assert_eq!(source.traffic()?.bytes, 1);
        }
        Ok(())
    }
}
