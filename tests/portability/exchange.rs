//! Synthetic portability fixture only. Never put real secrets beside a repository.
use super::*;
use std::{
    env, fs,
    io::Result,
    path::{Path, PathBuf},
};

fn sample() -> Vec<u8> {
    (0..5_000_123).map(|i| (i % 251) as u8).collect()
}

pub(super) fn fixture() -> PathBuf {
    PathBuf::from(env::var_os("STEADY_FIXTURE_V3").expect("disposable fixture directory"))
}

#[test]
#[ignore = "writes a disposable fixture for another build"]
fn write() -> Result<()> {
    let path = fixture();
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
    repo.grant_once(OperationId::generate()?, &key.recipient()?, &[version])?
        .delivery?;
    repo.protect(Parity::RECOMMENDED)?;
    fs::write(
        path.join("reader"),
        [owner.identity()?, *key.secret()].as_flattened(),
    )?;
    // Only the synthetic credentials travel with the object directory.
    fs::remove_dir_all(source)?;
    Ok(())
}

#[test]
#[ignore = "restores and appends to another build's disposable fixture"]
fn read() -> Result<()> {
    let path = fixture();
    let key = fs::read(path.join("synthetic-secret"))?.try_into().unwrap();
    let open = || Repository::open(Disk::new(path.join("objects"))?, Credentials::Key(&key));
    let mut repo = open()?;
    assert!(repo.check_integrity(None).map_err(|e| e.cause)?.healthy());
    let snapshots = repo.snapshots()?;
    assert_eq!(snapshots.len(), 2);
    assert_eq!(repo.latest()?, Some(snapshots[1]));
    let dest = path.join("restored");
    repo.restore(snapshots[0].id, &dest)?;
    assert_eq!(fs::read(dest.join("report.bin"))?, sample());
    assert_eq!(fs::read(dest.join("private"))?, b"private");
    assert!(dest.join("empty").is_dir());
    let mut out = Vec::new();
    let file = repo.restore((snapshots[1].id, "export"), &mut out)?;
    assert_eq!(file.metadata, b"binary");
    assert_eq!(out, sample());
    let before = repo.verify_all(16, |_| Ok(()))?.blocks();
    let third = repo.backup_tree(&dest)?;
    drop(repo);
    let reopened = open()?;
    assert_eq!(reopened.snapshots()?.len(), 3);
    assert_eq!(reopened.latest()?, Some(third));
    assert_eq!(reopened.verify_all(16, |_| Ok(()))?.blocks(), before);
    reader(&path)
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
