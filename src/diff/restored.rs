//! Join the validated restore order to actual directory entries. Opening each
//! expected path directly could let one case-insensitive alias satisfy two names.
use super::*;
use browse::TreeRow;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

/// Result for one relative path. Directory equality concerns that entry only.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreStatus {
    Identical,
    Missing,
    Different,
    Extra,
    /// Access, instability or selected repository payload failure.
    Unreadable(io::ErrorKind),
}

/// A single provisional observation. Only a successful pass covers the tree.
#[derive(Debug)]
pub struct RestoreCheck {
    /// Actual or expected destination spelling, relative to the root.
    pub path: PathBuf,
    /// Original snapshot name and version. None for a disk-only entry.
    pub expected: Option<SnapshotEntry>,
    pub status: RestoreStatus,
}

/// Counts include directory entries but exclude the root. Inspect the
/// snapshot diagnostics separately from the equality of observed content.
#[derive(Debug)]
pub struct RestoreVerification {
    pub mode: DiffMode,
    pub snapshot: SnapshotId,
    pub identical: u64,
    pub missing: u64,
    pub different: u64,
    pub extra: u64,
    pub unreadable: u64,
    /// Manifest and successful full file read diagnostics, including parity.
    pub source: DiffSide,
}
impl RestoreVerification {
    /// O(1). No gaps or differences under the selected comparison policy.
    pub fn is_match(&self) -> bool {
        self.missing == 0 && self.different == 0 && self.extra == 0 && self.unreadable == 0
    }
}

type Changes = BTreeMap<String, (String, RenameReason)>;

/// Completed plan bound to the selected repository view and actual destinations.
/// Kept in memory only. No path is taken from a plaintext rename journal.
pub struct RestoredTree<'a, S: ReadStore> {
    pub(crate) repo: &'a Repository<S>,
    pub(crate) id: SnapshotId,
    pub(crate) root: PathBuf,
    pub(crate) options: TreeRestoreOptions,
    pub(crate) changes: Changes,
    pub(crate) tree: TreeRestoreReport,
    pub integrity: IntegrityReport,
}

impl<S: ReadStore> RestoredTree<'_, S> {
    /// Borrow the original installation report in O(1).
    pub fn report(&self) -> &TreeRestoreReport {
        &self.tree
    }

    /// Reopen the tree using confirmed plan outcomes, including adaptive changes.
    /// Same checks and costs as Repository::verify_restored_tree plus O(log(r+1))
    /// per name for r changes. Exclude only the generated report file and the
    /// recovery container itself. Its children are checked normally.
    pub fn verify(
        &self,
        mode: DiffMode,
        visit: impl FnMut(RestoreCheck) -> Result<()>,
    ) -> Result<RestoreVerification> {
        Layout {
            root: &self.root,
            options: &self.options,
            changes: &self.changes,
            report: self.tree.report_path.as_deref(),
        }
        .verify(self.repo, self.id, mode, visit)
    }
}

impl<S: ReadStore> Repository<S> {
    /// Compare a stable private directory to exact V3 snapshot names, types
    /// and file bytes. Use RestoredTree::verify for plan-selected aliases.
    /// Fast hashes every paired file against its manifest. Verify streams both
    /// sides through diff_files. Never follows links or repairs the destination.
    /// O(n log(n+1) + bytes) work for bounded names plus repository lookups.
    /// Memory includes the widest directory, pending gaps and extra directories,
    /// diagnostics and a 16 MiB catalog batch with encrypted spill.
    /// Catalog, root and observer errors abort. Inspect is_match on success.
    pub fn verify_restored_tree(
        &self,
        id: SnapshotId,
        root: impl AsRef<Path>,
        mode: DiffMode,
        visit: impl FnMut(RestoreCheck) -> Result<()>,
    ) -> Result<RestoreVerification> {
        Layout {
            // Do not let a trailing separator turn a root link into its target.
            root: &root.as_ref().components().collect::<PathBuf>(),
            options: &TreeRestoreOptions::default(),
            changes: &Changes::new(),
            report: None,
        }
        .verify(self, id, mode, visit)
    }
}

struct Layout<'a> {
    root: &'a Path,
    options: &'a TreeRestoreOptions,
    changes: &'a Changes,
    report: Option<&'a Path>,
}

impl Layout<'_> {
    fn verify<S: ReadStore>(
        &self,
        repo: &Repository<S>,
        id: SnapshotId,
        mode: DiffMode,
        mut visit: impl FnMut(RestoreCheck) -> Result<()>,
    ) -> Result<RestoreVerification> {
        filesystem::check_source(self.root, repo.store.local_root())?;
        if self.options.temporary {
            preview::check_scratch(
                &repo.store,
                Some(self.root),
                &std::env::temp_dir().canonicalize()?,
                false,
            )?;
        }
        let mut result = RestoreVerification {
            mode,
            snapshot: id,
            identical: 0,
            missing: 0,
            different: 0,
            extra: 0,
            unreadable: 0,
            source: DiffSide::default(),
        };
        let before = fs::symlink_metadata(self.root)?;
        let (_, integrity) = repo
            .with_recovery(CheckScope::Tree, None, |view| {
                let mut catalog = browse::RestoreCatalog::prepare_resume(
                    view,
                    id,
                    BrowseOptions {
                        sort_bytes: self.options.metadata_bytes,
                        temporary: self.options.temporary,
                        ..Default::default()
                    },
                    self.options.allow_rescans,
                )?;
                let mut pass = Pass {
                    root: self.root,
                    result: &mut result,
                    visit: &mut visit,
                    buffer: zeroize::Zeroizing::new(vec![0; 65536]),
                };
                self.walk(repo, &mut catalog, &mut pass)
            })
            .map_err(|e| e.cause)?;
        if !filesystem::same(&before, &fs::symlink_metadata(self.root)?)? {
            return Err(invalid("restore root changed during verification"));
        }
        result.source.integrity(integrity);
        Ok(result)
    }

    fn walk<S: ReadStore, V: ReadStore>(
        &self,
        repo: &Repository<S>,
        catalog: &mut browse::RestoreCatalog<'_, V>,
        pass: &mut Pass<'_>,
    ) -> Result<()> {
        let mut current = Directory::open(self.root, Path::new(""))?;
        let mut recovered = None;
        if let Some((name, _)) = self
            .changes
            .values()
            .find(|(_, reason)| *reason == RenameReason::Recovered)
        {
            let dir = Path::new(name)
                .parent()
                .ok_or_else(|| invalid("invalid recovery path"))?;
            recovered = Some(current.enter(self.root, dir)?);
        }
        // Only retain failures until the corresponding Enter marker.
        // Never reopen an absent ancestor via a case or normalization alias.
        let mut blocked = BTreeMap::new();
        catalog.walk_restore(|row, digest| {
            let entry = match &row {
                TreeRow::Child(e) | TreeRow::Enter(e) => e,
            };
            let change = self.changes.get(&entry.name);
            let path = PathBuf::from(change.map_or(&entry.name, |c| &c.0));
            match row {
                TreeRow::Enter(e) => {
                    pass.extras(std::mem::take(&mut current), self.report)?;
                    current = match blocked.remove(&e.version) {
                        Some(status) => Directory::blocked(&path, status),
                        None => Directory::open(self.root, &path).unwrap_or_else(|err| {
                            Directory::blocked(&path, RestoreStatus::Unreadable(err.kind()))
                        }),
                    };
                    pass.emit(
                        path,
                        Some(e),
                        current.failure.unwrap_or(RestoreStatus::Identical),
                    )
                }
                TreeRow::Child(e) => {
                    let group = if matches!(change, Some((_, RenameReason::Recovered))) {
                        recovered
                            .as_mut()
                            .ok_or_else(|| invalid("missing recovery directory"))?
                    } else {
                        &mut current
                    };
                    let status = match group.take(self.root, &path)? {
                        Observed::Present(m)
                            if e.kind == EntryKind::Directory && ordinary_dir(&m) =>
                        {
                            return Ok(());
                        }
                        Observed::Present(m)
                            if e.kind == EntryKind::File && !disk::linked(&m) && m.is_file() =>
                        {
                            let expected =
                                digest.ok_or_else(|| invalid("missing manifest digest"))?;
                            pass.compare(repo, &path, &e, expected)
                        }
                        Observed::Present(m) if ordinary_dir(&m) => {
                            match Directory::open(self.root, &path) {
                                Ok(dir) => {
                                    pass.extras(dir, self.report)?;
                                    RestoreStatus::Different
                                }
                                Err(e) => RestoreStatus::Unreadable(e.kind()),
                            }
                        }
                        Observed::Present(_) => RestoreStatus::Different,
                        Observed::Gap(status) => status,
                    };
                    if e.kind == EntryKind::Directory {
                        blocked.insert(e.version, status);
                        Ok(())
                    } else {
                        pass.emit(path, Some(e), status)
                    }
                }
            }
        })?;
        pass.extras(current, self.report)?;
        if let Some(group) = recovered {
            pass.extras(group, self.report)?;
        }
        Ok(())
    }
}

fn ordinary_dir(m: &fs::Metadata) -> bool {
    m.is_dir() && !disk::linked(m)
}

enum Observed {
    Present(fs::Metadata),
    Gap(RestoreStatus),
}

#[derive(Default)]
struct Directory {
    path: PathBuf,
    names: BTreeSet<OsString>,
    failure: Option<RestoreStatus>,
}
impl Directory {
    fn blocked(path: &Path, status: RestoreStatus) -> Self {
        Self {
            path: path.into(),
            names: BTreeSet::new(),
            failure: Some(status),
        }
    }
    fn open(root: &Path, path: &Path) -> Result<Self> {
        let dir = root.join(path);
        let before = fs::symlink_metadata(&dir)?;
        if !ordinary_dir(&before) {
            return Err(invalid("expected a directory"));
        }
        let mut names = BTreeSet::new();
        for entry in fs::read_dir(&dir)? {
            if !names.insert(entry?.file_name()) {
                return Err(invalid("duplicate directory entry"));
            }
        }
        if !filesystem::same(&before, &fs::symlink_metadata(dir)?)? {
            return Err(invalid("directory changed during listing"));
        }
        Ok(Self {
            path: path.into(),
            names,
            failure: None,
        })
    }

    fn take(&mut self, root: &Path, path: &Path) -> Result<Observed> {
        if path.parent() != Some(&self.path) {
            return Err(invalid("unexpected restored parent"));
        }
        if let Some(status @ RestoreStatus::Unreadable(_)) = self.failure {
            return Ok(Observed::Gap(status));
        }
        if !self
            .names
            .remove(path.file_name().ok_or_else(|| invalid("missing leaf"))?)
        {
            return Ok(Observed::Gap(RestoreStatus::Missing));
        }
        Ok(match fs::symlink_metadata(root.join(path)) {
            Ok(m) => Observed::Present(m),
            Err(err) => Observed::Gap(RestoreStatus::Unreadable(err.kind())),
        })
    }

    fn enter(&mut self, root: &Path, path: &Path) -> Result<Self> {
        Ok(match self.take(root, path)? {
            Observed::Present(m) if ordinary_dir(&m) => Self::open(root, path)
                .unwrap_or_else(|e| Self::blocked(path, RestoreStatus::Unreadable(e.kind()))),
            Observed::Present(_) => Self::blocked(path, RestoreStatus::Different),
            Observed::Gap(status) => Self::blocked(path, status),
        })
    }
}

struct Pass<'a> {
    root: &'a Path,
    result: &'a mut RestoreVerification,
    visit: &'a mut dyn FnMut(RestoreCheck) -> Result<()>,
    buffer: zeroize::Zeroizing<Vec<u8>>,
}
impl Pass<'_> {
    fn emit(
        &mut self,
        path: PathBuf,
        expected: Option<SnapshotEntry>,
        status: RestoreStatus,
    ) -> Result<()> {
        match status {
            RestoreStatus::Identical => self.result.identical += 1,
            RestoreStatus::Missing => self.result.missing += 1,
            RestoreStatus::Different => self.result.different += 1,
            RestoreStatus::Extra => self.result.extra += 1,
            RestoreStatus::Unreadable(_) => self.result.unreadable += 1,
        }
        (self.visit)(RestoreCheck {
            path,
            expected,
            status,
        })
    }

    fn compare<S: ReadStore>(
        &mut self,
        repo: &Repository<S>,
        path: &Path,
        entry: &SnapshotEntry,
        digest: Digest,
    ) -> RestoreStatus {
        let local = self.root.join(path);
        let same = match self.result.mode {
            DiffMode::Fast => bytes::fingerprint(&local, &mut self.buffer)
                .map(|pair| pair == (digest.0, entry.size)),
            DiffMode::Verify => diff_files(
                DiffView::Repository(repo).version(entry.version),
                DiffFile::external(&local),
                DiffBytes::Positions,
                |_| Ok(()),
            )
            .map(|diff| {
                self.result.source.incidents.extend(diff.left.incidents);
                self.result.source.recoveries.extend(diff.left.recoveries);
                diff.changes == 0
            }),
        };
        match same {
            Ok(true) => RestoreStatus::Identical,
            Ok(false) => RestoreStatus::Different,
            Err(e) => RestoreStatus::Unreadable(e.kind()),
        }
    }

    // Disk-only trees can exceed V3 depth. Never recurse on the call stack.
    fn extras(&mut self, group: Directory, report: Option<&Path>) -> Result<()> {
        let mut pending = vec![group];
        while let Some(dir) = pending.last_mut() {
            let Some(name) = dir.names.pop_first() else {
                pending.pop();
                continue;
            };
            let path = dir.path.join(name);
            let full = self.root.join(&path);
            let status = match fs::symlink_metadata(&full) {
                Ok(m) if ordinary_dir(&m) => match Directory::open(self.root, &path) {
                    Ok(next) => {
                        pending.push(next);
                        RestoreStatus::Extra
                    }
                    Err(e) => RestoreStatus::Unreadable(e.kind()),
                },
                Ok(m) if report == Some(&full) && !disk::linked(&m) && m.is_file() => continue,
                Ok(_) => RestoreStatus::Extra,
                Err(e) => RestoreStatus::Unreadable(e.kind()),
            };
            self.emit(path, None, status)?;
        }
        Ok(())
    }
}
