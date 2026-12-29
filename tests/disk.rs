use std::fs;
use steady_backup::*;
struct Lab(std::path::PathBuf);
impl Lab {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "backup-{}",
            libsodium_rs::utils::bin2hex(&Owner::generate().unwrap().identity().unwrap())
        ));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("data")).unwrap();
        Self(path)
    }
    fn anchor(&self) -> FileAnchor {
        FileAnchor::new(&self.0)
    }
    fn disk(&self) -> Disk {
        Disk::new(self.0.join("data")).unwrap()
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
#[test]
fn roundtrip() -> std::io::Result<()> {
    let lab = Lab::new();
    let owner = Owner::generate()?;
    let key = *owner.secret();
    let mut r = RepositoryWriter::create(lab.disk(), owner, lab.anchor())?;
    let empty = r.add(&[][..], b"empty")?;
    let input = vec![58; 5_000_001];
    let id = r.add(&input[..], b"binary")?;
    let head = r.snapshot();
    drop(r);
    let r = Repository::open(lab.disk(), Owner::from_secret(&key)?.view_key()?, head)?;
    let out = lab.0.join("out");
    assert_eq!(r.restore_file(id, &out)?.metadata, b"binary");
    assert!(r.restore_file(empty, &out).is_err());
    assert_eq!(fs::read(out)?, input);
    assert_eq!(r.verify()?, 2);
    assert!(Repository::open(lab.disk(), Owner::generate()?.view_key()?, head).is_err());
    assert!(lab.disk().get("../outside").is_err());
    Ok(())
}
#[test]
fn damaged_manifest_is_not_published() -> std::io::Result<()> {
    let lab = Lab::new();
    let mut r = RepositoryWriter::create(lab.disk(), Owner::generate()?, lab.anchor())?;
    let version = r.add(&b"synthetic"[..], b"")?;
    let pack = fs::read_dir(lab.0.join("data"))?
        .flatten()
        .flat_map(|d| fs::read_dir(d.path()).unwrap().flatten())
        .find(|e| e.file_name().to_string_lossy().starts_with('p'))
        .unwrap();
    fs::write(pack.path(), b"broken")?;
    let out = lab.0.join("incomplete");
    assert!(r.restore_file(version, &out).is_err());
    assert!(!out.exists());
    Ok(())
}

#[test]
fn single_publisher_lease() -> std::io::Result<()> {
    let lab = Lab::new();
    let owner = Owner::generate()?;
    let key = *owner.secret();
    let writer = RepositoryWriter::create(lab.disk(), owner, lab.anchor())?;
    assert!(RepositoryWriter::open(lab.disk(), Owner::from_secret(&key)?, lab.anchor()).is_err());
    let head = writer.snapshot();
    drop(writer);
    assert_eq!(
        RepositoryWriter::open(lab.disk(), Owner::from_secret(&key)?, lab.anchor())?.snapshot(),
        head
    );
    Ok(())
}

#[test]
fn old_or_incomplete_deposits_are_read_only() -> std::io::Result<()> {
    for name in ["c0000000000000001", "c0000000000000002"] {
        let lab = Lab::new();
        let data = include_bytes!("fixtures/v1-genesis.bin");
        lab.disk().create(name, data)?;
        assert!(RepositoryWriter::create(lab.disk(), Owner::generate()?, lab.anchor()).is_err());
        assert!(RepositoryWriter::open(lab.disk(), Owner::generate()?, lab.anchor()).is_err());
        assert!(Reader::open(lab.disk(), ReaderKey::generate([1; 32])?).is_err());
        assert_eq!(lab.disk().get(name)?.unwrap(), data);
        assert_eq!(fs::read_dir(&lab.0)?.count(), 1);
        assert_eq!(fs::read_dir(lab.0.join("data"))?.count(), 1);
    }
    Ok(())
}
#[cfg(unix)]
#[test]
fn root_removal_links_and_substitution() -> std::io::Result<()> {
    let lab = Lab::new();
    let store = lab.disk();
    let data = lab.0.join("data");
    let name = "c0000000000000001";
    store.create(name, b"issued")?;
    let object = data.join("01").join(name);
    fs::hard_link(&object, lab.0.join("link"))?;
    assert!(store.get(name).is_err());
    fs::remove_file(&object)?;
    std::os::unix::fs::symlink(lab.0.join("link"), &object)?;
    assert!(store.get(name).is_err());
    fs::rename(&data, lab.0.join("gone"))?;
    assert!(store.get(name).is_err());
    fs::create_dir(&data)?;
    assert!(store.get(name).is_err());
    assert!(store.create(name, b"replacement").is_err());
    Ok(())
}

#[test]
#[ignore = "requires STEADY_V1_BINARY pointing to a trusted v1 roundtrip executable"]
fn real_prior_binary() -> std::io::Result<()> {
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
        process::Command,
    };
    fn inventory(path: &Path, entries: &mut BTreeMap<PathBuf, Vec<u8>>) -> std::io::Result<()> {
        for entry in fs::read_dir(path)? {
            let path = entry?.path();
            if path.is_dir() {
                entries.insert(path.clone(), vec![]);
                inventory(&path, entries)?;
            } else {
                entries.insert(path.clone(), fs::read(path)?);
            }
        }
        Ok(())
    }
    let prior = std::env::var_os("STEADY_V1_BINARY").expect("trusted synthetic v1 producer");
    let lab = Lab::new();
    let fixture = lab.0.join("v1");
    let run = |mode: &str| -> std::io::Result<()> {
        assert!(
            Command::new(&prior)
                .arg(mode)
                .arg(&fixture)
                .status()?
                .success()
        );
        Ok(())
    };
    run("write")?;
    run("read")?;
    let mut before = BTreeMap::new();
    inventory(&lab.0, &mut before)?;
    let owner = || {
        Owner::from_secret(
            &fs::read(fixture.join("synthetic-secret"))?
                .try_into()
                .unwrap(),
        )
    };
    let store = || Disk::new(fixture.join("objects"));
    let pin = fs::read(fixture.join("checkpoint"))?;
    assert!(Snapshot::from_bytes(&pin).is_err());
    assert!(RepositoryWriter::create(store()?, owner()?, lab.anchor()).is_err());
    assert!(RepositoryWriter::open(store()?, owner()?, lab.anchor()).is_err());
    assert!(Reader::open(store()?, ReaderKey::generate([0; 32])?).is_err());
    let mut after = BTreeMap::new();
    inventory(&lab.0, &mut after)?;
    assert_eq!(before, after);
    run("read")?;
    run("reader")
}
