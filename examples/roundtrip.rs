//! Synthetic portability fixture only. Never put real secrets beside a repository.
use std::{
    env, fs,
    io::Result,
    path::{Path, PathBuf},
};
use steady_backup::*;

fn sample() -> Vec<u8> {
    (0..5_000_123).map(|i| (i % 251) as u8).collect()
}

fn write(path: &Path) -> Result<()> {
    let source = path.join("source");
    fs::create_dir_all(source.join("empty"))?;
    fs::write(source.join("report.bin"), sample())?;
    fs::write(source.join("private"), b"private")?;
    fs::create_dir(path.join("objects"))?;
    let owner = Owner::generate()?;
    fs::write(path.join("synthetic-secret"), owner.secret())?;
    let mut repo = Repository::init(
        Disk::new(path.join("objects"))?,
        Credentials::Key(owner.secret()),
    )?;
    repo.set_parity(Parity::RECOMMENDED);
    let tree = repo.backup_tree(&source)?;
    assert_eq!(
        repo.last_protection().unwrap().request.backup,
        Some(tree.id)
    );
    let bytes = sample();
    let mut input = bytes.as_slice();
    let mut export = Stream::new("export", &mut input);
    export.metadata = b"binary";
    repo.backup_streams(&mut [export])?;
    let key = ReaderKey::generate(owner.identity()?)?;
    let version = repo
        .entries(tree.id)?
        .into_iter()
        .find(|e| e.name == "report.bin")
        .unwrap()
        .version;
    repo.grant(&key.recipient()?, &[version])?;
    repo.protect(Parity::RECOMMENDED)?;
    fs::write(
        path.join("reader"),
        [owner.identity()?, *key.secret()].as_flattened(),
    )?;
    // Only the synthetic credentials travel with the object directory.
    fs::remove_dir_all(source)?;
    Ok(())
}

fn read(path: &Path) -> Result<()> {
    let key = fs::read(path.join("synthetic-secret"))?.try_into().unwrap();
    let open = || Repository::open(Disk::new(path.join("objects"))?, Credentials::Key(&key));
    let mut repo = open()?;
    assert!(repo.check_integrity(None).map_err(|e| e.cause)?.healthy());
    let snapshots = repo.snapshots()?;
    assert_eq!(snapshots.len(), 2);
    assert_eq!(repo.latest()?, Some(snapshots[1]));
    let dest = path.join("restored");
    repo.restore_tree(snapshots[0].id, &dest)?;
    assert_eq!(fs::read(dest.join("report.bin"))?, sample());
    assert_eq!(fs::read(dest.join("private"))?, b"private");
    assert!(dest.join("empty").is_dir());
    let mut out = Vec::new();
    let file = repo.restore_stream(snapshots[1].id, "export", &mut out)?;
    assert_eq!(file.metadata, b"binary");
    assert_eq!(out, sample());
    let before = repo.verify_all(16, |_| Ok(()))?.blocks();
    let third = repo.backup_tree(&dest)?;
    drop(repo);
    let reopened = open()?;
    assert_eq!(reopened.snapshots()?.len(), 3);
    assert_eq!(reopened.latest()?, Some(third));
    assert_eq!(reopened.verify_all(16, |_| Ok(()))?.blocks(), before);
    Ok(())
}

fn reader(path: &Path) -> Result<()> {
    let raw = fs::read(path.join("reader"))?;
    let key = ReaderKey::from_secret(raw[..32].try_into().unwrap(), raw[32..].try_into().unwrap())?;
    let reader = Reader::open(Disk::new(path.join("objects"))?, key)?;
    let entries = reader.entries(1)?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "report.bin");
    let mut out = vec![];
    reader.restore(1, entries[0].version, &mut out)?;
    assert_eq!(out, sample());
    Ok(())
}

// Run on a fixture after both releases have used it. Compare in place without
// asking the older reader to understand the new Rust entry points.
fn compare(path: &Path) -> Result<()> {
    let key = fs::read(path.join("synthetic-secret"))?.try_into().unwrap();
    let repo =
        Repository::open_read_only(Disk::new(path.join("objects"))?, Credentials::Key(&key))?;
    let view = DiffView::Repository(&repo);
    let snapshots = repo.snapshots()?;
    let first = snapshots[0].id;
    let last = snapshots[2].id;
    let pair = diff_snapshots((&view, first), (&view, last), DiffMode::Verify, |entry| {
        // Filesystem timestamp precision can differ on the two machines.
        assert_eq!(entry.kind, ChangeKind::Metadata);
        Ok(())
    })?;
    assert!(pair.complete());
    let mut groups = 0;
    let history = diff_repositories(&view, &view, DiffMode::Fast, |group| {
        groups += 1;
        if group.left[0].id == first {
            assert_eq!(group.left[1].id, last);
        }
        Ok(())
    })?;
    assert!(history.complete());
    assert_eq!((groups, history.changes), (2, 0));
    let raw = fs::read(path.join("reader"))?;
    let key = ReaderKey::from_secret(raw[..32].try_into().unwrap(), raw[32..].try_into().unwrap())?;
    let reader = Reader::open(Disk::new(path.join("objects"))?, key)?;
    let selected = DiffView::Granted(&reader, &[1]);
    let file = diff_files(
        selected.named(first, "report.bin")?,
        DiffFile::external(&path.join("restored/report.bin")),
        DiffBytes::Positions,
        |_| panic!("different fixture bytes"),
    )?;
    assert!(file.complete() && file.left.restricted);
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mode = args.next().expect("provide write, reader, compare or read");
    let path = PathBuf::from(args.next().expect("provide fixture directory"));
    if mode == "write" {
        write(&path)
    } else if mode == "reader" {
        reader(&path)
    } else if mode == "compare" {
        compare(&path)
    } else {
        assert_eq!(mode, "read");
        read(&path)
    }
}
