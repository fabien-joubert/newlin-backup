mod common;
use common::Memory;
use newlin::{access::*, backup::*, browse::*, parity::*, recovery::*, store::*, *};
use std::{
    fs,
    io::{self, Result, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[21; 32]).unwrap());
fn save(w: &mut RepositoryWriter<impl WriteStore>, mut bytes: &[u8]) -> Result<SnapshotInfo> {
    w.backup_streams(&mut [Stream::new("one", &mut bytes)])
}
fn keys(s: &Memory, kind: char) -> Vec<String> {
    s.0.lock()
        .unwrap()
        .keys()
        .filter(|k| k.starts_with(kind))
        .cloned()
        .collect()
}
fn bytes(s: &Memory) -> u64 {
    s.0.lock().unwrap().values().map(|b| b.len() as u64).sum()
}
fn lose(s: &Memory, key: &str) {
    s.0.lock().unwrap().remove(key).unwrap();
}
fn damage(s: &Memory, key: &str) {
    s.0.lock().unwrap().get_mut(key).unwrap()[0] ^= 1;
}

#[test]
fn active_at_backup_and_singleton_cost() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    assert_eq!(w.parity(), Parity::Off);
    let id = save(&mut w, b"pre-existing")?.id;
    let v = w.entries(id)?[0].version;
    assert!(keys(&s, 'y').is_empty());
    let before = bytes(&s);
    let estimate = w.estimate_protection(Parity::RECOMMENDED)?;
    assert_eq!(bytes(&s), before);
    assert_eq!(estimate.groups, 2);
    assert!(estimate.parity_bytes >= estimate.pack_bytes);
    let receipt = w.protect(Parity::Ten)?;
    assert_eq!(receipt.cost, estimate);
    assert_eq!(bytes(&s) - before, estimate.added_bytes);
    assert_eq!(
        estimate.added_bytes,
        estimate.parity_bytes + estimate.catalog_bytes
    );
    assert_eq!(w.protect(Parity::Ten)?.cost.added_bytes, 0);
    let prior = keys(&s, 'p').pop().unwrap();
    w.set_parity(Parity::Ten);
    save(&mut w, b"pre-existing")?;
    let latest = w.last_protection().unwrap();
    assert_eq!(latest.request.snapshot, w.snapshot());
    assert!(w.check_integrity(None).unwrap().healthy());
    damage(&s, &prior);
    let original = s.0.lock().unwrap().clone();
    assert!(w.verify().is_err());
    let mut events = vec![];
    let mut out = vec![];
    let (_, report) = w
        .restore_reported(
            v,
            &mut out,
            Some(&mut |event| {
                events.push(event);
                Ok(())
            }),
        )
        .unwrap();
    assert_eq!(out, b"pre-existing");
    assert!(!report.healthy());
    assert_eq!(report.incidents.len(), 1);
    assert_eq!(report.incidents[0].resolution, Resolution::Reconstructed);
    assert_eq!(report.incidents[0].damage, Damage::Corrupt);
    assert_eq!(
        events.last(),
        Some(&IntegrityEvent::Finished { success: true })
    );
    assert_eq!(report, w.check_file(v, None).unwrap().1);
    assert!(!w.check_integrity(None).unwrap().healthy());
    assert!(w.verify().is_err());
    assert_eq!(*s.0.lock().unwrap(), original);
    Ok(())
}

#[test]
fn opening_repairs_genesis_tip_and_index_without_writes() -> Result<()> {
    {
        let key = &KEY;
        let s = Memory::default();
        let mut w = Repository::init(s.clone(), key)?;
        save(&mut w, b"first")?;
        w.set_parity(Parity::Ten);
        let id = save(&mut w, b"second")?.id;
        let head = w.snapshot();
        let original = s.0.lock().unwrap().clone();
        for name in keys(&s, 'c').into_iter().chain(keys(&s, 'o')) {
            *s.0.lock().unwrap() = original.clone();
            lose(&s, &name);
            let repo = Repository::open_view(s.clone(), w.view_key()?)?;
            assert_eq!(repo.snapshot(), head);
            let pinned = Repository::open_at(s.clone(), w.view_key()?, head)?;
            let mut out = Vec::new();
            pinned.restore((id, "one"), &mut out)?;
            assert_eq!(out, b"second");
            assert!(!repo.check_integrity(None).unwrap().healthy());
            assert!(s.get(&name)?.is_none());
        }
        *s.0.lock().unwrap() = original.clone();
        let v = w.entries(id)?[0].version;
        lose(&s, "c0000000000000001");
        lose(&s, &keys(&s, 'p')[0]);
        let store = Repository::open_read_only(s.clone(), key)?;
        let mut out = vec![];
        store.restore(v, &mut out)?;
        assert_eq!(out, b"second");
        let (copy, r) = recover_with_options(
            &[&s],
            Memory::default(),
            w.view_key()?,
            head,
            RecoveryMode::FullHistory,
        )?;
        assert_eq!(r.protected_through, Some(head));
        assert!(
            r.incidents
                .iter()
                .any(|i| i.resolution == Resolution::Reconstructed)
        );
        assert!(copy.check_integrity(None).unwrap().healthy());
        assert_eq!(copy.verify()?, 2);
        let foreign = Memory::default();
        Repository::init(foreign.clone(), &Owner::from_secret(&[8; 32])?)?;
        s.0.lock().unwrap().insert(
            keys(&foreign, 'c')[0].replace('c', "b"),
            foreign.get("c0000000000000001")?.unwrap(),
        );
        assert!(Repository::open_read_only(s.clone(), key).is_err());
    }
    Ok(())
}
#[test]
fn failures_do_not_mask_source_or_overwrite_destination() -> Result<()> {
    struct Deny;
    impl Write for Deny {
        fn write(&mut self, _: &[u8]) -> Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    w.set_parity(Parity::Ten);
    let info = save(&mut w, b"data")?;
    let v = w.entries(info.id)?[0].version;
    let pack = keys(&s, 'p').pop().unwrap();
    lose(&s, &pack);
    let err = w.restore_reported(v, Deny, None).err().unwrap();
    assert!(!err.report.complete);
    assert_eq!(
        err.report.incidents[0].resolution,
        Resolution::Reconstructed
    );
    assert_eq!(err.cause.kind(), io::ErrorKind::PermissionDenied);
    let mut cancelled = |_: IntegrityEvent| Err(io::ErrorKind::Interrupted.into());
    let result = w.check_integrity(Some(&mut cancelled)).unwrap_err();
    assert_eq!(result.cause.kind(), io::ErrorKind::Interrupted);
    for key in keys(&s, 'y') {
        damage(&s, &key);
    }
    let err = w.check_file(v, None).err().unwrap();
    assert_eq!(
        err.report.incidents[0].resolution,
        Resolution::Unrecoverable
    );
    assert!(w.check_integrity(None).is_err());
    assert!(recover_to(&[&s], Memory::default(), w.view_key()?, w.snapshot()).is_err());
    Ok(())
}
#[test]
fn increase_replicates_without_new_publication_and_keeps_old_groups() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let mut ids = Vec::new();
    for i in 0..20u8 {
        ids.push(save(&mut w, &[i; 90])?.id);
    }
    let head = w.snapshot();
    let five = w.protect(Parity::Five)?;
    let copy = Memory::default();
    recover_to(&[&s], copy.clone(), w.view_key()?, head)?;
    let mut dest = copy.clone();
    let prior = keys(&s, 'y');
    let ten = w.protect(Parity::Ten)?;
    assert!(ten.cost.parity_bytes > five.cost.parity_bytes);
    assert_eq!(
        ten.cost.added_parity_bytes,
        ten.cost.parity_bytes - five.cost.parity_bytes
    );
    assert!(prior.iter().all(|n| s.get(n).unwrap().is_some()));
    assert_eq!(
        w.copy_since_with_protection(&mut dest, head)?,
        (head, Some(head))
    );
    assert_eq!(keys(&s, 'y'), keys(&dest, 'y'));
    let packs = keys(&s, 'p');
    assert_eq!(packs.len(), 20);
    lose(&s, &packs[2]);
    damage(&s, &packs[4]);
    let report = w.check_integrity(None).unwrap();
    assert_eq!(report.incidents.len(), 2);
    let repaired = recover_to(&[&s], Memory::default(), w.view_key()?, head)?;
    assert!(repaired.check_integrity(None).unwrap().healthy());
    lose(&s, &packs[9]);
    assert!(w.check_integrity(None).is_err());
    let (_, report) = recover_with_options(
        &[&s, &copy],
        Memory::default(),
        w.view_key()?,
        head,
        RecoveryMode::FullHistory,
    )?;
    assert!(
        report
            .incidents
            .iter()
            .any(|i| i.resolution == Resolution::Replica)
    );
    assert!(
        !report
            .incidents
            .iter()
            .any(|i| i.resolution == Resolution::Reconstructed)
    );
    for level in [Parity::Fifteen, Parity::Twenty] {
        let mut writer = Repository::open(copy.clone(), &KEY)?;
        let before = keys(&copy, 'y');
        writer.protect(level)?;
        assert!(keys(&copy, 'y').len() > before.len());
        assert_eq!(writer.snapshot(), head);
    }
    let mut writer = Repository::open(copy.clone(), &KEY)?;
    let strong = keys(&copy, 'y');
    writer.set_parity(Parity::Off);
    let unchanged = writer.estimate_protection(Parity::Off)?;
    assert_eq!(unchanged.added_bytes, 0);
    assert!(unchanged.retained_parity_bytes > 0);
    assert_eq!(unchanged.retained_parity_bytes, unchanged.parity_bytes);
    save(&mut writer, b"no protection")?;
    assert_eq!(strong, keys(&copy, 'y'));
    writer.set_parity(Parity::Five);
    save(&mut writer, b"catch up")?;
    let report = writer.check_integrity(None).unwrap();
    assert_eq!(report.protected_through, Some(writer.snapshot()));
    assert!(strong.iter().all(|k| copy.get(k).unwrap().is_some()));
    assert!(report.healthy());
    Ok(())
}
struct Fault {
    store: Memory,
    n: Arc<AtomicUsize>,
    after: bool,
}
impl ReadStore for Fault {
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.store.last_publication()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.store.get(key)
    }
}
impl WriteStore for Fault {
    fn is_empty(&self) -> Result<bool> {
        self.store.is_empty()
    }
    fn create(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if matches!(name.as_bytes()[0], b'b' | b'q' | b'k' | b'y')
            && self.n.fetch_sub(1, Ordering::Relaxed) == 1
        {
            if self.after {
                self.store.create(name, bytes)?;
            }
            return Err(io::Error::other("simulated interruption"));
        }
        self.store.create(name, bytes)
    }
}
#[test]
fn every_creation_boundary_can_resume_without_input_or_duplicate_backup() -> Result<()> {
    for after in [false, true] {
        for cut in 1..=17 {
            let s = Memory::default();
            let fault = Fault {
                store: s.clone(),
                n: Arc::new(AtomicUsize::new(cut)),
                after,
            };
            let mut w = Repository::init(fault, &KEY)?;
            w.set_parity(Parity::Ten);
            let op = OperationId::generate()?;
            let retry = |w: &mut RepositoryWriter<Fault>| {
                w.backup_once(
                    op,
                    BackupSource::Streams(&mut [Stream::new("one", &mut &b"data"[..])]),
                )
            };
            let error = retry(&mut w).unwrap_err();
            let failure = error
                .get_ref()
                .unwrap()
                .downcast_ref::<ProtectionError>()
                .unwrap();
            let request = ProtectionRequest::from_bytes(&failure.request.to_bytes())?;
            assert_eq!(request, failure.request);
            let info = w.latest()?.unwrap();
            assert_eq!(request.backup, Some(info.id));
            drop(w);
            let mut w = Repository::open(s.clone(), &KEY)?;
            let mut changed = request;
            changed.level = Parity::Five;
            assert!(w.resume_protection(changed).is_err());
            if cut == 1 {
                assert!(!w.check_integrity(None).unwrap().healthy());
            }
            if cut % 2 == 0 {
                assert_eq!(
                    w.backup_once(
                        op,
                        BackupSource::Streams(&mut [Stream::new("one", &mut &b"data"[..])])
                    )?,
                    info
                );
            } else {
                w.resume_protection(request)?;
            }
            assert_eq!(w.snapshot(), request.snapshot);
            assert_eq!(w.snapshots()?, [info]);
            assert_eq!(w.resume_protection(request)?.cost.added_bytes, 0);
            assert!(w.check_integrity(None).unwrap().healthy());
        }
    }
    Ok(())
}

#[test]
fn damage_to_redundancy_is_detected_even_if_data_is_intact() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    w.set_parity(Parity::Ten);
    let id = save(&mut w, b"ok")?.id;
    for kind in ['q', 'k', 'b', 'y'] {
        damage(&s, &keys(&s, kind)[0]);
    }
    let report = w.check_integrity(None).unwrap();
    assert!(!report.healthy());
    assert_eq!(report.incidents.len(), 4);
    let mut out = vec![];
    w.restore((id, "one"), &mut out)?;
    assert_eq!(out, b"ok");
    let copy = recover_to(&[&s], Memory::default(), w.view_key()?, w.snapshot())?;
    assert!(copy.check_integrity(None).unwrap().healthy());
    for name in keys(&s, 'k') {
        lose(&s, &name);
    }
    assert!(w.check_integrity(None).is_err());
    w.restore((id, "one"), io::sink())?;
    Ok(())
}

#[test]
fn disk_tree_preserves_empty_dirs_and_does_not_overwrite() -> Result<()> {
    let path = std::env::temp_dir().join(format!(
        "newlin-parity-{}",
        libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
    ));
    fs::create_dir(&path)?;
    let result = (|| {
        let source = path.join("source");
        let objects = path.join("objects");
        fs::create_dir_all(source.join("empty"))?;
        fs::create_dir(&objects)?;
        fs::write(source.join("text"), b"contents")?;
        let mut w = Repository::init(Disk::new(&objects)?, &KEY)?;
        w.set_parity(Parity::Ten);
        let id = w.backup_tree(&source)?.id;
        drop(w);
        for shard in fs::read_dir(&objects)? {
            for entry in fs::read_dir(shard?.path())? {
                let file = entry?;
                if file.file_name().to_string_lossy().starts_with('p') {
                    fs::remove_file(file.path())?;
                }
            }
        }
        let repo = Repository::open_read_only(Disk::new(&objects)?, &KEY)?;
        let out = path.join("restore");
        let (_, report) = repo.restore_reported(id, &out, None).unwrap();
        assert_eq!(report.incidents.len(), 1);
        assert!(out.join("empty").is_dir());
        assert_eq!(fs::read(out.join("text"))?, b"contents");
        assert!(repo.restore(id, &out).is_err());
        assert!(repo.restore(id, objects.join("bad")).is_err());
        let version = repo
            .entries(id)?
            .into_iter()
            .find(|e| e.kind == EntryKind::File)
            .unwrap()
            .version;
        assert!(
            repo.restore_file(version, objects.join("forbidden"))
                .is_err()
        );
        assert!(
            repo.restore_file_with_report(version, out.join("text"), None)
                .is_err()
        );
        Ok(())
    })();
    fs::remove_dir_all(path)?;
    result
}

#[test]
fn scoped_reader_needs_owner_and_repair_keeps_grants() -> Result<()> {
    let s = Memory::default();
    let mut repo =
        RepositoryWriter::create(s.clone(), Owner::generate()?, common::TestAnchor::default())?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let reader = || ReaderKey::from_secret(repo.snapshot().repository, key.secret());
    let saved = reader()?;
    let shared = repo.add(&b"shared"[..], b"")?;
    let pack = keys(&s, 'p')[0].clone();
    let private = repo.add(&b"private"[..], b"")?;
    repo.grant(&key.recipient()?, &[shared])?.delivery?;
    repo.protect(Parity::Ten)?;
    lose(&s, &pack);
    let limited = Reader::open(s.clone(), key)?;
    assert!(
        limited
            .restore(1, shared, io::sink())
            .err()
            .unwrap()
            .to_string()
            .contains("owner")
    );
    assert!(limited.restore(1, private, io::sink()).is_err());
    lose(&s, &keys(&s, 'g')[0]);
    let target = Memory::default();
    recover_to(&[&s], target.clone(), repo.view_key()?, repo.snapshot())?;
    let fixed = Reader::open(target, saved)?;
    assert_eq!(fixed.versions(1)?, Some(vec![shared]));
    fixed.restore(1, shared, io::sink())?;
    assert!(fixed.restore(1, private, io::sink()).is_err());
    Ok(())
}

#[test]
fn exact_pin_needs_no_listing_and_rejects_the_wrong_digest() -> Result<()> {
    struct NoList(Memory);
    impl ReadStore for NoList {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            self.0.get(key)
        }
    }
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    w.set_parity(Parity::Ten);
    let id = save(&mut w, b"verified")?.id;
    let head = w.snapshot();
    lose(&s, "c0000000000000002");
    let mut forged = head;
    forged.digest[1] ^= 1;
    assert!(Repository::open_at(NoList(s.clone()), w.view_key()?, forged).is_err());
    let pinned = Repository::open_at(NoList(s), w.view_key()?, head)?;
    let mut out = vec![];
    pinned.restore((id, "one"), &mut out)?;
    assert_eq!(out, b"verified");
    Ok(())
}

fn sample(len: usize, mut n: u64) -> Vec<u8> {
    (0..len)
        .map(|_| {
            n ^= n << 13;
            n ^= n >> 7;
            n ^= n << 17;
            n as u8
        })
        .collect()
}

#[test]
fn corrupted_late_extent_never_replays_output() -> Result<()> {
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), &KEY)?;
    let data = sample(9 * 1024 * 1024 + 3, 42);
    repo.set_parity(Parity::Ten);
    let id = repo
        .backup_with_options(
            BackupSource::Streams(&mut [Stream::new("x", &mut data.as_slice())]),
            BackupOptions {
                compression: Compression::Raw,
                operation: None,
            },
            None,
        )?
        .id;
    let v = repo.entries(id)?[0].version;
    let pack = keys(&s, 'p')[0].clone();
    s.0.lock().unwrap().get_mut(&pack).unwrap()[8 * 1024 * 1024] ^= 1;
    let mut out = vec![];
    let (_, report) = repo.restore_reported(v, &mut out, None).unwrap();
    assert_eq!(report.incidents[0].resolution, Resolution::Reconstructed);
    assert_eq!(out.len(), data.len());
    assert!(data == out);
    Ok(())
}

#[test]
fn old_request_cannot_be_redirected_to_a_later_or_foreign_backup() -> Result<()> {
    let s = Memory::default();
    let mut repo = Repository::init(
        Fault {
            store: s.clone(),
            n: Arc::new(AtomicUsize::new(1)),
            after: false,
        },
        &KEY,
    )?;
    repo.set_parity(Parity::Five);
    let failure = save(&mut repo, b"older").unwrap_err();
    let req = failure
        .get_ref()
        .unwrap()
        .downcast_ref::<ProtectionError>()
        .unwrap()
        .request;
    let mut fresh = Repository::open(s.clone(), &KEY)?;
    assert_eq!(fresh.parity(), Parity::Five);
    fresh.set_parity(Parity::Off);
    save(&mut fresh, b"newer")?;
    let head = fresh.snapshot();
    let receipt = fresh.resume_protection(req)?;
    assert_eq!(receipt.request.snapshot, req.snapshot);
    assert_eq!(fresh.snapshot(), head);
    assert_eq!(
        fresh.check_integrity(None).unwrap().protected_through,
        Some(req.snapshot)
    );
    let mut foreign = Repository::init(Memory::default(), &Owner::from_secret(&[6; 32])?)?;
    save(&mut foreign, b"older")?;
    assert!(foreign.resume_protection(req).is_err());
    let mut redirected = req;
    redirected.snapshot = head;
    assert!(fresh.resume_protection(redirected).is_err());
    Ok(())
}

#[test]
#[ignore = "measure actual object payload sizes and times on disposable synthetic inputs"]
fn protection_costs() -> Result<()> {
    use std::time::Instant;
    for (name, count, len, duplicate) in [
        ("tiny", 1, 16, false),
        ("small", 100, 256, false),
        ("repeated", 20, 64 * 1024, true),
        ("random", 20, 1024 * 1024, false),
        ("near-full", 2, 15 * 1024 * 1024, false),
    ] {
        let s = Memory::default();
        let mut repo = Repository::init(s.clone(), &KEY)?;
        for i in 0..count {
            let input = if duplicate {
                vec![42; len]
            } else {
                sample(len, i + 1)
            };
            save(&mut repo, &input)?;
        }
        let base = bytes(&s);
        for p in [Parity::Five, Parity::Ten, Parity::Fifteen, Parity::Twenty] {
            let target = Memory::default();
            *target.0.lock().unwrap() = s.0.lock().unwrap().clone();
            let mut writer = Repository::open(target.clone(), &KEY)?;
            let start = Instant::now();
            let cost = writer.protect(p)?.cost;
            let build = start.elapsed();
            assert_eq!(cost.added_bytes, bytes(&target) - base);
            let start = Instant::now();
            assert!(writer.check_integrity(None).unwrap().healthy());
            println!(
                "{name} rate={} base={base} parity={} catalog={} added={} overhead={:.3}% generation={build:?} check={:?}",
                p.percent(),
                cost.parity_bytes,
                cost.catalog_bytes,
                cost.added_bytes,
                cost.overhead_percent().unwrap(),
                start.elapsed()
            );
        }
    }
    Ok(())
}

#[test]
fn transport_faults_and_denied_reads_are_not_silent() -> Result<()> {
    struct Transport(Memory, bool);
    impl ReadStore for Transport {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            if self.1 && key.starts_with('p') {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.0.get(key)
        }
        fn range(&self, key: &str, offset: usize, length: usize) -> Result<Vec<u8>> {
            if self.1 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut raw = self.0.range(key, offset, length)?;
            raw[0] ^= 1;
            Ok(raw)
        }
    }
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), &KEY)?;
    repo.set_parity(Parity::Ten);
    let id = save(&mut repo, b"verified")?.id;
    let v = repo.entries(id)?[0].version;
    let open = |deny| {
        Repository::open_at(
            Transport(s.clone(), deny),
            repo.view_key()?,
            repo.snapshot(),
        )
    };
    let report = open(false)?.check_file(v, None).unwrap().1;
    assert_eq!(report.incidents[0].resolution, Resolution::Reread);
    let err = open(true)?.check_file(v, None).err().unwrap();
    assert_eq!(err.report.incidents[0].damage, Damage::Unreadable);
    let err = open(true)?.check_integrity(None).unwrap_err();
    assert!(!err.report.complete);
    assert_eq!(err.cause.kind(), io::ErrorKind::PermissionDenied);
    Ok(())
}

#[cfg(unix)]
#[test]
#[ignore = "measure protection and filesystem allocation on a private scratch directory"]
fn disk_protection_costs() -> Result<()> {
    use std::{os::unix::fs::MetadataExt, time::Instant};
    let path = std::env::temp_dir().join(format!(
        "newlin-measure-{}",
        libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
    ));
    fs::create_dir(&path)?;
    let measure = || -> Result<(u64, u64)> {
        let (mut payload, mut allocated) = (0, 0);
        for shard in fs::read_dir(&path)? {
            for object in fs::read_dir(shard?.path())? {
                let m = object?.metadata()?;
                payload += m.len();
                allocated += m.blocks() * 512;
            }
        }
        Ok((payload, allocated))
    };
    let run = (|| -> Result<()> {
        let mut writer = Repository::init(Disk::new(&path)?, &KEY)?;
        for i in 1..=20 {
            save(&mut writer, &sample(1024 * 1024, i))?;
        }
        println!("baseline {:?}", measure()?);
        let start = Instant::now();
        writer.protect(Parity::Ten)?;
        println!("initial {:?} {:?}", start.elapsed(), measure()?);
        let start = Instant::now();
        writer.protect(Parity::Twenty)?;
        println!("raise {:?} {:?}", start.elapsed(), measure()?);
        writer.set_parity(Parity::Twenty);
        let next = sample(1024 * 1024, 21);
        let start = Instant::now();
        save(&mut writer, &next)?;
        println!("incremental {:?} {:?}", start.elapsed(), measure()?);
        let start = Instant::now();
        assert!(writer.check_integrity(None).unwrap().healthy());
        println!("check {:?}", start.elapsed());
        Ok(())
    })();
    fs::remove_dir_all(path)?;
    run
}

struct BadSector(Memory, String, Option<io::ErrorKind>);
impl ReadStore for BadSector {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.0.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.0.last_protection()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        if self.1 != name {
            return self.0.get(name);
        }
        if let Some(kind) = self.2 {
            return Err(kind.into());
        }
        #[cfg(unix)]
        let code = libc::EIO;
        #[cfg(windows)]
        let code = 1117;
        Err(io::Error::from_raw_os_error(code))
    }
}
#[test]
fn media_errors_are_erasures_but_transport_and_access_failures_are_not() -> Result<()> {
    let store = Memory::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    repo.set_parity(Parity::Ten);
    let id = save(&mut repo, b"valuable")?.id;
    let version = repo.entries(id)?[0].version;
    for kind in ['p', 'b', 'k', 'c', 'q', 'o', 'y'] {
        let name = keys(&store, kind).remove(0);
        let source = BadSector(store.clone(), name.clone(), None);
        let read = Repository::open_read_only(source, &KEY)?;
        let mut out = vec![];
        read.restore(version, &mut out)?;
        assert_eq!(out, b"valuable");
        let report = read.check_integrity(None).unwrap();
        assert!(
            report
                .incidents
                .iter()
                .any(|i| i.object == name && i.damage == Damage::Unreadable)
        );
    }
    for kind in [
        io::ErrorKind::TimedOut,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::ConnectionReset,
    ] {
        let read = Repository::open_read_only(
            BadSector(store.clone(), keys(&store, 'p').remove(0), Some(kind)),
            &KEY,
        )?;
        assert_eq!(
            read.check_file(version, None).err().unwrap().cause.kind(),
            kind
        );
    }
    Ok(())
}

#[test]
fn historical_pin_can_use_future_parity_without_copying_future_versions() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let id = save(&mut w, b"first")?.id;
    let earlier = w.snapshot();
    let pack = keys(&s, 'p').remove(0);
    w.set_parity(Parity::Ten);
    save(&mut w, b"second")?;
    lose(&s, &pack);
    lose(&s, "c0000000000000002");
    let r = Repository::open_at(s.clone(), w.view_key()?, earlier)?;
    let mut out = vec![];
    r.restore((id, "one"), &mut out)?;
    assert_eq!(out, b"first");
    let mut wrong = earlier;
    wrong.digest[7] ^= 1;
    assert!(Repository::open_at(s.clone(), w.view_key()?, wrong).is_err());
    let copy = Memory::default();
    let r = recover_to(&[&s], copy.clone(), w.view_key()?, earlier)?;
    assert_eq!(r.snapshots()?.len(), 1);
    assert_eq!(r.snapshot(), earlier);
    assert!(keys(&copy, 'q').is_empty());
    assert_eq!(
        Repository::open_read_only(copy, &KEY)?.snapshots()?.len(),
        1
    );
    Ok(())
}

// A has no protection. B covers it. C is still the largest listed sequence
// even though every copy of its protection root fails authentication.
fn intermediate_protection(
    journal: bool,
    check: impl FnOnce(&Memory, ViewKey, Snapshot, Snapshot, Id) -> Result<()>,
) -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let id = save(&mut w, b"first")?.id;
    let version = w.entries(id)?[0].version;
    let a = w.snapshot();
    let pack = keys(&s, 'p').remove(0);
    w.set_parity(Parity::Ten);
    save(&mut w, b"second")?;
    let b = w.snapshot();
    let roots = keys(&s, 'q');
    save(&mut w, b"third")?;
    let c = w.snapshot();
    for key in keys(&s, 'q') {
        if !roots.contains(&key) {
            damage(&s, &key);
        }
    }
    assert_eq!(s.last_protection()?, c.sequence);
    if journal {
        lose(&s, &format!("c{:016x}", a.sequence));
    } else {
        lose(&s, &pack);
    }
    let before = s.0.lock().unwrap().clone();
    check(&s, w.view_key()?, a, b, version)?;
    assert_eq!(*s.0.lock().unwrap(), before);
    Ok(())
}

#[test]
fn intermediate_protection_restores_pack_with_exact_budget() -> Result<()> {
    intermediate_protection(false, |s, key, a, b, version| {
        let r = Repository::open_at(s.clone(), key, a)?;
        let mut out = vec![];
        let mut visits = vec![];
        let (_, report) = r
            .restore_with_search(
                version,
                &mut out,
                Some(3),
                Some(&mut |event| {
                    if let IntegrityEvent::Searching { sequence } = event {
                        visits.push(sequence);
                    }
                    Ok(())
                }),
            )
            .map_err(|e| e.cause)?;
        assert_eq!(visits, [a.sequence, s.last_protection()?, b.sequence]);
        assert_eq!(report.searched_positions, 3);
        assert_eq!(report.snapshot, a);
        assert_eq!(report.recoveries.last().unwrap().directory, b);
        assert_eq!(out, b"first");
        let err = r
            .restore_with_search(version, io::sink(), Some(2), None)
            .err()
            .unwrap();
        assert!(err.report.search_incomplete);
        assert_eq!(err.report.searched_positions, 2);
        assert_eq!(err.cause.kind(), io::ErrorKind::Interrupted);
        Ok(())
    })
}

#[test]
fn intermediate_protection_reopens_exact_journal_pin() -> Result<()> {
    intermediate_protection(true, |s, key, a, _, version| {
        let r = Repository::open_at(
            s.clone(),
            ViewKey::from_secret(key.repository(), key.secret())?,
            a,
        )?;
        assert_eq!(r.snapshot(), a);
        assert_eq!(r.snapshots()?.len(), 1);
        let mut out = vec![];
        r.restore(version, &mut out)?;
        assert_eq!(out, b"first");
        let mut wrong = a;
        wrong.digest[7] ^= 1;
        assert!(Repository::open_at(s.clone(), key, wrong).is_err());
        Ok(())
    })
}

#[test]
fn intermediate_protection_recovers_only_pinned_history() -> Result<()> {
    for journal in [false, true] {
        intermediate_protection(journal, |s, key, a, _, version| {
            let copy = Memory::default();
            let r = recover_to(&[s], copy.clone(), key, a)?;
            assert_eq!(r.snapshot(), a);
            assert_eq!(r.snapshots()?.len(), 1);
            assert!(keys(&copy, 'q').is_empty());
            let mut out = vec![];
            r.restore(version, &mut out)?;
            assert_eq!(out, b"first");
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn intermediate_protection_repairs_through_a_missing_tail_page() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    save(&mut w, b"first")?;
    let a = w.snapshot();
    let pack = keys(&s, 'p').remove(0);
    w.set_parity(Parity::Ten);
    save(&mut w, b"second")?;
    let b = w.snapshot();
    let pages = keys(&s, 'k');
    let roots = keys(&s, 'q');
    save(&mut w, b"third")?;
    let c = w.snapshot();

    // C still has five authentic roots. Only its new page and A's pack are lost.
    let added: Vec<_> = keys(&s, 'k')
        .into_iter()
        .filter(|k| !pages.contains(k))
        .collect();
    assert_eq!(added.len(), 5);
    for key in added {
        lose(&s, &key);
    }
    lose(&s, &pack);
    assert_eq!(s.last_protection()?, c.sequence);
    let before = s.0.lock().unwrap().clone();
    for (pin, coverage) in [(a, None), (b, Some(b)), (c, Some(b))] {
        let view = Repository::open_at(s.clone(), w.view_key()?, pin)?;
        let repaired = Memory::default();
        let full = Memory::default();
        let snapshot = Memory::default();
        let (r, repair_report) = view.repair(repaired.clone())?;
        let f = recover_to(&[&s], full.clone(), w.view_key()?, pin)?;
        let (v, view_report) = recover_with_options(
            &[&s],
            snapshot.clone(),
            w.view_key()?,
            pin,
            RecoveryMode::Snapshot,
        )?;
        for report in [repair_report, view_report] {
            assert_eq!(report.protected_through, coverage);
            assert!(report.unavailable_views.is_empty());
            assert!(
                report
                    .incidents
                    .iter()
                    .any(|i| i.object == pack && i.resolution == Resolution::Reconstructed)
            );
        }
        for (copy, target) in [(r, repaired), (f, full), (v, snapshot)] {
            assert_eq!(copy.snapshot(), pin);
            assert_eq!(copy.verify()?, pin.sequence - 1);
            if coverage.is_some() {
                assert_eq!(keys(&target, 'q'), roots);
                assert_eq!(keys(&target, 'k'), pages);
            } else {
                assert!(keys(&target, 'q').is_empty());
                assert!(keys(&target, 'k').is_empty());
            }
        }
    }
    assert_eq!(*s.0.lock().unwrap(), before);
    Ok(())
}

#[test]
fn intermediate_protection_finds_a_catalog_above_a_stale_hint() -> Result<()> {
    struct Stale(Memory, u64);
    impl ReadStore for Stale {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
            self.0.get(name)
        }
        fn last_protection(&self) -> Result<u64> {
            Ok(self.1)
        }
    }

    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    w.set_parity(Parity::Ten);
    save(&mut w, b"old")?;
    let hint = w.snapshot().sequence;
    let packs = keys(&s, 'p');
    let saved = save(&mut w, b"intermediate")?;
    let pack = keys(&s, 'p')
        .into_iter()
        .find(|p| !packs.contains(p))
        .unwrap();
    w.set_parity(Parity::Off);
    save(&mut w, b"unprotected tip")?;
    lose(&s, &pack);

    let view = Repository::open_at(Stale(s, hint), w.view_key()?, w.snapshot())?;
    let (copy, _) = view.repair(Memory::default())?;
    assert_eq!(copy.snapshot(), w.snapshot());
    assert_eq!(copy.verify()?, 3);
    let mut bytes = Vec::new();
    copy.restore((saved.id, "one"), &mut bytes)?;
    assert_eq!(bytes, b"intermediate");
    Ok(())
}

#[test]
fn intermediate_protection_does_not_rescan_a_broken_shared_suffix() -> Result<()> {
    struct CountPages(Memory, AtomicUsize);
    impl ReadStore for CountPages {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
            if name.starts_with('k') {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
            self.0.get(name)
        }
    }
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    w.set_parity(Parity::Ten);
    save(&mut w, b"first")?;
    let first = w.snapshot();
    let pages = keys(&s, 'k');
    let pack = keys(&s, 'p').remove(0);
    save(&mut w, b"lost page")?;
    let lost: Vec<_> = keys(&s, 'k')
        .into_iter()
        .filter(|k| !pages.contains(k))
        .collect();
    for i in 0..10u8 {
        save(&mut w, &[i])?;
    }
    for key in lost {
        lose(&s, &key);
    }
    lose(&s, &pack);
    let source = CountPages(s, AtomicUsize::new(0));
    let (_, report) = recover_with_options(
        &[&source],
        Memory::default(),
        w.view_key()?,
        w.snapshot(),
        RecoveryMode::FullHistory,
    )?;
    assert_eq!(report.protected_through, Some(first));
    // The failed load reads ten pages and five missing copies just once.
    // Only the intact first page is then loaded and read again for the copy.
    assert!(source.1.load(Ordering::Relaxed) <= 10 + 5 + 2);
    Ok(())
}

#[test]
fn intermediate_protection_retries_after_failed_reconstruction() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    save(&mut w, b"first")?;
    let pack = keys(&s, 'p').remove(0);
    // Protect the same history independently. A groups its pack alone,
    // while B groups it with another pack and has lost its checks.
    let other = Memory::default();
    *other.0.lock().unwrap() = s.0.lock().unwrap().clone();
    Repository::open(other.clone(), &KEY)?.protect(Parity::Ten)?;
    w.set_parity(Parity::Ten);
    save(&mut w, b"second")?;
    for key in keys(&s, 'y') {
        lose(&s, &key);
    }
    for (name, value) in other.0.lock().unwrap().iter() {
        if matches!(name.as_bytes()[0], b'q' | b'k' | b'y') {
            s.create(name, value)?;
        }
    }
    lose(&s, &pack);
    let (copy, report) = w.repair(Memory::default())?;
    // A supplies the bytes. B's intact catalog lets us regenerate its checks.
    assert_eq!(report.protected_through, Some(w.snapshot()));
    assert_eq!(copy.verify()?, 2);
    assert!(copy.check_integrity(None).unwrap().healthy());
    Ok(())
}

#[test]
fn intermediate_protection_skips_a_signed_fork_at_an_earlier_position() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    save(&mut w, b"common")?;
    let a = w.snapshot();
    let pack = keys(&s, 'p').remove(0);
    w.protect(Parity::Ten)?;
    let other = Memory::default();
    *other.0.lock().unwrap() = s.0.lock().unwrap().clone();
    save(&mut w, b"selected")?;
    let b = w.snapshot();
    w.protect(Parity::Ten)?;
    let last = keys(&s, 'q').pop().unwrap();
    let authentic = s.get(&last)?.unwrap();
    save(&mut w, b"tip")?;
    let mut branch = Repository::open(other.clone(), &KEY)?;
    branch.set_parity(Parity::Ten);
    save(&mut branch, b"other")?;
    for (name, value) in other.0.lock().unwrap().iter() {
        if matches!(name.as_bytes()[0], b'q' | b'k' | b'y') {
            s.0.lock().unwrap().insert(name.clone(), value.clone());
        }
    }
    lose(&s, &pack);
    let (copy, report) = w.repair(Memory::default())?;
    assert_eq!(report.protected_through, Some(a));
    assert_eq!(copy.snapshot(), w.snapshot());
    assert_eq!(copy.verify()?, 3);
    // A single correct copy behind four authentic but unrelated roots suffices.
    s.0.lock().unwrap().insert(last, authentic);
    let (copy, report) = w.repair(Memory::default())?;
    assert_eq!(report.protected_through, Some(b));
    assert_eq!(copy.verify()?, 3);
    Ok(())
}

#[test]
fn intermediate_protection_excludes_unrelated_signed_branch() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let id = save(&mut w, b"common")?.id;
    let version = w.entries(id)?[0].version;
    let pack = keys(&s, 'p').remove(0);
    let other = Memory::default();
    *other.0.lock().unwrap() = s.0.lock().unwrap().clone();
    save(&mut w, b"selected")?;
    let pin = w.snapshot();

    // The branch shares the missing pack and signing key, but it contains
    // a different publication at the requested sequence.
    let mut branch = Repository::open(other.clone(), &KEY)?;
    save(&mut branch, b"other")?;
    branch.set_parity(Parity::Ten);
    save(&mut branch, b"later")?;
    for (name, value) in other.0.lock().unwrap().iter() {
        if matches!(name.as_bytes()[0], b'q' | b'k' | b'y' | b'b') {
            s.0.lock().unwrap().insert(name.clone(), value.clone());
        }
    }
    assert!(s.last_protection()? > pin.sequence);
    lose(&s, &pack);
    let r = Repository::open_at(s.clone(), w.view_key()?, pin)?;
    assert!(r.restore(version, io::sink()).is_err());
    assert!(recover_to(&[&s], Memory::default(), w.view_key()?, pin).is_err());
    Ok(())
}

#[test]
fn intermediate_protection_nested_journal_obeys_file_budget() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let id = save(&mut w, b"first")?.id;
    let version = w.entries(id)?[0].version;
    let pack = keys(&s, 'p').remove(0);
    w.protect(Parity::Ten)?;
    save(&mut w, b"second")?;
    let pin = w.snapshot();
    let r = Repository::open_at(s.clone(), w.view_key()?, pin)?;
    lose(&s, &pack);
    lose(&s, &format!("c{:016x}", pin.sequence));
    let err = r
        .restore_with_search(version, io::sink(), Some(1), None)
        .err()
        .unwrap();
    assert_eq!(err.cause.kind(), io::ErrorKind::Interrupted);
    assert!(err.report.search_incomplete);
    assert_eq!(err.report.searched_positions, 1);
    Ok(())
}

#[test]
fn intact_genesis_can_find_protection_without_bootstrap_copies() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let id = save(&mut w, b"first")?.id;
    w.protect(Parity::Ten)?;
    for name in keys(&s, 'b') {
        lose(&s, &name);
    }
    let r = Repository::open_read_only(s.clone(), &KEY)?;
    let rep = r.check_integrity(None).unwrap();
    assert_eq!(rep.incidents.len(), 5);
    assert_eq!(rep.protected_through, Some(w.snapshot()));
    lose(&s, &keys(&s, 'p')[0]);
    let mut out = vec![];
    r.restore((id, "one"), &mut out)?;
    assert_eq!(out, b"first");
    Ok(())
}

#[test]
fn seeded_corruption_matrix_respects_group_budget() -> Result<()> {
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), &KEY)?;
    let mut versions = vec![];
    for i in 0..20u8 {
        let entry = save(&mut repo, &[i; 1024])?;
        versions.push(repo.entries(entry.id)?[0].version);
    }
    let packs = keys(&s, 'p');
    assert_eq!(packs.len(), 20);
    let mut seed = 0xa374217fe6d839u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    for level in [Parity::Five, Parity::Ten, Parity::Fifteen, Parity::Twenty] {
        repo.protect(level)?;
        let budget = level.shards(20)?;
        let baseline = s.0.lock().unwrap().clone();
        for trial in 0..12 {
            let mut selected = std::collections::BTreeSet::new();
            while selected.len() < budget {
                let idx = next() % packs.len();
                if !selected.insert(idx) {
                    continue;
                }
                let name = &packs[idx];
                let pos = next() % baseline[name].len();
                match next() % 3 {
                    0 => lose(&s, name),
                    1 => s.0.lock().unwrap().get_mut(name).unwrap().truncate(pos),
                    _ => s.0.lock().unwrap().get_mut(name).unwrap()[pos] ^= 1 << (next() % 8),
                }
            }
            let check = repo.check().unwrap();
            assert_eq!(check.incidents.len(), budget);
            assert_eq!(check.protection, ProtectionStatus::RepairRequired);
            assert!(
                check
                    .incidents
                    .iter()
                    .all(|i| i.resolution == Resolution::Reconstructed)
            );
            let (mut output, index) = (vec![], next() % versions.len());
            repo.restore(versions[index], &mut output)?;
            assert_eq!(output, vec![index as u8; 1024]);
            let extra = (0..packs.len()).find(|n| !selected.contains(n)).unwrap();
            lose(&s, &packs[extra]);
            assert!(repo.check().is_err(), "rate={level:?} trial={trial}");
            *s.0.lock().unwrap() = baseline.clone();
        }
    }
    Ok(())
}

#[test]
fn oversized_disk_object_uses_parity_without_rewriting_it() -> Result<()> {
    let path = std::env::temp_dir().join(format!(
        "newlin-oversized-{}",
        libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
    ));
    fs::create_dir(&path)?;
    let outcome = (|| {
        let mut repo = Repository::init(Disk::new(&path)?, &KEY)?;
        repo.set_parity(Parity::Ten);
        let saved = save(&mut repo, b"valuable")?;
        drop(repo);
        let mut packs = vec![];
        for shard in fs::read_dir(&path)? {
            for entry in fs::read_dir(shard?.path())? {
                let file = entry?;
                if file.file_name().to_string_lossy().starts_with('p') {
                    packs.push(file.path());
                }
            }
        }
        assert_eq!(packs.len(), 1);
        let length = MAX_OBJECT as u64 + 1;
        fs::OpenOptions::new()
            .write(true)
            .open(&packs[0])?
            .set_len(length)?;
        let r = Repository::open_read_only(Disk::new(&path)?, &KEY)?;
        let mut output = vec![];
        let (_, report) = r
            .restore_reported((saved.id, "one"), &mut output, None)
            .unwrap();
        assert_eq!(output, b"valuable");
        assert_eq!(report.incidents[0].resolution, Resolution::Reconstructed);
        assert_eq!(fs::metadata(&packs[0])?.len(), length);
        Ok(())
    })();
    fs::remove_dir_all(&path)?;
    outcome
}
