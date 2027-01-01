//! One source walk for standalone inspection, checked publication and the
//! original fail-fast backup. A source fault permanently disables ingestion.
use super::*;
use std::{ffi::OsString, io::Read};
use zeroize::Zeroizing;

/// Why a native path cannot be encoded as a portable V5 tree entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameProblem {
    NonUtf8,
    InvalidComponent,
    ReservedDevice,
    ComponentTooLong,
    PathTooLong,
    TooDeep,
}

/// Stage at which a local source operation failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceOperation {
    Metadata,
    Enumerate,
    Open,
    Read,
    Recheck,
}

/// A blocker for publishing a complete snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackupIssueKind {
    SymbolicLink,
    ReparsePoint,
    IncompatibleName(NameProblem),
    UnsupportedType,
    ExpectedDirectory,
    RepositoryOverlap,
    Changed,
    Unreadable {
        operation: SourceOperation,
        error: io::ErrorKind,
    },
}

/// A native source path including the supplied root. A directory enumeration
/// failure names the directory itself. A single path can have several issues.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BackupIssue {
    pub path: PathBuf,
    pub kind: BackupIssueKind,
}

/// Counts over the observed part of the tree. The implicit root is excluded.
/// Inaccessible subtrees can hide further issues. No list is retained.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BackupDiagnostics {
    pub files: u64,
    pub directories: u64,
    pub bytes_read: u128,
    pub issues: u64,
    pub unreadable: u64,
}
impl BackupDiagnostics {
    /// O(1). A clean pass is an observation, never permission to skip future checks.
    pub fn is_clean(&self) -> bool {
        self.issues == 0
    }
}

pub(crate) type IssueCallback<'a> = dyn FnMut(BackupIssue) -> Result<()> + 'a;
type Add<'a> = dyn FnMut(EntryKind, SystemTime, Stream<'_>) -> Result<()> + 'a;

/// Inspect a local folder before creating a repository. Read reachable regular
/// files to EOF without following symbolic links. The callback can abort by
/// returning an error. O(entries + path bytes + bytes read), one open directory
/// iterator per active level and a bounded read buffer. No repository I/O.
pub fn diagnose_tree(
    root: impl AsRef<Path>,
    mut on_issue: impl FnMut(BackupIssue) -> Result<()>,
) -> Result<BackupDiagnostics> {
    scan(root.as_ref(), None, &mut on_issue, None)
}

impl<S: ReadStore> Repository<S> {
    /// Run the read-only local diagnostic and reject source/repository overlap.
    /// No object reads or writes. O(entries + path bytes + bytes read), with
    /// active directory iterators and one reusable file buffer.
    pub fn diagnose_tree(
        &self,
        root: impl AsRef<Path>,
        mut on_issue: impl FnMut(BackupIssue) -> Result<()>,
    ) -> Result<BackupDiagnostics> {
        scan(root.as_ref(), self.store.local_root(), &mut on_issue, None)
    }
}

pub(crate) fn walk<S: WriteStore>(
    root: &Path,
    store: Option<&Path>,
    tx: &mut Transaction<'_, '_, S>,
    issues: Option<&mut IssueCallback<'_>>,
) -> Result<()> {
    let mut fail_fast = |issue: BackupIssue| {
        let kind = match issue.kind {
            BackupIssueKind::Unreadable { error, .. } => error,
            BackupIssueKind::IncompatibleName(NameProblem::NonUtf8) => io::ErrorKind::InvalidInput,
            _ => io::ErrorKind::InvalidData,
        };
        Err(io::Error::new(
            kind,
            format!("{:?}: {:?}", issue.path, issue.kind),
        ))
    };
    let report = scan(
        root,
        store,
        issues.unwrap_or(&mut fail_fast),
        Some(&mut |kind, modified, input| tx.add(kind, Some(modified), input)),
    )?;
    // publish_snapshot must not finish the batch or sign its root on rejection.
    if !report.is_clean() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("backup rejected after {} source issues", report.issues),
        ));
    }
    Ok(())
}

struct Scanner<'a, 'b> {
    report: BackupDiagnostics,
    emit: &'a mut IssueCallback<'b>,
    buffer: Zeroizing<Vec<u8>>,
}

enum Children {
    // Windows keeps a large search buffer in ReadDir. Keep it out of
    // ordered traversal frames without allocating on other platforms.
    #[cfg(windows)]
    Live(Box<fs::ReadDir>),
    #[cfg(not(windows))]
    Live(fs::ReadDir),
    Ordered(std::vec::IntoIter<OsString>),
}
impl Iterator for Children {
    type Item = Result<OsString>;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Live(entries) => entries.next().map(|r| r.map(|e| e.file_name())),
            Self::Ordered(entries) => entries.next().map(Ok),
        }
    }
}

struct Frame {
    before: fs::Metadata,
    children: Children,
    bytes: Option<usize>,
}

// Capture the source error before a chunker can translate it. Backend and
// observer failures must propagate immediately, even in diagnostic mode.
struct Source<R> {
    file: R,
    remaining: u64,
    issue: Option<BackupIssueKind>,
}
impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let limit = self.remaining.saturating_add(1).min(buf.len() as u64) as usize;
        loop {
            match self.file.read(&mut buf[..limit]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.issue = Some(BackupIssueKind::Unreadable {
                        operation: SourceOperation::Read,
                        error: e.kind(),
                    });
                    return Err(e);
                }
                Ok(n) if n as u64 > self.remaining || (n == 0 && self.remaining != 0) => {
                    self.issue = Some(BackupIssueKind::Changed);
                    return Err(invalid("source length changed during read"));
                }
                Ok(n) => {
                    self.remaining -= n as u64;
                    return Ok(n);
                }
            }
        }
    }
}

impl Scanner<'_, '_> {
    fn issue(&mut self, path: &Path, kind: BackupIssueKind) -> Result<()> {
        self.report.issues += 1;
        if matches!(kind, BackupIssueKind::Unreadable { .. }) {
            self.report.unreadable += 1;
        }
        (self.emit)(BackupIssue {
            path: path.to_owned(),
            kind,
        })
    }

    fn error(&mut self, path: &Path, operation: SourceOperation, e: io::Error) -> Result<()> {
        self.issue(
            path,
            BackupIssueKind::Unreadable {
                operation,
                error: e.kind(),
            },
        )
    }

    fn recheck(
        &mut self,
        path: &Path,
        before: &fs::Metadata,
        current: Result<fs::Metadata>,
    ) -> Result<()> {
        match current.and_then(|m| same(before, &m)) {
            Ok(true) => Ok(()),
            Ok(false) => self.issue(path, BackupIssueKind::Changed),
            Err(e) => self.error(path, SourceOperation::Recheck, e),
        }
    }

    fn children(&mut self, path: &Path, ordered: bool) -> Result<Option<Children>> {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) => {
                self.error(path, SourceOperation::Enumerate, e)?;
                return Ok(None);
            }
        };
        if !ordered {
            #[cfg(windows)]
            let entries = Box::new(entries);
            return Ok(Some(Children::Live(entries)));
        }
        let mut names = Vec::new();
        for entry in entries {
            match entry {
                Ok(e) => names.push(e.file_name()),
                Err(e) => self.error(path, SourceOperation::Enumerate, e)?,
            }
        }
        names.sort_unstable();
        Ok(Some(Children::Ordered(names.into_iter())))
    }

    fn file(
        &mut self,
        path: &Path,
        before: &fs::Metadata,
        send: Option<(&mut Add<'_>, &str, SystemTime)>,
    ) -> Result<()> {
        let mut file = match source_file(path, before) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return self.issue(path, BackupIssueKind::Changed);
            }
            Err(e) => return self.error(path, SourceOperation::Open, e),
        };
        let mut input = Source {
            file: &mut file,
            remaining: before.len(),
            issue: None,
        };
        let result = if let Some((add, name, stamp)) = send {
            let mut stream = Stream::new(name, &mut input);
            stream.size = Some(before.len());
            add(EntryKind::File, stamp, stream)
        } else {
            if self.buffer.is_empty() {
                self.buffer.resize(128 * 1024, 0);
            }
            loop {
                match input.read(&mut self.buffer) {
                    Ok(0) => break Ok(()),
                    Ok(_) => (),
                    Err(e) => break Err(e),
                }
            }
        };
        self.report.bytes_read += u128::from(before.len() - input.remaining);
        if let Some(kind) = input.issue {
            return self.issue(path, kind);
        }
        result.map_err(|e| io::Error::new(e.kind(), format!("{path:?}: {e}")))?;
        self.recheck(path, before, file.metadata())?;
        self.recheck(path, before, fs::symlink_metadata(path))
    }
}

fn link(meta: &fs::Metadata) -> Option<BackupIssueKind> {
    if meta.is_symlink() {
        Some(BackupIssueKind::SymbolicLink)
    } else if disk::linked(meta) {
        Some(BackupIssueKind::ReparsePoint)
    } else {
        None
    }
}

fn scan(
    root: &Path,
    store: Option<&Path>,
    emit: &mut IssueCallback<'_>,
    mut add: Option<&mut Add<'_>>,
) -> Result<BackupDiagnostics> {
    let mut scan = Scanner {
        report: BackupDiagnostics::default(),
        emit,
        buffer: Zeroizing::new(Vec::new()),
    };
    // A trailing separator must not cause lstat to follow a root symlink.
    let root: PathBuf = root.components().collect();
    let before = match fs::symlink_metadata(&root) {
        Ok(meta) => meta,
        Err(e) => {
            scan.error(&root, SourceOperation::Metadata, e)?;
            return Ok(scan.report);
        }
    };
    if let Some(kind) =
        link(&before).or_else(|| (!before.is_dir()).then_some(BackupIssueKind::ExpectedDirectory))
    {
        scan.issue(&root, kind)?;
        return Ok(scan.report);
    }
    if let Some(repo) = store {
        match root.canonicalize() {
            Ok(p) if p.starts_with(repo) || repo.starts_with(&p) => {
                scan.issue(&root, BackupIssueKind::RepositoryOverlap)?;
                return Ok(scan.report);
            }
            Err(e) => {
                scan.error(&root, SourceOperation::Metadata, e)?;
                return Ok(scan.report);
            }
            Ok(_) => (),
        }
    }
    let Some(children) = scan.children(&root, add.is_some())? else {
        return Ok(scan.report);
    };
    let mut stack = vec![Frame {
        before,
        children,
        bytes: Some(0),
    }];
    let mut path = root.clone();
    while let Some(parent) = stack.last_mut() {
        let part = match parent.children.next() {
            Some(Ok(part)) => part,
            Some(Err(e)) => {
                scan.error(&path, SourceOperation::Enumerate, e)?;
                continue;
            }
            None => {
                scan.recheck(&path, &parent.before, fs::symlink_metadata(&path))?;
                stack.pop();
                path.pop();
                continue;
            }
        };
        let parent_len = parent.bytes;
        let depth = stack.len();
        path.push(&part);
        let len = match part.to_str() {
            None => {
                scan.issue(
                    &path,
                    BackupIssueKind::IncompatibleName(NameProblem::NonUtf8),
                )?;
                None
            }
            Some(name) => {
                let bytes = parent_len.map(|n| n + usize::from(depth > 1) + name.len());
                // Report inherited path limits where crossed, once per branch.
                let problem = component_problem(name).or_else(|| {
                    let check_depth = if depth > MAX_DEPTH + 1 { 0 } else { depth };
                    path_problem(check_depth, bytes.unwrap_or(0))
                });
                if let Some(why) = problem {
                    scan.issue(&path, BackupIssueKind::IncompatibleName(why))?;
                }
                bytes.filter(|n| *n <= catalog::MAX_NAME_BYTES)
            }
        };
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                scan.error(&path, SourceOperation::Metadata, e)?;
                path.pop();
                continue;
            }
        };
        if let Some(kind) = link(&meta) {
            scan.issue(&path, kind)?;
        } else if meta.is_file() || meta.is_dir() {
            let stamp = match meta.modified() {
                Ok(t) => Some(t),
                Err(e) => {
                    scan.error(&path, SourceOperation::Metadata, e)?;
                    None
                }
            };
            // Never call a failed transaction again. Still check accessible
            // descendants of an incompatible directory and all later siblings.
            let name = if scan.report.is_clean() && add.is_some() {
                let rel = path
                    .strip_prefix(&root)
                    .map_err(|_| invalid("source outside root"))?;
                Some(
                    rel.to_str()
                        .ok_or_else(|| invalid("missing portable name"))?
                        .replace(std::path::MAIN_SEPARATOR, "/"),
                )
            } else {
                None
            };
            let send = name
                .as_deref()
                .zip(stamp)
                .and_then(|(name, time)| add.as_deref_mut().map(|f| (f, name, time)));
            if meta.is_file() {
                scan.report.files += 1;
                scan.file(&path, &meta, send)?;
            } else {
                scan.report.directories += 1;
                if let Some((send, name, time)) = send {
                    send(
                        EntryKind::Directory,
                        time,
                        Stream::new(name, &mut io::empty()),
                    )?;
                }
                if let Some(children) =
                    scan.children(&path, add.is_some() && scan.report.is_clean())?
                {
                    stack.push(Frame {
                        before: meta,
                        children,
                        bytes: len,
                    });
                    continue;
                }
            }
        } else {
            scan.issue(&path, BackupIssueKind::UnsupportedType)?;
        }
        path.pop();
    }
    Ok(scan.report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn name_rules_track_the_v3_descriptor() {
        for (name, reason) in [
            ("COM¹.log", NameProblem::ReservedDevice),
            ("Nul .txt", NameProblem::ReservedDevice),
            ("a\nb", NameProblem::InvalidComponent),
            ("trailing ", NameProblem::InvalidComponent),
            ("bad:name", NameProblem::InvalidComponent),
            (&"é".repeat(128), NameProblem::ComponentTooLong),
        ] {
            assert_eq!(component_problem(name), Some(reason));
            assert!(catalog::descriptor(EntryKind::File, name, None).is_err());
        }
        for name in ["Photo.jpg", "photo.jpg", "é", "e\u{301}", "COM10.txt"] {
            assert!(component_problem(name).is_none());
            assert!(catalog::descriptor(EntryKind::File, name, None).is_ok());
        }
        assert_eq!(path_problem(256, 4096), None);
        assert_eq!(path_problem(257, 512), Some(NameProblem::TooDeep));
        assert_eq!(path_problem(20, 4097), Some(NameProblem::PathTooLong));
    }

    #[test]
    fn read_failure_after_the_first_chunk_stays_a_source_error() -> Result<()> {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> Result<usize> {
                Err(io::ErrorKind::PermissionDenied.into())
            }
        }
        let mut input = Source {
            file: io::repeat(7).take(300_000).chain(Broken),
            remaining: 500_000,
            issue: None,
        };
        assert!(codec::split(&mut input, 0, |_| Ok(())).is_err());
        assert_eq!(input.remaining, 200_000);
        assert_eq!(
            input.issue,
            Some(BackupIssueKind::Unreadable {
                operation: SourceOperation::Read,
                error: io::ErrorKind::PermissionDenied,
            })
        );
        for size in [2, 4] {
            let mut unstable = Source {
                file: &b"abc"[..],
                remaining: size,
                issue: None,
            };
            assert!(io::copy(&mut unstable, &mut io::sink()).is_err());
            assert_eq!(unstable.issue, Some(BackupIssueKind::Changed));
        }
        let mut good = Source {
            file: &b"abc"[..],
            remaining: 3,
            issue: None,
        };
        assert!(codec::split(&mut good, 0, |_| Err(io::Error::other("backend failure"))).is_err());
        assert_eq!(good.issue, None);
        Ok(())
    }
}
