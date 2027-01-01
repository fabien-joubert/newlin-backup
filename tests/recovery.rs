mod common;
use common::Memory;
use newlin::{access::*, backup::*, recovery::*, store::*, *};
use std::io::{self, Cursor, Result};

struct Fault(Memory, u8, bool);
impl WriteStore for Fault {
    fn is_empty(&self) -> Result<bool> {
        self.0.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        if key.as_bytes()[0] == self.1 && key != "c0000000000000001" {
            if self.2 {
                self.0.create(key, bytes)?
            }
            return Err(io::Error::other("connection lost"));
        }
        self.0.create(key, bytes)
    }
}
impl ReadStore for Fault {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(key)
    }
}
fn attempt(cut: u8, lost: bool) -> Result<()> {
    let mem = Memory::default();
    let owner = Owner::generate()?;
    let key = *owner.secret();
    let anchor = common::TestAnchor::default();
    let mut repo = RepositoryWriter::create(Fault(mem.clone(), cut, lost), owner, anchor.clone())?;

    let op = [7; 32];
    let input = vec![42; 65536];
    let mode = Compression::Raw;
    assert!(repo.resume(op, Cursor::new(&input), b"meta", mode).is_err());
    drop(repo);
    let mut r = RepositoryWriter::open(mem.clone(), Owner::from_secret(&key)?, anchor)?;

    assert_eq!(r.completed(op)?.is_some(), cut == b'c');
    if cut != b'r' || lost {
        assert!(
            r.resume(op, Cursor::new(b"changed"), b"meta", mode)
                .is_err()
        )
    }
    let id = r.resume(op, Cursor::new(&input), b"meta", mode)?;
    let count = mem.0.lock().unwrap().len();
    assert_eq!(r.resume(op, Cursor::new(&input), b"meta", mode)?, id);
    assert_eq!(r.completed(op)?, Some(id));
    assert!(
        r.resume(op, Cursor::new(&input), b"different", mode)
            .is_err()
    );
    assert_eq!(r.snapshot().sequence, 2);
    assert_eq!(r.verify()?, 1);
    let map = mem.0.lock().unwrap();
    assert_eq!(map.len(), count);
    if cut == b'o' || cut == b'c' {
        assert_eq!(
            map.iter()
                .filter(|(k, v)| k.starts_with('p') && v.len() >= 65536)
                .count(),
            1
        );
    }
    Ok(())
}
#[test]
fn retry_before_and_after_publication() -> Result<()> {
    for cut in *b"rpoc" {
        for lost in [false, true] {
            attempt(cut, lost)?
        }
    }
    Ok(())
}
#[test]
#[ignore = "repeat publication boundary fault injection"]
fn repeated_faults() -> Result<()> {
    for i in 0..100 {
        attempt(b"rpoc"[i % 4], (i / 4) % 2 == 0)?
    }
    Ok(())
}

#[test]
fn checked_batch_and_new_attempt() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let op = OperationId::generate()?;
    let mut add = |bytes: &[u8]| {
        repo.batch_once(
            op,
            &mut [Source {
                input: &mut Cursor::new(bytes),
                size: 5,
                digest: Digest::of(b"valid")?,
                metadata: b"id",
            }],
            Compression::Raw,
        )
    };
    assert!(add(b"val").is_err());
    assert!(add(b"wrong").is_err());
    let versions = add(b"valid")?;
    assert_eq!(add(b"valid")?, versions);
    assert_eq!(repo.verify()?, 1);
    assert!(
        repo.resume(op, Cursor::new(b"valid"), b"id", Compression::Raw)
            .is_err()
    );
    Ok(())
}
#[test]
fn retry_ignores_broken_staging() -> Result<()> {
    let mem = Memory::default();
    let anchor = common::TestAnchor::default();
    let owner = Owner::generate()?;
    let seed = *owner.secret();
    let op = OperationId::generate()?;
    let mut repo =
        RepositoryWriter::create(Fault(mem.clone(), b'o', false), owner, anchor.clone())?;
    assert!(
        repo.resume(op, Cursor::new(b"x"), b"", Compression::Raw)
            .is_err()
    );
    drop(repo);
    let mut repo = RepositoryWriter::open(mem.clone(), Owner::from_secret(&seed)?, anchor)?;
    for (name, row) in mem.0.lock().unwrap().iter_mut() {
        if name.starts_with('r') && row.len() > 100 {
            row[0] ^= 1
        }
    }
    assert!(
        repo.resume(op, Cursor::new(b"x"), b"", Compression::Raw)
            .is_err()
    );
    let version = repo.resume_attempt(op, 1, Cursor::new(b"x"), b"", Compression::Raw)?;
    assert_eq!(repo.completed(op.0)?, Some(version));
    Ok(())
}

#[test]
fn recovery_rejects_nested_disk_before_claiming_the_destination() -> Result<()> {
    use std::fs;
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let owner = Owner::generate()?;
    let path = std::env::temp_dir().join(format!(
        "recovery-{}",
        libsodium_rs::utils::bin2hex(&owner.identity()?)
    ));
    fs::create_dir(&path)?;
    let root = Temp(path);
    let mut repo = Repository::init(Disk::new(&root.0)?, &owner)?;
    repo.add(&b"data"[..], b"")?;
    let before = repo.usage()?;
    // An empty shard is legal and must remain empty.
    let nested = (0..=255)
        .map(|n| root.0.join(format!("{n:02x}")))
        .find(|path| !path.exists())
        .unwrap();
    fs::create_dir(&nested)?;
    let sources: &[&dyn ReadStore] = &[repo.storage()];
    let pin = repo.snapshot();
    let target = || Disk::new(&nested);
    assert!(recover_to(sources, target()?, repo.view_key()?, pin).is_err());
    let mode = RecoveryMode::Snapshot;
    assert!(recover_with_options(sources, target()?, repo.view_key()?, pin, mode).is_err());
    let mut state = common::TestAnchor::default();
    assert!(
        recover_resumable(sources, target()?, repo.view_key()?, pin, mode, &mut state).is_err()
    );
    assert!(state.load()?.is_none());
    assert!(target()?.is_empty()?);
    assert_eq!(repo.usage()?, before);
    assert_eq!(repo.verify()?, 1);
    Ok(())
}

#[test]
fn recovery_checks_remote_prefixes_of_every_source() -> Result<()> {
    struct Remote(&'static str, &'static str, Memory);
    impl ReadStore for Remote {
        fn remote_namespace(&self) -> Option<(&str, &str)> {
            Some((self.0, self.1))
        }
        fn location(&self) -> Result<Id> {
            self.2.location()
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            self.2.get(key)
        }
    }
    impl WriteStore for Remote {
        fn is_empty(&self) -> Result<bool> {
            self.2.is_empty()
        }
        fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
            self.2.create(key, bytes)
        }
    }
    let repo = Repository::init(Memory::default(), &Owner::generate()?)?;
    let second = Remote("bucket", "backup/data/", Memory::default());
    let copy = |bucket, prefix, target| {
        recover_to(
            &[repo.storage(), &second],
            Remote(bucket, prefix, target),
            repo.view_key()?,
            repo.snapshot(),
        )
    };
    for prefix in ["", "backup/", "backup/data/", "backup/data/copy/"] {
        let target = Memory::default();
        assert!(copy("bucket", prefix, target.clone()).is_err());
        assert!(target.is_empty()?);
    }
    copy("bucket", "backup/data-copy/", Memory::default())?;
    copy("other", "backup/data/copy/", Memory::default())?;
    Ok(())
}

#[test]
fn recover_from_complementary_copies() -> Result<()> {
    let first = Memory::default();
    let second = Memory::default();
    let owner = Owner::generate()?;
    let secret = *owner.secret();
    let view = || Owner::from_secret(&secret)?.view_key();
    let mut repo = RepositoryWriter::create(first.clone(), owner, common::TestAnchor::default())?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let v = repo.resume([91; 32], Cursor::new(b"first"), b"meta", Compression::Raw)?;
    repo.grant(&key.recipient()?, &[v])?.delivery?;
    repo.revoke(&key.recipient()?)?;
    for n in 0u8..16 {
        repo.add(&[n][..], b"")?;
    }
    repo.rebuild_indexes()?;
    assert_eq!(repo.completed([91; 32])?, Some(v));
    assert!(repo.grant(&key.recipient()?, &[v]).is_err());
    let pin = repo.snapshot();
    let target = Memory::default();
    *second.0.lock().unwrap() = first.0.lock().unwrap().clone();
    for (name, row) in first.0.lock().unwrap().iter_mut() {
        if name.starts_with('p') {
            row[0] ^= 1
        }
    }
    second.0.lock().unwrap().retain(|n, _| !n.starts_with('o'));
    let result = recover_to(&[&first, &second], target.clone(), view()?, pin)?;
    assert_eq!(result.verify()?, 17);
    Reader::open(target.clone(), key)?.restore(1, v, io::sink())?;
    assert!(recover_to(&[&first], Memory::default(), view()?, pin).is_err());
    assert!(recover_to(&[&first, &second], target, view()?, pin).is_err());
    assert!(repo.verify().is_err());
    Ok(())
}

#[test]
fn one_way_copy_retries_without_publishing_new_history() -> Result<()> {
    let mem = Memory::default();
    let owner = Owner::generate()?;
    let seed = *owner.secret();
    let mut repo = RepositoryWriter::create(mem.clone(), owner, common::TestAnchor::default())?;
    let mut copy = Memory::default();
    let checkpoint = repo.snapshot();
    recover_to(
        &[&mem],
        copy.clone(),
        Owner::from_secret(&seed)?.view_key()?,
        checkpoint,
    )?;
    for n in 0u8..10 {
        repo.add(&[n][..], b"")?;
    }
    let v = repo.add(&b"copy"[..], b"copy")?;
    let reader = ReaderKey::generate(checkpoint.repository)?;
    repo.grant(&reader.recipient()?, &[v])?.delivery?;
    assert!(
        repo.copy_since(&mut Fault(copy.clone(), b'p', true), checkpoint)
            .is_err()
    );
    let last = repo.copy_since(&mut copy, checkpoint)?;
    assert_eq!(last, repo.snapshot());
    let count = copy.0.lock().unwrap().len();
    assert_eq!(repo.copy_since(&mut copy, checkpoint)?, last);
    assert_eq!(copy.0.lock().unwrap().len(), count);
    let restored = Repository::open_at(copy.clone(), Owner::from_secret(&seed)?.view_key()?, last)?;
    assert_eq!(restored.verify()?, 11);
    Reader::open(copy, reader)?.restore(1, v, io::sink())?;
    let mut wrong = checkpoint;
    wrong.digest[0] ^= 1;
    assert!(repo.copy_since(&mut mem.clone(), wrong).is_err());
    Ok(())
}

#[test]
#[ignore = "two-pass mutation after a full progress group"]
fn changed_during_second_pass() -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    struct Changing {
        cursor: Cursor<Vec<u8>>,
        rewinds: usize,
    }
    impl Seek for Changing {
        fn seek(&mut self, to: SeekFrom) -> Result<u64> {
            if to == SeekFrom::Start(0) {
                self.rewinds += 1;
            }
            self.cursor.seek(to)
        }
    }
    impl Read for Changing {
        fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
            let first = self.cursor.position() == 0;
            let n = self.cursor.read(buf)?;
            if self.rewinds == 2 && first && n > 0 {
                buf[0] ^= 1
            }
            Ok(n)
        }
    }
    let mut repo = RepositoryWriter::create(
        Memory::default(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let op = OperationId::generate()?;
    let mut source = Changing {
        cursor: Cursor::new(vec![77; 68 << 20]),
        rewinds: 0,
    };
    assert!(
        repo.resume(op, &mut source, b"", Compression::Zstd(1))
            .is_err()
    );
    assert_eq!(repo.snapshot().sequence, 1);
    let version = repo.resume_attempt(op, 1, &mut source, b"", Compression::Zstd(1))?;
    assert_eq!(repo.completed(op.0)?, Some(version));
    assert_eq!(repo.verify()?, 1);
    Ok(())
}

#[test]
fn interrupted_copy_requires_recognized_target_then_reopens_independently() -> Result<()> {
    let source = Memory::default();
    let key = &Owner::from_secret(&[45; 32])?;
    let mut repo = Repository::init(source.clone(), key)?;
    let info = repo.backup_streams(&mut [Stream::new("one", &mut &b"test"[..])])?;
    let reader = ReaderKey::generate(repo.snapshot().repository)?;
    repo.grant(&reader.recipient()?, &[repo.entries(info.id)?[0].version])?
        .delivery?;
    for cut in *b"rpogc" {
        let target = Memory::default();
        let mut state = common::TestAnchor::default();
        let mode = RecoveryMode::Snapshot;
        let result = recover_resumable(
            &[&source],
            Fault(target.clone(), cut, true),
            repo.view_key()?,
            repo.snapshot(),
            mode,
            &mut state,
        );
        assert!(result.is_err());
        let inventory = target.0.lock().unwrap().clone();
        assert!(inventory.keys().any(|name| name.starts_with('r')));
        assert!(Repository::init(target.clone(), key).is_err());
        assert!(
            recover_resumable(
                &[&source],
                target.clone(),
                repo.view_key()?,
                repo.snapshot(),
                mode,
                &mut common::TestAnchor::default()
            )
            .is_err()
        );
        assert_eq!(*target.0.lock().unwrap(), inventory);
        let (_, report) = recover_resumable(
            &[&source],
            target.clone(),
            repo.view_key()?,
            repo.snapshot(),
            mode,
            &mut state,
        )?;
        assert!(report.unavailable_views.is_empty());
        let mut restored = Repository::open(target, key)?;
        assert_eq!(restored.latest()?, Some(info));
        let mut out = Vec::new();
        restored.restore((info.id, "one"), &mut out)?;
        assert_eq!(out, b"test");
        restored.backup_streams(&mut [Stream::new("two", &mut &b"more"[..])])?;
    }
    Ok(())
}

#[test]
fn obsolete_checkpoint_is_reported_but_data_loss_fails_both_modes() -> Result<()> {
    let source = Memory::default();
    let mut repo = Repository::init(source.clone(), &Owner::from_secret(&[13; 32])?)?;
    for n in 0..8 {
        repo.add(&[n][..], b"")?;
    }
    let old = source
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.starts_with('o'))
        .max_by_key(|(_, data)| data.len())
        .unwrap()
        .0
        .clone();
    repo.rebuild_indexes()?;
    source.0.lock().unwrap().remove(&old);
    let recover = |mode| {
        recover_with_options(
            &[&source],
            Memory::default(),
            repo.view_key()?,
            repo.snapshot(),
            mode,
        )
    };
    let (_, report) = recover(RecoveryMode::Snapshot)?;
    assert_eq!(report.unavailable_views, vec![9..=9]);
    assert!(recover(RecoveryMode::FullHistory).is_err());
    source.0.lock().unwrap().retain(|n, _| !n.starts_with('p'));
    assert!(recover(RecoveryMode::Snapshot).is_err());
    assert!(recover(RecoveryMode::FullHistory).is_err());
    Ok(())
}

#[test]
fn recovery_errors_identify_sources_without_transport_details() -> Result<()> {
    struct Denied(io::ErrorKind);
    impl ReadStore for Denied {
        fn location(&self) -> Result<Id> {
            Err(self.0.into())
        }
        fn get(&self, _: &str) -> Result<Option<Vec<u8>>> {
            Err(io::Error::new(self.0, "secret signed URL"))
        }
    }
    let mem = Memory::default();
    let repo = Repository::init(mem.clone(), &Owner::from_secret(&[11; 32])?)?;
    let absent = Memory::default();
    let bad = Memory::default();
    bad.create("c0000000000000001", b"invalid")?;
    let denied = Denied(io::ErrorKind::PermissionDenied);
    let broken = Denied(io::ErrorKind::Other);
    let error = recover_to(
        &[&absent, &denied, &broken, &bad],
        Memory::default(),
        repo.view_key()?,
        repo.snapshot(),
    )
    .err()
    .unwrap()
    .to_string();
    for message in [
        "source 1 missing",
        "source 2 access denied",
        "source 3 read failed",
        "source 4 invalid content",
    ] {
        assert!(error.contains(message), "{error}");
    }
    assert!(!error.contains("secret"));
    recover_to(
        &[&broken, &mem],
        Memory::default(),
        repo.view_key()?,
        repo.snapshot(),
    )?;
    Ok(())
}
