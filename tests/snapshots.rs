mod common;
use common::Memory;
use newlin::{audit::*, backup::*, recovery::*, store::*, *};
use std::{
    io::{self, Cursor, Result},
    sync::{Arc, Barrier},
};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[81; 32]).unwrap());
fn snapshot(
    repo: &mut RepositoryWriter<impl WriteStore>,
    name: &str,
    mut bytes: &[u8],
) -> Result<SnapshotInfo> {
    repo.backup_streams(&mut [Stream::new(name, &mut bytes)])
}

#[test]
fn secrets_discovery_and_incomplete_history() -> Result<()> {
    let mem = Memory::default();
    let owner = &Owner::generate()?;
    assert!(mem.is_empty()?);
    let mut repo = Repository::init(mem.clone(), owner)?;
    let first = snapshot(&mut repo, "database", b"old")?;
    let last = snapshot(&mut repo, "database", b"new")?;
    let original = mem.0.lock().unwrap().clone();
    assert!(Repository::init(mem.clone(), &KEY).is_err());
    assert!(Repository::open(mem.clone(), &KEY).is_err());
    assert_eq!(*mem.0.lock().unwrap(), original);
    let second = Repository::open(mem.clone(), owner)?;
    assert_eq!(second.snapshots()?, [first, last]);
    let mut bytes = Vec::new();
    second.restore((first.id, "database"), &mut bytes)?;
    assert_eq!(bytes, b"old");
    for key in [
        "c0000000000000001",
        "c0000000000000002",
        "c0000000000000003",
    ] {
        *mem.0.lock().unwrap() = original.clone();
        let data = mem.0.lock().unwrap().remove(key).unwrap();
        if key.ends_with('3') {
            // A complete, internally consistent old copy has no freshness oracle.
            assert_eq!(
                Repository::open_read_only(mem.clone(), owner)?.latest()?,
                Some(first)
            );
        } else {
            assert!(Repository::open(mem.clone(), owner).is_err());
            assert!(Repository::init(mem.clone(), owner).is_err());
        }
        let mut bad = data;
        *bad.last_mut().unwrap() ^= 1;
        mem.0.lock().unwrap().insert(key.to_owned(), bad);
        let before = mem.0.lock().unwrap().clone();
        assert!(Repository::open(mem.clone(), owner).is_err());
        assert_eq!(*mem.0.lock().unwrap(), before);
    }
    Ok(())
}

#[test]
fn failure_of_last_stream_does_not_publish() -> Result<()> {
    struct Failed;
    impl io::Read for Failed {
        fn read(&mut self, _: &mut [u8]) -> Result<usize> {
            Err(io::Error::other("failed producer"))
        }
    }
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let first = snapshot(&mut repo, "prior", b"intact")?;
    assert!(
        repo.backup_streams(&mut [
            Stream::new("one", &mut &b"data"[..]),
            Stream::new("two", &mut &b"ok"[..]),
            Stream::new("last", &mut Failed)
        ])
        .is_err()
    );
    let mut empty = io::empty();
    let mut bad = Stream::new("truncated", &mut empty);
    bad.size = Some(1);
    assert!(repo.backup_streams(&mut [bad]).is_err());
    let mut bytes = io::empty();
    let mut bad = Stream::new("wrong", &mut bytes);
    bad.digest = Some(Digest::of(b"expected")?);
    assert!(repo.backup_streams(&mut [bad]).is_err());
    assert!(
        repo.backup_streams(&mut [
            Stream::new("dup", &mut io::empty()),
            Stream::new("dup", &mut io::empty())
        ])
        .is_err()
    );
    drop(repo);
    let repo = Repository::open_read_only(mem, &KEY)?;
    assert_eq!(repo.snapshots()?, [first]);
    assert_eq!(repo.verify()?, 1);
    Ok(())
}

#[test]
fn stream_length_bounds_ingestion_and_replay() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    // Include the replay buffer, FastCDC prefix and maximum block boundaries.
    let data = vec![7; 4 * 1024 * 1024 + 128];
    for size in [0, 1, 65536, 256 * 1024 - 1, 256 * 1024, 4 * 1024 * 1024] {
        let op = OperationId::generate()?;
        let bytes = &data[..size];
        let digest = Digest::of(bytes)?;
        let before = repo.snapshot();
        let objects = mem.0.lock().unwrap().len();
        let mut run = |input: &[u8], declared, expected| {
            let mut cursor = Cursor::new(input);
            let mut stream = Stream::new("dump", &mut cursor);
            stream.size = Some(declared);
            stream.digest = expected;
            let result = repo.backup_once(op, BackupSource::Streams(&mut [stream]));
            assert_eq!(
                cursor.position(),
                declared.saturating_add(1).min(input.len() as u64)
            );
            result
        };
        let size = size as u64;
        assert!(run(&data, size, None).is_err());
        if size <= 1 {
            assert_eq!(mem.0.lock().unwrap().len(), objects);
        }
        assert!(run(bytes, u64::MAX, None).is_err());
        let saved = run(bytes, size, Some(digest))?;
        assert!(run(&data, size, Some(digest)).is_err());
        assert!(run(bytes, u64::MAX, None).is_err());
        assert!(run(bytes, size, Some(Digest::of(b"wrong")?)).is_err());
        assert_eq!(run(bytes, size, Some(digest))?, saved);
        assert_eq!(repo.snapshot().sequence, before.sequence + 1);
        let mut out = Vec::new();
        repo.restore((saved.id, "dump"), &mut out)?;
        assert_eq!(out, bytes);
    }
    assert_eq!(repo.verify()?, 6);
    Ok(())
}

#[test]
fn replay_binds_order_names_metadata_bytes_and_compression() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let operation = OperationId::generate()?;
    let mut publish = |name: &str, mut input: &[u8], meta: &[u8], mode| {
        let mut stream = Stream::new(name, &mut input);
        stream.metadata = meta;
        repo.backup_with_options(
            BackupSource::Streams(&mut [stream, Stream::new("empty", &mut io::empty())]),
            BackupOptions {
                compression: mode,
                operation: Some(operation),
            },
            None,
        )
        .map(|receipt| receipt.snapshot)
    };
    let first = publish("dump", b"content", b"meta", Compression::Raw)?;
    let inventory = mem.0.lock().unwrap().clone();
    assert_eq!(
        publish("dump", b"content", b"meta", Compression::Raw)?,
        first
    );
    assert!(publish("other", b"content", b"meta", Compression::Raw).is_err());
    assert!(publish("dump", b"changed", b"meta", Compression::Raw).is_err());
    assert!(publish("dump", b"content", b"altered", Compression::Raw).is_err());
    assert!(publish("dump", b"content", b"meta", Compression::Zstd(1)).is_err());
    let mut input = &b"content"[..];
    let mut stream = Stream::new("dump", &mut input);
    stream.metadata = b"meta";
    assert!(
        repo.backup_with_options(
            BackupSource::Streams(&mut [Stream::new("empty", &mut io::empty()), stream]),
            BackupOptions {
                compression: Compression::Raw,
                operation: Some(operation)
            },
            None,
        )
        .is_err()
    );
    assert_eq!(*mem.0.lock().unwrap(), inventory);
    assert_eq!(repo.snapshots()?, [first]);
    Ok(())
}

#[test]
fn invalid_level_cannot_reserve_or_replay_raw() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let before = mem.0.lock().unwrap().clone();
    let id = OperationId::generate()?;
    let mut input = Cursor::new(b"bytes");
    input.set_position(2);
    assert!(
        repo.resume(id, &mut input, b"", Compression::Zstd(10))
            .is_err()
    );
    assert_eq!(input.position(), 2);
    assert_eq!(*mem.0.lock().unwrap(), before);
    repo.resume(id, &mut input, b"", Compression::Raw)?;
    assert!(
        repo.resume(id, &mut input, b"", Compression::Zstd(0))
            .is_err()
    );
    assert!(repo.snapshots()?.is_empty());
    Ok(())
}

#[derive(Clone)]
struct Race(Memory, Arc<Barrier>);
impl ReadStore for Race {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(key)
    }
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.0.last_publication()
    }
}
impl WriteStore for Race {
    fn is_empty(&self) -> Result<bool> {
        self.0.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        if key.starts_with('c') {
            self.1.wait();
        }
        self.0.create(key, bytes)
    }
}
#[test]
fn simultaneous_initialization_and_publication_have_one_winner() -> Result<()> {
    let race = Race(Memory::default(), Arc::new(Barrier::new(2)));
    let run = |n| {
        let store = race.clone();
        std::thread::spawn(move || {
            Repository::init(store, &Owner::from_secret(&[n; 32])?).map(|_| n)
        })
    };
    let handles = [run(1), run(2)];
    let seeds: Vec<_> = handles
        .into_iter()
        .filter_map(|h| h.join().unwrap().ok())
        .collect();
    assert_eq!(seeds.len(), 1);
    let secret = [seeds[0]; 32];
    let write = |name: &'static str| {
        let store = race.clone();
        std::thread::spawn(move || {
            let mut repo = Repository::open(store, &Owner::from_secret(&secret)?)?;
            snapshot(&mut repo, name, name.as_bytes())
        })
    };
    let results = [write("one"), write("two")].map(|h| h.join().unwrap());
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .find_map(|r| r.as_ref().err())
            .unwrap()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    let mut repo = Repository::open(race.0, &Owner::from_secret(&secret)?)?;
    assert_eq!(repo.snapshots()?.len(), 1);
    snapshot(&mut repo, "next", b"after race")?;
    assert_eq!(repo.verify()?, 2);
    Ok(())
}

#[test]
fn catalog_corruption_or_cancellation_prevents_receipt() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let first = snapshot(&mut repo, "private name", b"a confidential payload")?;
    let original = mem.0.lock().unwrap().clone();
    for data in original.values() {
        for text in [b"private name".as_slice(), b"a confidential payload"] {
            assert!(!data.windows(text.len()).any(|part| part == text));
        }
    }
    let mut cancelled = false;
    let receipt = repo.verify_with_progress(1, |p| {
        if p.phase == VerificationPhase::Indexes && p.index_rows == 2 {
            cancelled = true;
            return Err(io::Error::other(
                "cancel after catalog header and first entry",
            ));
        }
        Ok(())
    });
    assert!(cancelled && receipt.is_err());
    for name in original
        .keys()
        .filter(|s| s.starts_with('o') || s.starts_with('p'))
    {
        mem.0.lock().unwrap().get_mut(name).unwrap()[0] ^= 1;
        assert!(repo.verify().is_err(), "{name}");
        *mem.0.lock().unwrap() = original.clone();
    }
    let mut fake = first.id;
    fake.0[31] ^= 1;
    assert!(repo.entries(fake).is_err());
    assert_eq!(repo.verify()?, 1);
    Ok(())
}

#[test]
fn restored_key_repository_needs_no_transfer_record() -> Result<()> {
    let source = Memory::default();
    let key = &Owner::generate()?;
    let mut repo = Repository::init(source.clone(), key)?;
    let first = snapshot(&mut repo, "backup", b"stored")?;
    let target = Memory::default();
    let mut transfer = common::TestAnchor::default();
    recover_resumable(
        &[&source],
        target.clone(),
        repo.view_key()?,
        repo.snapshot(),
        RecoveryMode::FullHistory,
        &mut transfer,
    )?;
    drop(transfer);
    drop(repo);
    drop(source);
    let mut repo = Repository::open(target, key)?;
    assert_eq!(repo.latest()?, Some(first));
    snapshot(&mut repo, "backup", b"new")?;
    assert_eq!(repo.verify()?, 2);
    Ok(())
}
