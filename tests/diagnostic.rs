#[allow(dead_code)]
mod common;

use common::Memory;
use std::{
    fs,
    io::{self, Result},
    path::PathBuf,
};
use steady_backup::{backup::*, *};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[53; 32]).unwrap());
struct Lab(PathBuf);
impl Lab {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "steady-source-{}",
            libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn clean_inspection_never_publishes_and_checked_backup_roundtrips() -> Result<()> {
    let lab = Lab::new()?;
    let src = lab.0.join("source");
    fs::create_dir_all(src.join("folder/empty"))?;
    let bytes = vec![0x54; 1024 * 1024 + 19];
    fs::write(src.join("folder/data"), &bytes)?;
    fs::write(src.join("zero"), [])?;
    let store = Memory::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let before = store.0.lock().unwrap().clone();
    let report = repo.diagnose_tree(&src, |issue| panic!("{issue:?}"))?;
    assert!(report.is_clean());
    assert_eq!((report.files, report.directories), (2, 2));
    assert_eq!(report.bytes_read, bytes.len() as u128);
    assert_eq!(report, diagnose_tree(&src, |_| unreachable!())?);
    assert_eq!(*store.0.lock().unwrap(), before);
    let receipt = repo.backup_tree_checked(&src, |_| unreachable!())?;
    assert_eq!(receipt.snapshot.entries, 4);
    let out = lab.0.join("restored");
    repo.restore(receipt.snapshot.id, &out)?;
    assert_eq!(fs::read(out.join("folder/data"))?, bytes);
    assert!(out.join("folder/empty").is_dir());
    assert_eq!(fs::metadata(out.join("zero"))?.len(), 0);
    assert_eq!(repo.snapshots()?.len(), 1);
    Ok(())
}

#[test]
fn root_problems_are_reported_without_entering_the_repository() -> Result<()> {
    let lab = Lab::new()?;
    let store = lab.0.join("objects");
    fs::create_dir(&store)?;
    let mut repo = Repository::init(Disk::new(&store)?, &KEY)?;
    let before = repo.snapshot();
    let file = lab.0.join("file");
    fs::write(&file, b"example")?;
    for (path, expected) in [
        (lab.0.clone(), BackupIssueKind::RepositoryOverlap),
        (store, BackupIssueKind::RepositoryOverlap),
        (file, BackupIssueKind::ExpectedDirectory),
        (
            lab.0.join("missing"),
            BackupIssueKind::Unreadable {
                operation: SourceOperation::Metadata,
                error: io::ErrorKind::NotFound,
            },
        ),
    ] {
        let mut events = Vec::new();
        let report = repo.diagnose_tree(&path, |i| {
            events.push(i);
            Ok(())
        })?;
        assert!(!report.is_clean());
        assert_eq!((report.files, report.directories, report.issues), (0, 0, 1));
        assert_eq!(
            events,
            [BackupIssue {
                path: path.clone(),
                kind: expected
            }]
        );
        let mut checked = Vec::new();
        assert!(matches!(
            repo.backup_tree_checked(&path, |i| {
                checked.push(i);
                Ok(())
            }),
            Err(BackupError::Failed(_))
        ));
        assert_eq!(events, checked);
        assert_eq!(repo.snapshot(), before);
    }
    assert!(repo.snapshots()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn all_issues_in_one_walk_preserve_native_paths_and_history() -> Result<()> {
    use std::{os::unix::fs::symlink, path::Path};
    let lab = Lab::new()?;
    let src = lab.0.join("src");
    fs::create_dir(&src)?;
    fs::write(src.join("a"), b"good")?;
    let store = Memory::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let prior = repo.backup_tree(&src)?;
    let head = repo.snapshot();
    let bad_dir = src.join("AUX.txt");
    fs::create_dir(&bad_dir)?;
    symlink(".", bad_dir.join("cycle"))?;
    symlink("does-not-exist", src.join("dangling"))?;
    symlink(&lab.0, src.join("bad?link"))?;
    fs::write(bad_dir.join("bad*child"), b"nested")?;
    fs::write(src.join("tail."), b"after")?;
    let before = store.0.lock().unwrap().clone();
    let mut issues = Vec::new();
    let summary = repo.diagnose_tree(&src, |i| {
        issues.push(i);
        Ok(())
    })?;
    assert_eq!(*store.0.lock().unwrap(), before);
    assert_eq!(
        (summary.files, summary.directories, summary.bytes_read),
        (3, 1, 15)
    );
    assert_eq!(summary.issues, 7);
    assert_eq!(summary.unreadable, 0);
    let has = |path: &Path, kind| issues.iter().any(|i| i.path == path && i.kind == kind);
    use BackupIssueKind::*;
    assert!(has(&bad_dir, IncompatibleName(NameProblem::ReservedDevice)));
    assert!(has(&bad_dir.join("cycle"), SymbolicLink));
    assert!(has(
        &bad_dir.join("bad*child"),
        IncompatibleName(NameProblem::InvalidComponent)
    ));
    assert!(has(&src.join("bad?link"), SymbolicLink));
    assert!(has(
        &src.join("bad?link"),
        IncompatibleName(NameProblem::InvalidComponent)
    ));
    assert!(has(&src.join("dangling"), SymbolicLink));
    assert!(has(
        &src.join("tail."),
        IncompatibleName(NameProblem::InvalidComponent)
    ));
    let mut collected = Vec::new();
    assert!(matches!(
        repo.backup_tree_checked(&src, |i| {
            collected.push(i);
            Ok(())
        }),
        Err(BackupError::Failed(_))
    ));
    assert_eq!(collected.len(), issues.len());
    assert!(issues.iter().all(|i| collected.contains(i)));
    assert_eq!(repo.snapshot(), head);
    assert_eq!(repo.snapshots()?, [prior]);
    assert!(repo.last_index_attempt().is_none());
    drop(repo);
    let reopened = Repository::open_read_only(store, &KEY)?;
    assert_eq!(reopened.snapshots()?, [prior]);
    assert_eq!(reopened.verify()?, 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlink_root_with_trailing_separator_and_observer_failure() -> Result<()> {
    use std::os::unix::fs::symlink;
    let lab = Lab::new()?;
    symlink(&lab.0, lab.0.join("loop"))?;
    let root = lab.0.join("loop").join("");
    let summary = diagnose_tree(root, |i| {
        assert_eq!(i.kind, BackupIssueKind::SymbolicLink);
        Ok(())
    })?;
    assert_eq!((summary.issues, summary.directories), (1, 0));
    let mut repo = Repository::init(Memory::default(), &KEY)?;
    let cancel = |_| Err(io::Error::other("cancelled by observer"));
    assert_eq!(
        diagnose_tree(&lab.0, cancel).unwrap_err().to_string(),
        "cancelled by observer"
    );
    assert_eq!(
        repo.backup_tree_checked(&lab.0, cancel)
            .unwrap_err()
            .cause()
            .to_string(),
        "cancelled by observer"
    );
    assert!(repo.snapshots()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn vanished_sibling_is_reported_and_later_problems_are_still_found() -> Result<()> {
    let lab = Lab::new()?;
    let root = &lab.0;
    for name in ["a-good", "b?", "c-vanish", "d?"] {
        fs::write(root.join(name), b"entry")?;
    }
    let mut repo = Repository::init(Memory::default(), &KEY)?;
    let mut issues = Vec::new();
    let failed = repo.backup_tree_checked(root, |i| {
        if i.path.ends_with("b?") {
            fs::remove_file(root.join("c-vanish"))?;
        }
        issues.push(i);
        Ok(())
    });
    assert!(matches!(failed, Err(BackupError::Failed(_))));
    assert!(issues.iter().any(|i| i.path.ends_with("c-vanish")
        && i.kind
            == BackupIssueKind::Unreadable {
                operation: SourceOperation::Metadata,
                error: io::ErrorKind::NotFound
            }));
    assert!(issues.iter().any(|i| i.path.ends_with("d?")));
    assert!(repo.snapshots()?.is_empty());
    fs::remove_file(root.join("b?"))?;
    fs::remove_file(root.join("d?"))?;
    let first = repo.backup_tree_checked(root, |_| unreachable!())?;
    assert_eq!(repo.snapshots()?, [first.snapshot]);
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_paths_are_distinct_and_never_lossily_encoded() -> Result<()> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let dir = Lab::new()?;
    let paths = [0xff, 0xfe].map(|b| dir.0.join(OsString::from_vec(vec![b'x', b])));
    for p in &paths {
        fs::write(p, b"raw")?;
    }
    let mut repo = Repository::init(Memory::default(), &KEY)?;
    let mut seen = Vec::new();
    let result = repo.backup_tree_checked(&dir.0, |event| {
        assert_eq!(
            event.kind,
            BackupIssueKind::IncompatibleName(NameProblem::NonUtf8)
        );
        seen.push(event.path);
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(seen, [paths[1].clone(), paths[0].clone()]);
    assert!(repo.snapshots()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn unreadable_entries_are_not_treated_as_empty() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new()?;
    let file = lab.0.join("file");
    let dir = lab.0.join("directory");
    fs::create_dir(&dir)?;
    fs::write(&file, b"unreadable")?;
    fs::write(dir.join("inside"), b"inside")?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000))?;
    let denied_file = fs::File::open(&file).is_err();
    let denied_dir = fs::read_dir(&dir).is_err();
    let mut failures = Vec::new();
    let result = diagnose_tree(&lab.0, |i| {
        failures.push(i);
        Ok(())
    });
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let report = result?;
    // Privileged users can read mode-000 entries. Judge effective access.
    assert_eq!(
        report.unreadable,
        u64::from(denied_dir) + u64::from(denied_file)
    );
    assert_eq!(report.is_clean(), !denied_dir && !denied_file);
    if denied_file {
        assert!(failures.iter().any(|i| i.path == file
            && matches!(
                i.kind,
                BackupIssueKind::Unreadable {
                    operation: SourceOperation::Open,
                    ..
                }
            )));
    }
    if denied_dir {
        assert!(failures.iter().any(|i| i.path == dir
            && matches!(
                i.kind,
                BackupIssueKind::Unreadable {
                    operation: SourceOperation::Enumerate,
                    ..
                }
            )));
    }
    Ok(())
}
