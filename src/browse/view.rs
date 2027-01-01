use super::*;
use crypto::{Key, hash};
use std::io::Write;

/// A read-only selection. Global navigation pages are never opened for a grant.
pub struct SnapshotView<'a, S> {
    source: Source<'a, S>,
    id: SnapshotId,
    options: BrowseOptions,
    cursor: Key,
    scope: Id,
    index: Option<pages::Index>,
    index_error: Option<io::ErrorKind>,
}
enum Source<'a, S> {
    Owner(&'a Repository<S>, SnapshotInfo),
    Grants(&'a Reader<S>, Vec<(u64, Snapshot)>),
}

/// Evidence for a name in this view. Absence is scoped to the authorized selection.
#[derive(Debug)]
pub enum PathLookup {
    Found(SnapshotEntry),
    Absent,
    Ambiguous,
    /// An authenticated candidate is suitable for explicit version recovery only.
    Indeterminate {
        candidate: Option<SnapshotEntry>,
        grant: Option<u64>,
        cause: io::ErrorKind,
    },
}
/// Evidence about one traversal. A paused traversal has not established completeness.
#[derive(Debug, Default)]
pub struct BrowseReport {
    pub accepted: u64,
    pub complete: bool,
    pub indexed: bool,
    pub manifests_checked: bool,
    pub index_error: Option<io::ErrorKind>,
    pub sort: SortStats,
    pub incidents: Vec<Incident>,
}
/// Direct children and an optional exclusive continuation. An exact full page
/// may require an empty final request to prove completion.
#[derive(Debug)]
pub struct BrowsePage {
    pub entries: Vec<SnapshotEntry>,
    pub next: Option<Vec<u8>>,
    pub report: BrowseReport,
}
/// Borrowed logical position for a single visit. Save it with the accepted result.
pub struct BrowsePosition<'a> {
    secret: &'a Id,
    aad: &'a [u8],
    key: &'a [u8],
}
impl BrowsePosition<'_> {
    /// Encrypt the exclusive resume key on demand in O(name bytes) work and space.
    /// The token grants no access and cannot prove freshness.
    pub fn cursor(&self) -> Result<Vec<u8>> {
        crypto::seal(self.secret, self.aad, self.key)
    }
}

impl<S: ReadStore> Repository<S> {
    /// Select a snapshot and authenticate its optional directory. O(journal distance)
    /// chain work plus a header lookup and bounded root probes. Missing indexes use V5.
    pub fn browse(&self, id: SnapshotId, options: BrowseOptions) -> Result<SnapshotView<'_, S>> {
        options.check()?;
        let (info, publication) =
            self.read_recovering(|repo| Ok((repo.snapshot_info_raw(id)?, origin(repo, id)?)))?;
        let root = pages::Binding::new(&self.owner, info, publication)?
            .load(&self.store, options.read.cache_bytes);
        let index_error = root.as_ref().err().map(io::Error::kind);
        Ok(SnapshotView {
            source: Source::Owner(self, info),
            id,
            options,
            cursor: self.owner.derive(b"PATHCUR1")?,
            scope: hash(&publication.to_bytes(), None)?,
            index: root.unwrap_or(None),
            index_error,
        })
    }
}
impl<S: ReadStore> Reader<S> {
    /// Select only the requested signed deliveries. O(g log(g+1)) ordinal sorting
    /// and O(g) saved positions for g deliveries. No global snapshot index is read.
    pub fn browse(
        &self,
        id: SnapshotId,
        ordinals: &[u64],
        options: BrowseOptions,
    ) -> Result<SnapshotView<'_, S>> {
        options.check()?;
        let mut ordinals = ordinals.to_vec();
        ordinals.sort_unstable();
        ordinals.dedup();
        if ordinals.is_empty() || ordinals[0] == 0 {
            return Err(invalid("missing grant selection"));
        }
        let mut scope = hash(
            &encode(1010, &[&self.key.repo, &self.key.recipient()?.identity()?]),
            None,
        )?;
        let mut grants = Vec::new();
        for n in ordinals {
            let (_, pin) = self
                .signed_envelope(n)?
                .ok_or_else(|| invalid("missing selected grant"))?;
            scope = hash(
                &encode(1011, &[&scope, &n.to_be_bytes(), &pin.to_bytes()]),
                None,
            )?;
            grants.push((n, pin));
        }
        Ok(SnapshotView {
            source: Source::Grants(self, grants),
            id,
            options,
            cursor: crypto::Secret::new(self.key.secret())?.derive(b"GRNTCUR1")?,
            scope,
            index: None,
            index_error: None,
        })
    }
}

fn granted<S: ReadStore>(
    reader: &Reader<S>,
    grants: &[(u64, Snapshot)],
    id: SnapshotId,
    mut add: impl FnMut(u64, &SnapshotEntry) -> Result<()>,
    tolerate: bool,
) -> Result<()> {
    for &(n, pin) in grants {
        let caps = match reader.signed_envelope(n) {
            Ok(Some((caps, p))) if pin == p => caps,
            _ if tolerate => continue,
            _ => return Err(invalid("missing or changed selected grant")),
        };
        let mut seen = std::collections::BTreeSet::new();
        for cap in caps.chunks_exact(pack::WIDTH) {
            let version = pack::version(cap)?;
            if !seen.insert(version) {
                return Err(invalid("duplicate granted version"));
            }
            let file =
                match file::Manifest::load(&reader.store, &reader.key.repo, version, cap, None) {
                    Ok(f) => f,
                    Err(_) if tolerate => continue,
                    Err(e) => return Err(e),
                };
            if let Some(e) = file.info.entry.as_ref().filter(|e| e.snapshot == id) {
                add(n, e)?;
            }
        }
    }
    Ok(())
}

pub(super) fn check_rank<S: ReadStore>(
    repo: &Repository<S>,
    table: &Tree,
    row: &Row,
) -> Result<()> {
    let k = catalog::row(row.entry.snapshot.sequence(), row.rank);
    if table.get(&repo.store, &k)?.as_deref().map(|b| b.as_slice())
        != Some(row.entry.version.as_slice())
    {
        return Err(invalid("catalog and navigation disagree"));
    }
    Ok(())
}
pub(super) fn check_entry(info: &FileInfo, entry: &SnapshotEntry) -> Result<()> {
    if info.entry.as_ref() != Some(entry) {
        return Err(invalid("manifest and navigation disagree"));
    }
    Ok(())
}

impl<S: ReadStore> SnapshotView<'_, S> {
    /// Test whether a signed directory root was found in O(1). Pages are checked lazily.
    pub fn indexed(&self) -> bool {
        self.index.is_some()
    }

    pub(crate) fn preview_target(&self, name: &str) -> preview::Target<'_, S> {
        match &self.source {
            Source::Owner(repo, _) => preview::Target::Named(repo, self.id, name.into()),
            Source::Grants(reader, grants) => {
                preview::Target::Scoped(reader, self.id, grants.clone(), name.into())
            }
        }
    }
    pub(crate) fn matches_grants(&self, expected: &[(u64, Snapshot)]) -> bool {
        matches!(&self.source,Source::Grants(_,g) if g.as_slice()==expected)
    }

    fn visit(
        &self,
        lower: &[u8],
        upper: Option<&[u8]>,
        verify: bool,
        mut fallback: Option<&mut dyn FnMut(io::ErrorKind) -> Result<()>>,
        mut callback: impl FnMut(Row) -> Result<bool>,
    ) -> Result<BrowseReport> {
        let mut report = BrowseReport {
            index_error: self.index_error,
            ..Default::default()
        };
        let mut visit = |row: Row| {
            let more = callback(row)?;
            report.accepted += 1;
            Ok(more)
        };
        match &self.source {
            Source::Owner(repo, info) => {
                let ((), integrity) = repo
                    .with_recovery(CheckScope::Tree, None, |healed| {
                        if let Some(index) = &self.index {
                            let validation = if verify {
                                Some((
                                    Tree::new(healed, CATALOG)?,
                                    healed.read_session(self.options.read)?,
                                ))
                            } else {
                                None
                            };
                            let mut started = false;
                            // A preview here is always an exact lookup. Hold
                            // its single candidate until the index finishes.
                            let mut pending = None;
                            let outcome = index.search(&repo.store, lower, upper, |row| {
                                started = true;
                                membership(*info, &row.entry)?;
                                if let Some((table, session)) = &validation {
                                    check_rank(healed, table, &row)?;
                                    check_entry(
                                        session.open_file(row.entry.version)?.metadata(),
                                        &row.entry,
                                    )?;
                                }
                                if fallback.is_some() {
                                    if pending.replace(row).is_some() {
                                        return Err(invalid("duplicate indexed path"));
                                    }
                                    Ok(true)
                                } else {
                                    visit(row)
                                }
                            });
                            match outcome {
                                Ok(complete) => {
                                    if let Some(row) = pending {
                                        visit(row)?;
                                    }
                                    report.complete = complete;
                                    report.indexed = true;
                                    report.manifests_checked = verify;
                                    return Ok(());
                                }
                                Err(e) if started && fallback.is_none() => return Err(e),
                                Err(e) => report.index_error = Some(e.kind()),
                            }
                        }
                        if let Some(f) = &mut fallback {
                            f(report.index_error.unwrap_or(io::ErrorKind::NotFound))?;
                        }
                        report.manifests_checked = true;
                        report.complete = true;
                        let sorter = sort::Sorter::new(self.options, repo.store.local_root());
                        report.sort = sort::ordered(
                            sorter,
                            false,
                            self.id,
                            false,
                            |add| scan_owner(healed, *info, self.options, add),
                            |row| {
                                let k = entry_key(&row.entry);
                                if k.as_slice() >= lower
                                    && upper.is_none_or(|u| k.as_slice() <= u)
                                    && !visit(row)?
                                {
                                    report.complete = false;
                                    return Ok(false);
                                }
                                Ok(true)
                            },
                        )?;
                        Ok(())
                    })
                    .map_err(|e| e.cause)?;
                report.incidents = integrity.incidents;
            }
            Source::Grants(reader, grants) => {
                report.manifests_checked = true;
                report.complete = true;
                let sorter = sort::Sorter::new(self.options, reader.store.local_root());
                report.sort = sort::ordered(
                    sorter,
                    false,
                    self.id,
                    true,
                    |add| granted(reader, grants, self.id, add, false),
                    |row| {
                        let k = entry_key(&row.entry);
                        if k.as_slice() >= lower
                            && upper.is_none_or(|u| k.as_slice() <= u)
                            && !visit(row)?
                        {
                            report.complete = false;
                            return Ok(false);
                        }
                        Ok(true)
                    },
                )?;
            }
        }
        Ok(report)
    }

    fn traverse(
        &self,
        dir: Option<&str>,
        after: Option<&[u8]>,
        mut callback: impl FnMut(&SnapshotEntry, BrowsePosition<'_>) -> Result<bool>,
    ) -> Result<BrowseReport> {
        let aad = encode(
            1012,
            &[
                &self.scope,
                &self.id.0,
                &[
                    u8::from(dir.is_some()),
                    u8::from(self.options.verify_manifests),
                    1,
                ],
                dir.unwrap_or("").as_bytes(),
            ],
        );
        let mut lower = dir.map(|d| key(d, "")).unwrap_or_default();
        let upper = dir.map(|_| [lower.as_slice(), &[255]].concat());
        if let Some(raw) = after {
            if raw.len() > 4200 {
                return Err(invalid("oversized navigation cursor"));
            }
            let pos = crypto::open(&self.cursor, &aad, raw)?;
            if !pos.starts_with(&lower) || pos.len() <= lower.len() {
                return Err(invalid("invalid navigation cursor"));
            }
            lower = pos.to_vec();
            lower.push(0);
        }
        self.visit(
            &lower,
            upper.as_deref(),
            self.options.verify_manifests,
            None,
            |row| {
                let k = entry_key(&row.entry);
                callback(
                    &row.entry,
                    BrowsePosition {
                        secret: &self.cursor,
                        aad: &aad,
                        key: &k,
                    },
                )
            },
        )
    }

    /// Stream in parent/name order. Return false to pause after this entry or an error to abort.
    /// O(n) indexed traversal, bounded pages. Without an index sort the scoped manifests first.
    /// Only a complete report establishes the end of the selected suffix.
    pub fn stream(
        &self,
        after: Option<&[u8]>,
        visit: impl FnMut(&SnapshotEntry, BrowsePosition<'_>) -> Result<bool>,
    ) -> Result<BrowseReport> {
        self.traverse(None, after, visit)
    }

    /// Read up to limit direct children of a tree directory (empty string for root).
    /// O(height + selected pages) indexed reads and O(returned names) output.
    /// A restricted view reveals only explicitly granted entries in this directory.
    pub fn read_dir(&self, dir: &str, after: Option<&[u8]>, limit: usize) -> Result<BrowsePage> {
        if dir.len() > 4096 {
            return Err(invalid("oversized directory name"));
        }
        if limit == 0 || limit > 65536 {
            return Err(invalid("invalid directory page limit"));
        }
        if let Source::Owner(_, info) = self.source
            && info.kind != SnapshotKind::Tree
        {
            return Err(invalid("not a tree snapshot"));
        }
        if !dir.is_empty() {
            filesystem::validate_path(dir)?;
            if matches!(self.source, Source::Owner(..))
                && !matches!(self.resolve(dir, false)?, Resolved::Found(row) if row.entry.kind == EntryKind::Directory)
            {
                return Err(invalid("missing or uncertain directory"));
            }
        }
        let mut entries = Vec::new();
        let mut next = None;
        let report = self.traverse(Some(dir), after, |entry, pos| {
            if entry.kind == EntryKind::Stream {
                return Err(invalid("not a tree snapshot"));
            }
            entries.push(entry.clone());
            if entries.len() == limit {
                next = Some(pos.cursor()?);
                return Ok(false);
            }
            Ok(true)
        })?;
        Ok(BrowsePage {
            entries,
            next,
            report,
        })
    }
}

enum Resolved {
    Found(Row),
    Other(PathLookup),
}
impl<S: ReadStore> SnapshotView<'_, S> {
    fn uncertain(&self, name: &str, cause: io::ErrorKind) -> Result<Resolved> {
        // A gap can hide a duplicate. Return evidence only, even when a
        // second pass happens to read all previously inaccessible objects.
        let mut candidate: Option<SnapshotEntry> = None;
        let mut grant = None;
        let mut ambiguous = false;
        let mut consider = |n: Option<u64>, e: &SnapshotEntry| {
            if e.name == name && e.snapshot == self.id {
                if candidate
                    .as_ref()
                    .is_some_and(|c| c.version != e.version || n.is_none())
                {
                    ambiguous = true;
                }
                candidate = Some(e.clone());
                grant = n;
            }
        };
        match &self.source {
            Source::Owner(repo, info) => repo.read_recovering(|healed| {
                let table = Tree::new(healed, CATALOG)?;
                let session = healed.read_session(self.options.read)?;
                for rank in 1..=info.entries {
                    let k = catalog::row(self.id.sequence(), rank);
                    if let Ok(Some(value)) = table.get(&healed.store, &k)
                        && let Ok(version) = array(&value)
                        && let Ok(file) = session.open_file(version)
                        && let Some(e) = &file.metadata().entry
                        && membership(*info, e).is_ok()
                    {
                        consider(None, e)
                    }
                }
                Ok(())
            })?,
            Source::Grants(reader, grants) => granted(
                reader,
                grants,
                self.id,
                |n, e| {
                    consider(Some(n), e);
                    Ok(())
                },
                true,
            )?,
        }
        Ok(Resolved::Other(if ambiguous {
            PathLookup::Ambiguous
        } else {
            PathLookup::Indeterminate {
                candidate,
                grant,
                cause,
            }
        }))
    }
    fn resolve(&self, name: &str, verify: bool) -> Result<Resolved> {
        self.resolve_inner(name, verify, None, &mut BrowseReport::default())
    }
    pub(crate) fn preview_lookup(
        &self,
        name: &str,
        fallback: &mut dyn FnMut(io::ErrorKind) -> Result<()>,
    ) -> Result<(Row, BrowseReport)> {
        let mut report = BrowseReport::default();
        match self.resolve_inner(
            name,
            self.options.verify_manifests,
            Some(fallback),
            &mut report,
        )? {
            Resolved::Found(row) => Ok((row, report)),
            Resolved::Other(PathLookup::Absent) => Err(io::ErrorKind::NotFound.into()),
            _ => Err(invalid("ambiguous or incomplete selection")),
        }
    }
    fn resolve_inner(
        &self,
        name: &str,
        verify: bool,
        notice: Option<&mut dyn FnMut(io::ErrorKind) -> Result<()>>,
        report: &mut BrowseReport,
    ) -> Result<Resolved> {
        if name.is_empty() || name.len() > 4096 || name.contains('\0') {
            return Err(invalid("invalid navigation name"));
        }
        let k = match self.source {
            Source::Owner(
                _,
                SnapshotInfo {
                    kind: SnapshotKind::Tree,
                    ..
                },
            ) => {
                filesystem::validate_path(name)?;
                Some(tree_key(name))
            }
            Source::Owner(..) => Some(key("", name)),
            Source::Grants(..) => None,
        };
        let mut result = None;
        let mut duplicate = false;
        let preview = notice.is_some();
        let found = self.visit(
            k.as_deref().unwrap_or_default(),
            k.as_deref(),
            verify,
            notice,
            |row| {
                if row.entry.name == name && result.replace(row).is_some() {
                    duplicate = true
                }
                Ok(true)
            },
        );
        *report = match found {
            Ok(report) => report,
            Err(e) if preview => return Err(e),
            Err(e) => return self.uncertain(name, e.kind()),
        };
        if duplicate {
            return Ok(Resolved::Other(PathLookup::Ambiguous));
        }
        Ok(result
            .map(Resolved::Found)
            .unwrap_or(Resolved::Other(PathLookup::Absent)))
    }
    /// Resolve an exact relative tree path or opaque stream name. O(height)
    /// indexed page reads plus optional manifest checks. A gap requires a bounded
    /// catalog scan and may yield only an explicit recovery candidate.
    pub fn lookup(&self, name: &str) -> Result<PathLookup> {
        Ok(match self.resolve(name, self.options.verify_manifests)? {
            Resolved::Found(row) => PathLookup::Found(row.entry),
            Resolved::Other(status) => status,
        })
    }
    fn extract(&self, name: &str, kind: EntryKind, out: impl Write) -> Result<FileInfo> {
        self.extract_version(name, kind, None, out)
    }
    pub(crate) fn extract_version(
        &self,
        name: &str,
        kind: EntryKind,
        expected: Option<Id>,
        out: impl Write,
    ) -> Result<FileInfo> {
        let Resolved::Found(row) = self.resolve(name, false)? else {
            return Err(invalid("path missing, ambiguous or incomplete"));
        };
        let e = &row.entry;
        if e.kind != kind || expected.is_some_and(|id| id != e.version) {
            return Err(invalid("wrong navigation entry type"));
        }
        self.extract_row(row, out, None)
    }
    pub(crate) fn extract_row(
        &self,
        row: Row,
        out: impl Write,
        report: Option<&mut DryRunReport>,
    ) -> Result<FileInfo> {
        let e = &row.entry;
        match &self.source {
            Source::Owner(repo, _) => {
                let (info, evidence) = repo
                    .with_recovery(CheckScope::File, None, |healed| {
                        check_rank(healed, &Tree::new(healed, CATALOG)?, &row)?;
                        let cap = healed.key_for(&e.version)?;
                        restore_entry(&healed.store, healed.head.repository, e, &cap, out)
                    })
                    .map_err(|e| e.cause)?;
                if let Some(r) = report {
                    r.incidents.extend(evidence.incidents);
                    r.recoveries.extend(evidence.recoveries);
                }
                Ok(info)
            }
            Source::Grants(reader, grants) => {
                let (caps, pin) = reader
                    .signed_envelope(row.rank)?
                    .ok_or_else(|| invalid("missing grant"))?;
                if !grants.contains(&(row.rank, pin)) {
                    return Err(invalid("changed selected grant"));
                }
                let cap = caps
                    .chunks_exact(pack::WIDTH)
                    .find(|c| pack::version(c).is_ok_and(|v| v == e.version))
                    .ok_or_else(|| invalid("version outside grant"))?;
                restore_entry(&reader.store, reader.key.repo, e, cap, out)
            }
        }
    }
    /// Verify a tree file against its exact membership and V5 digest in O(height + bytes)
    /// plus V5 lookups or fallback. Discard streamed output on any error.
    pub fn restore_path(&self, path: &str, out: impl Write) -> Result<FileInfo> {
        filesystem::validate_path(path)?;
        self.extract(path, EntryKind::File, out)
    }
    /// Restore a named stream, including literal slashes, in O(height + bytes) on a
    /// healthy index plus V5 lookups. Only success certifies all streamed bytes.
    pub fn restore_named(&self, name: &str, out: impl Write) -> Result<FileInfo> {
        self.extract(name, EntryKind::Stream, out)
    }
    /// Stage a tree file outside the repository and install it exclusively on success.
    /// O(height + bytes) indexed work plus V5 lookups, bounded buffers and one output file.
    pub fn restore_file(&self, path: &str, destination: impl AsRef<Path>) -> Result<FileInfo> {
        let store = match self.source {
            Source::Owner(repo, _) => &repo.store,
            Source::Grants(reader, _) => &reader.store,
        };
        let dest = destination.as_ref();
        if let Some(root) = store.local_root()
            && std::path::absolute(dest)?
                .parent()
                .ok_or_else(|| invalid("missing destination parent"))?
                .canonicalize()?
                .starts_with(root)
        {
            return Err(invalid("cannot restore into the repository"));
        }
        disk::atomic(dest, |file| {
            let info = self.restore_path(path, &mut *file)?;
            if let Some(t) = info.entry.as_ref().and_then(|e| e.modified) {
                file.set_modified(t)?;
            }
            Ok(info)
        })
    }
}
fn restore_entry(
    store: &impl ReadStore,
    repo: Id,
    entry: &SnapshotEntry,
    cap: &[u8],
    out: impl Write,
) -> Result<FileInfo> {
    let manifest = file::Manifest::load(store, &repo, entry.version, cap, None)?;
    check_entry(&manifest.info, entry)?;
    file::restore_manifest(
        store,
        &repo,
        manifest,
        out,
        Parallelism::default(),
        |_, _| Ok(()),
    )
}
