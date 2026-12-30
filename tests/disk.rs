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
fn diff_opaque_streams_keep_their_own_namespace_and_exact_names() -> std::io::Result<()> {
    let lab = Lab::new();
    let dir = lab.0.join("src");
    fs::create_dir_all(dir.join("a"))?;
    fs::write(dir.join("a/b"), b"same")?;
    let mut repo = Repository::init(lab.disk(), Credentials::Key(&[62; 32]))?;
    let tree = repo.backup_tree(&dir)?.id;
    let streams = repo
        .backup_streams(&mut [
            Stream::new("a/b", &mut &b"same"[..]),
            Stream::new("é", &mut &b"composed"[..]),
            Stream::new("e\u{301}", &mut &b"decomposed"[..]),
        ])?
        .id;
    let view = DiffView::Repository(&repo);
    let mut added = vec![];
    let mut removed = vec![];
    let report = diff_snapshots((&view, tree), (&view, streams), DiffMode::Fast, |e| {
        assert!(e.possible_rename.is_none());
        match e.kind {
            ChangeKind::Added => added.push(e.right.unwrap().name),
            ChangeKind::Removed => removed.push(e.left.unwrap().name),
            _ => panic!("a stream cannot replace a path"),
        }
        Ok(())
    })?;
    assert!(report.complete());
    assert_eq!(removed, ["a", "a/b"]);
    assert_eq!(added, ["a/b", "e\u{301}", "é"]);
    let file = diff_files(
        view.named(tree, "a/b")?,
        view.named(streams, "a/b")?,
        DiffBytes::Positions,
        |_| panic!(),
    )?;
    assert_eq!(file.changes, 0);
    Ok(())
}

#[test]
fn diff_tree_types_and_external_file() -> std::io::Result<()> {
    let lab = Lab::new();
    let dir = lab.0.join("src");
    fs::create_dir(&dir)?;
    let path = dir.join("file");
    let changing = dir.join("changing");
    fs::write(&path, [])?;
    fs::write(&changing, vec![1; 262_144])?;
    let mut repo = Repository::init(lab.disk(), Credentials::Key(&[62; 32]))?;
    let left = repo.backup_tree(&dir)?.id;
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    let right = repo.backup_tree(&dir)?.id;
    let view = DiffView::Repository(&repo);
    let s = diff_snapshots((&view, left), (&view, right), DiffMode::Verify, |e| {
        assert_eq!(e.kind, ChangeKind::TypeChanged);
        assert_eq!(e.right.unwrap().kind, EntryKind::Directory);
        Ok(())
    })?;
    assert_eq!(s.changes, 1);
    assert!(view.named(right, "file").is_err());
    let check = diff_files(
        view.named(left, "changing")?,
        DiffFile::external(&changing),
        DiffBytes::Include,
        |_| panic!(),
    )?;
    assert_eq!(check.changes, 0);
    fs::write(&changing, vec![2; 262_144])?;
    let mut changed = false;
    let err = diff_files(
        view.named(left, "changing")?,
        DiffFile::external(&changing),
        DiffBytes::Positions,
        |_| {
            if !changed {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&changing)?
                    .set_len(262_145)?;
                changed = true;
            }
            Ok(())
        },
    )
    .unwrap_err();
    assert!(changed);
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("right input"));
    Ok(())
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
    let r = Repository::open_at(lab.disk(), Owner::from_secret(&key)?.view_key()?, head)?;
    let out = lab.0.join("out");
    assert_eq!(r.restore_file(id, &out)?.metadata, b"binary");
    assert!(r.restore_file(empty, &out).is_err());
    assert_eq!(fs::read(out)?, input);
    assert_eq!(r.verify()?, 2);
    assert!(Repository::open_at(lab.disk(), Owner::generate()?.view_key()?, head).is_err());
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

#[test]
fn two_directory_snapshots_and_reader_scope() -> std::io::Result<()> {
    let lab = Lab::new();
    let src = lab.0.join("src");
    fs::create_dir_all(src.join("photos/hidden-empty"))?;
    fs::write(src.join("photos/photo.jpg"), b"first")?;
    fs::write(src.join("photos/note.txt"), b"note")?;
    fs::write(src.join("old"), [])?;
    let owner = Owner::generate()?;
    let key = Credentials::Key(owner.secret());
    let mut repo = Repository::init(lab.disk(), key)?;
    assert!(repo.backup_tree(&lab.0).is_err());
    let monday = repo.backup_tree(&src)?;
    fs::rename(src.join("old"), src.join("new"))?;
    fs::write(src.join("photos/photo.jpg"), b"second")?;
    fs::remove_file(src.join("photos/note.txt"))?;
    let tuesday = repo.backup_tree(&src)?;
    let private = repo
        .entries(monday.id)?
        .into_iter()
        .find(|e| e.name.ends_with(".txt"))
        .unwrap();
    let public = repo
        .entries(tuesday.id)?
        .into_iter()
        .find(|e| e.name.ends_with(".jpg"))
        .unwrap();
    let export = repo.backup_streams(&mut [
        Stream::new("public", &mut &b"second"[..]),
        Stream::new("hidden", &mut &b"second"[..]),
    ])?;
    let streams = repo.entries(export.id)?;
    let stream = streams[0].version;
    let reader = ReaderKey::generate(owner.identity()?)?;
    repo.grant(&reader.recipient()?, &[stream, public.version])?;
    repo.rebuild_indexes()?;
    drop(repo);
    let read = Reader::open(lab.disk(), reader)?;
    let mut names: Vec<_> = read.entries(1)?.into_iter().map(|e| e.name).collect();
    names.sort();
    assert_eq!(names, ["photos/photo.jpg", "public"]);
    assert!(read.restore(1, private.version, std::io::sink()).is_err());
    assert!(
        read.restore(1, streams[1].version, std::io::sink())
            .is_err()
    );
    let repo = Repository::open_view(lab.disk(), owner.view_key()?)?;
    assert_eq!(repo.latest()?, Some(export));
    assert_eq!(repo.snapshots()?, [monday, tuesday, export]);
    let a = lab.0.join("monday");
    let b = lab.0.join("tuesday");
    fs::create_dir(&b)?;
    repo.restore_tree(monday.id, &a)?;
    repo.restore_tree(tuesday.id, &b)?;
    assert_eq!(fs::read(a.join("photos/photo.jpg"))?, b"first");
    assert_eq!(fs::read(a.join("photos/note.txt"))?, b"note");
    assert!(a.join("old").is_file() && !a.join("new").exists());
    assert_eq!(fs::read(b.join("photos/photo.jpg"))?, b"second");
    assert!(b.join("new").is_file() && !b.join("old").exists());
    assert!(!b.join("photos/note.txt").exists());
    assert!(b.join("photos/hidden-empty").is_dir());
    assert_eq!(
        fs::metadata(b.join("photos/photo.jpg"))?.modified()?,
        public.modified.unwrap()
    );
    assert!(repo.restore_tree(monday.id, &b).is_err());
    assert_eq!(fs::read(b.join("photos/photo.jpg"))?, b"second");
    assert!(
        repo.restore_tree(monday.id, lab.0.join("data/restore"))
            .is_err()
    );
    assert!(!lab.0.join("data/restore").exists());
    assert!(
        repo.restore_tree(export.id, lab.0.join("not-a-tree"))
            .is_err()
    );
    assert_eq!(repo.verify_all(1, |_| Ok(()))?.blocks(), 3);
    Ok(())
}

#[cfg(unix)]
#[test]
fn unsafe_tree_aborts_before_publication() -> std::io::Result<()> {
    let lab = Lab::new();
    let src = lab.0.join("src");
    fs::create_dir(&src)?;
    let mut repo = Repository::init(lab.disk(), Credentials::Key(Owner::generate()?.secret()))?;
    let empty = repo.backup_tree(&src)?;
    assert_eq!(empty.entries, 0);
    let outside = lab.0.join("outside");
    fs::create_dir(&outside)?;
    let dest = lab.0.join("restore-link");
    std::os::unix::fs::symlink(&outside, &dest)?;
    assert!(repo.restore_tree(empty.id, &dest).is_err());
    assert_eq!(fs::read_dir(outside)?.count(), 0);
    fs::write(src.join("a"), b"normal")?;
    std::os::unix::fs::symlink(lab.0.join("data"), src.join("bad-link"))?;
    let err = repo.backup_tree(&src).unwrap_err();
    assert!(err.to_string().contains("bad-link"));
    assert_eq!(repo.snapshots()?, [empty]);
    assert_eq!(repo.verify()?, 0);
    Ok(())
}

#[test]
fn merged_catalog_includes_empty_trees_between_streams() -> std::io::Result<()> {
    let lab = Lab::new();
    let empty = lab.0.join("empty");
    fs::create_dir(&empty)?;
    let owner = Owner::generate()?;
    let key = Credentials::Key(owner.secret());
    let mut repo = Repository::init(lab.disk(), key)?;
    let mut expected = Vec::new();
    for n in 0..10u8 {
        expected.push(if n % 2 == 0 {
            repo.backup_streams(&mut [Stream::new("same", &mut &[n][..])])?
        } else {
            repo.backup_tree(&empty)?
        });
    }
    repo.rebuild_indexes()?;
    drop(repo);
    let view = Repository::open_read_only(lab.disk(), key)?;
    assert_eq!(view.snapshots()?, expected);
    assert_eq!(view.latest()?, expected.last().copied());
    assert_eq!(view.verify_all(1, |_| Ok(()))?.snapshots(), 10);
    Ok(())
}

#[test]
fn reject_legacy_and_incomplete_without_mutation() -> std::io::Result<()> {
    for data in [
        include_bytes!("fixtures/v1-genesis.bin").as_slice(),
        include_bytes!("fixtures/v2-genesis.bin").as_slice(),
        b"unknown",
    ] {
        for name in ["c0000000000000001", "c0000000000000002"] {
            let lab = Lab::new();
            lab.disk().create(name, data)?;
            for key in [
                Credentials::Password(b"example"),
                Credentials::Key(&[3; 32]),
            ] {
                assert!(Repository::init(lab.disk(), key).is_err());
                assert!(Repository::open(lab.disk(), key).is_err());
                assert!(Repository::open_read_only(lab.disk(), key).is_err());
            }
            assert_eq!(lab.disk().get(name)?.unwrap(), data);
            assert_eq!(fs::read_dir(lab.0.join("data"))?.count(), 1);
            assert_eq!(
                fs::read_dir(lab.0.join("data").join(&name[15..]))?.count(),
                1
            );
        }
    }
    Ok(())
}
