#[allow(dead_code)]
mod common;
use AuditLevel::*;
use AuditStatus::*;
use AuditTarget as T;
use common::Memory;
use std::{
    fs,
    io::{ErrorKind, Result},
    path::PathBuf,
};
use steady_backup::{access::*, audit::*, backup::*, parity::*, store::*, *};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[45; 32]).unwrap());
fn options(level: AuditLevel) -> AuditOptions {
    AuditOptions {
        level,
        ..Default::default()
    }
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Result<Self> {
        let p = std::env::temp_dir().canonicalize()?.join(format!(
            "audit-{}-{:x?}",
            std::process::id(),
            &OperationId::generate()?.0[..8]
        ));
        fs::create_dir(&p)?;
        Ok(Self(p))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn pack(mem: &Memory) -> String {
    mem.0
        .lock()
        .unwrap()
        .keys()
        .find(|k| k.starts_with('p'))
        .unwrap()
        .clone()
}
#[test]
fn targets_history_rights_and_sampling() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let v = repo.add(&b"shared"[..], b"standalone")?;
    let empty = repo.add(&b""[..], b"")?;
    let id = repo
        .backup_streams(&mut [
            Stream::new("one", &mut &b"shared"[..]),
            Stream::new("two", &mut &b"other"[..]),
        ])?
        .id;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    repo.grant_once(OperationId::generate()?, &key.recipient()?, &[v])?
        .delivery?;
    let reader = Reader::open(mem.clone(), key)?;
    assert_eq!(reader.audit(1, T::File(v), Integrity)?.logical_bytes, 6);
    assert_eq!(reader.audit(1, T::Metadata, Structure)?.versions, 1);
    assert_eq!(
        reader.audit(1, T::File(empty), Integrity)?.status,
        Incomplete(ErrorKind::PermissionDenied)
    );
    assert_eq!(
        reader.audit(1, T::Journal, Structure).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert!(reader.audit(1, T::File(v), Recoverability).is_err());
    let mut ids = vec![];
    repo.visit_blocks(|id| {
        ids.push(id);
        Ok(())
    })?;
    assert_eq!(ids.len(), 2);
    let initial = mem.0.lock().unwrap().clone();
    for level in [Structure, Integrity, Recoverability] {
        for target in [
            T::File(v),
            T::File(empty),
            T::Block(ids[0]),
            T::FileBlock {
                version: v,
                offset: 5,
            },
            T::Snapshot(id),
            T::Journal,
            T::Navigation(id),
            T::Metadata,
            T::Indexes,
            T::Parity,
            T::Repository,
        ] {
            let report = repo.audit(target, options(level))?;
            assert_eq!(report.status, Complete, "{report:?}");
            assert_eq!(report.snapshot, repo.snapshot());
            assert_eq!(report.location, mem.location()?);
            if level == Structure {
                assert_eq!(report.logical_bytes, 0)
            }
            match target {
                T::Repository | T::Metadata => {
                    assert_eq!((report.versions, report.snapshots), (4, 1))
                }
                T::Journal | T::Indexes => {
                    assert_eq!(report.publications, repo.snapshot().sequence)
                }
                T::Snapshot(_) => assert_eq!(report.versions, 2),
                T::FileBlock { .. } => assert_eq!((report.blocks, report.versions), (1, 0)),
                _ => {}
            }
        }
    }
    assert_eq!(
        repo.audit(
            T::FileBlock {
                version: v,
                offset: 6
            },
            options(Integrity)
        )?
        .status,
        Incomplete(ErrorKind::InvalidInput)
    );
    let blocks = repo.audit(T::Repository, AuditOptions::sample(100))?;
    assert_eq!(
        (blocks.population, blocks.blocks, blocks.versions),
        (2, 2, 0)
    );
    assert_eq!(blocks.selected, ids);
    assert!(blocks.parity.is_none());
    let sample = AuditOptions {
        sample: Some(AuditSample::Versions(8)),
        ..Default::default()
    };
    let files = repo.audit(T::Repository, sample)?;
    assert_eq!(
        (files.population, files.versions, files.logical_bytes),
        (4, 4, 17)
    );
    assert!(files.selected.contains(&empty));
    assert!(repo.audit(T::Repository, AuditOptions::sample(0)).is_err());
    assert!(repo.audit(T::File(v), sample).is_err());
    assert_eq!(*mem.0.lock().unwrap(), initial);
    Ok(())
}
#[test]
fn same_size_corruption_and_loss_simulation() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let v = repo.add(&b"data"[..], b"")?;
    repo.protect(Parity::Twenty)?;
    let simulation = AuditOptions {
        simulate_loss: true,
        ..options(Recoverability)
    };
    let original = mem.0.lock().unwrap().clone();
    let result = repo.audit(T::Repository, simulation)?;
    assert_eq!(result.status, Complete, "{result:?}");
    assert!(result.recalculated_groups > 0);
    assert_eq!(result.simulated_groups, result.recalculated_groups);
    assert_eq!(result.parity.unwrap().incidents.len(), 0);
    assert_eq!(original, *mem.0.lock().unwrap());
    let name = pack(&mem);
    mem.0.lock().unwrap().get_mut(&name).unwrap()[0] ^= 1;
    assert_eq!(repo.audit(T::File(v), options(Structure))?.status, Complete);
    assert_eq!(
        repo.audit(T::Metadata, options(Integrity))?.status,
        Complete
    );
    assert_eq!(
        repo.audit(T::File(v), options(Integrity))?.status,
        Incomplete(ErrorKind::InvalidData)
    );
    let sample = repo.audit(T::Repository, AuditOptions::sample(1))?;
    assert_eq!((sample.unreadable, sample.blocks), (1, 0));
    let corrupt = repo.audit(T::Parity, options(Integrity))?.parity.unwrap();
    assert!(
        corrupt
            .incidents
            .iter()
            .any(|i| i.object == name && i.damage == Damage::Corrupt)
    );
    assert!(corrupt.margins.iter().any(|m| m.missing_units == 1));
    for target in [T::File(v), T::Repository] {
        let r = repo.audit(target, options(Recoverability))?;
        assert_eq!(r.status, Complete, "{r:?}");
        assert_eq!(r.logical_bytes, 4);
        assert!(
            r.recovery
                .unwrap()
                .incidents
                .iter()
                .any(|i| i.object == name && i.resolution == Resolution::Reconstructed)
        );
    }
    mem.0.lock().unwrap().remove(&name);
    let r = repo.audit(T::Parity, simulation)?;
    assert_eq!(r.status, Complete, "{r:?}");
    assert!(
        r.parity
            .unwrap()
            .incidents
            .iter()
            .any(|i| i.object == name && i.damage == Damage::Missing)
    );
    assert!(repo.verify_all(1, |_| Ok(())).is_err());
    assert!(!mem.0.lock().unwrap().contains_key(&name));
    Ok(())
}
#[test]
fn restart_in_file_and_reject_wrong_campaign() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let mut random = 7u64;
    let data: Vec<_> = (0..(10 << 20))
        .map(|_| {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            (random >> 56) as u8
        })
        .collect();
    let v = repo.add(data.as_slice(), b"")?;
    let dir = Temp::new()?;
    let file = T::File(v);
    let opt = options(Integrity);
    let direct = repo.audit(file, opt)?;
    let budget = AuditBudget {
        requests: 1,
        ..Default::default()
    };
    let too_small = repo.audit_pass(
        file,
        opt,
        &dir.0,
        AuditBudget {
            requests: 1,
            bytes: 1,
        },
    )?;
    assert_eq!(too_small.status, BudgetTooSmall);
    assert!(
        repo.audit_pass(file, options(Structure), &dir.0, budget)
            .is_err()
    );
    assert!(repo.audit_pass(T::Journal, opt, &dir.0, budget).is_err());
    let mut total = 0;
    let mut last = 0;
    let mut inside = 0;
    for _ in 0..1000 {
        let view = Repository::open_read_only(mem.clone(), &KEY)?;
        let r = view.audit_pass(file, opt, &dir.0, budget)?;
        total += r.traffic.bytes;
        assert!(r.traffic.gets + r.traffic.ranges <= 1);
        assert!(last <= r.staged_bytes);
        last = r.staged_bytes;
        if r.status == Complete {
            assert_eq!(r.logical_bytes, direct.logical_bytes);
            assert_eq!(r.versions, 1);
            assert_eq!(total, direct.traffic.bytes);
            break;
        }
        assert_eq!(r.status, Paused, "{r:?}");
        assert_eq!(r.versions, 0);
        if last > 0 {
            inside += 1
        }
    }
    assert!(inside >= 2 && last == data.len() as u64);
    let marker = dir.0.join("00/a0000000000000000");
    let mut raw = fs::read(&marker)?;
    raw[0] ^= 1;
    fs::write(&marker, &raw)?;
    assert!(repo.audit_pass(file, opt, &dir.0, budget).is_err());
    raw[0] ^= 1;
    fs::write(&marker, &raw)?;
    let other = Memory::default();
    *other.0.lock().unwrap() = mem.0.lock().unwrap().clone();
    assert!(
        Repository::open_read_only(other, &KEY)?
            .audit_pass(file, opt, &dir.0, budget)
            .is_err()
    );
    repo.add(&b"new"[..], b"")?;
    assert!(repo.audit_pass(file, opt, &dir.0, budget).is_err());
    assert_eq!(repo.audit(file, opt)?.status, Complete);
    Ok(())
}
#[test]
fn disk_inventory_and_overlapping_state() -> Result<()> {
    let dir = Temp::new()?;
    let mut repo = Repository::init(Disk::new(&dir.0)?, &KEY)?;
    let v = repo.add(&b"abc"[..], b"")?;
    let store = Disk::new(&dir.0)?;
    store.create(&format!("p{}", "0".repeat(64)), b"orphan")?;
    store.create(&format!("z{}", "0".repeat(64)), b"extra")?;
    let i = repo.audit_inventory()?;
    assert_eq!(
        (
            i.incomplete,
            i.missing_from_listing,
            i.unreferenced,
            i.unknown
        ),
        (None, 0, 1, 1)
    );
    assert_eq!(i.matched + 2, i.visible);
    let option = options(Integrity);
    assert!(
        repo.audit_pass(T::File(v), option, &dir.0, AuditBudget::default())
            .is_err()
    );
    assert_eq!(repo.audit(T::Repository, option)?.status, Complete);
    Ok(())
}
#[test]
fn historical_roots_and_exact_pin() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    for x in 0..8 {
        repo.add(&[x][..], b"")?;
    }
    let current = mem.0.lock().unwrap().clone();
    for x in 8..64 {
        repo.add(&[x][..], b"")?;
    }
    repo.rebuild_indexes()?;
    assert_eq!(repo.audit(T::Indexes, options(Integrity))?.status, Complete);
    let mut saw_checkpoint = false;
    for (name, data) in current.iter().filter(|(k, _)| k.starts_with('o')) {
        mem.0.lock().unwrap().remove(name);
        if repo.audit(T::Journal, options(Integrity))?.status == Complete
            && repo.verify_all(128, |_| Ok(())).is_ok()
        {
            saw_checkpoint = true;
            assert_ne!(
                repo.audit(T::Repository, options(Integrity))?.status,
                Complete
            );
            assert_ne!(repo.audit(T::Indexes, options(Structure))?.status, Complete);
            mem.0.lock().unwrap().insert(name.clone(), data.clone());
            break;
        }
        mem.0.lock().unwrap().insert(name.clone(), data.clone());
    }
    assert!(saw_checkpoint);
    Ok(())
}

#[test]
fn sample_resumes_without_replacing_failed_draws() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    for value in 0..12 {
        repo.add(&[value][..], b"")?;
    }
    let options = AuditOptions::sample(4);
    let dir = Temp::new()?;
    let mut selected = vec![];
    for _ in 0..50 {
        let r = repo.audit_pass(
            T::Repository,
            options,
            &dir.0,
            AuditBudget {
                requests: 1,
                ..Default::default()
            },
        )?;
        if r.population == 12 {
            if selected.is_empty() {
                selected = r.selected.clone();
            }
            assert_eq!(r.selected, selected);
        }
        if r.status == Complete {
            assert_eq!(r.blocks, 4);
            selected.sort();
            selected.dedup();
            assert_eq!(selected.len(), 4);
            return Ok(());
        }
        assert_eq!(r.status, Paused);
    }
    panic!("sampling did not converge")
}

#[test]
fn fresh_process_resumes_with_no_network_prefix() -> Result<()> {
    if let Some(dir) = std::env::var_os("STEADY_AUDIT_RESTART_TEST") {
        let path = PathBuf::from(dir);
        let repo = Repository::open_read_only(Disk::new(path.join("objects"))?, &KEY)?;
        let version = repo.entries(repo.latest()?.unwrap().id)?[0].version;
        let r = repo.audit_pass(
            T::File(version),
            options(Integrity),
            path.join("progress"),
            AuditBudget::default(),
        )?;
        assert_eq!(r.status, Complete);
        assert!(r.traffic.replayed_bytes > 0);
        assert_eq!(r.traffic.gets, 0);
        assert_eq!(r.logical_bytes, 12 << 20);
        return Ok(());
    }
    let dir = Temp::new()?;
    let objects = dir.0.join("objects");
    let progress = dir.0.join("progress");
    fs::create_dir(&objects)?;
    fs::create_dir(&progress)?;
    let mut repo = Repository::init(Disk::new(&objects)?, &KEY)?;
    let bytes: Vec<_> = (0..12)
        .flat_map(|i| std::iter::repeat_n(i, 1 << 20))
        .collect();
    let id = repo
        .backup_streams(&mut [Stream::new("one", &mut bytes.as_slice())])?
        .id;
    let version = repo.entries(id)?[0].version;
    let initial = repo.audit_pass(
        T::File(version),
        options(Integrity),
        &progress,
        AuditBudget {
            requests: 3,
            ..Default::default()
        },
    )?;
    assert_eq!(initial.status, Paused);
    assert!(initial.staged_bytes > 0 && initial.logical_bytes == 0);
    drop(repo);
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "fresh_process_resumes_with_no_network_prefix",
            "--nocapture",
        ])
        .env("STEADY_AUDIT_RESTART_TEST", &dir.0)
        .output()?;
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn last_block_failure_survives_restart() -> Result<()> {
    struct Probe(Memory, std::sync::Mutex<(String, usize)>);
    impl ReadStore for Probe {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            self.0.get(key)
        }
        fn last_publication(&self) -> Result<u64> {
            self.0.last_publication()
        }
        fn range(&self, key: &str, off: usize, n: usize) -> Result<Vec<u8>> {
            *self.1.lock().unwrap() = (key.to_string(), off);
            self.0.range(key, off, n)
        }
    }
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let bytes: Vec<_> = (0..12)
        .flat_map(|i| std::iter::repeat_n(i, 1 << 20))
        .collect();
    let id = repo.add(bytes.as_slice(), b"")?;
    let spy = Repository::open_read_only(Probe(mem.clone(), Default::default()), &KEY)?;
    let last = spy.audit(
        T::FileBlock {
            version: id,
            offset: bytes.len() as u64 - 1,
        },
        options(Integrity),
    )?;
    assert_eq!(last.status, Complete);
    let (key, off) = spy.storage().1.lock().unwrap().clone();
    let dir = Temp::new()?;
    let r = repo.audit_pass(
        T::File(id),
        options(Integrity),
        &dir.0,
        AuditBudget {
            requests: 3,
            ..Default::default()
        },
    )?;
    assert_eq!(r.status, Paused);
    assert!(r.staged_bytes > 0);
    mem.0.lock().unwrap().get_mut(&key).unwrap()[off] ^= 1;
    let reopened = Repository::open_read_only(mem, &KEY)?;
    let error = reopened.audit_pass(
        T::File(id),
        options(Integrity),
        &dir.0,
        AuditBudget::default(),
    )?;
    assert_eq!(error.status, Incomplete(ErrorKind::InvalidData));
    assert_eq!(error.originals, OriginalState::Damaged);
    assert_eq!((error.versions, error.logical_bytes), (0, 0));
    Ok(())
}

#[test]
fn recovered_genesis_is_visible_at_exact_pin() -> Result<()> {
    let mem = Memory::default();
    let owner = Owner::generate()?;
    let view = owner.view_key()?;
    let mut repo = RepositoryWriter::create(mem.clone(), owner, common::TestAnchor::default())?;
    let id = repo.add(&b"data"[..], b"")?;
    repo.protect(Parity::Ten)?;
    mem.0.lock().unwrap().remove("c0000000000000001");
    let reader = Repository::open_at(mem, view, repo.snapshot())?;
    let report = reader.audit(T::File(id), options(Integrity))?;
    assert_eq!(report.status, Complete);
    assert_eq!(report.originals, OriginalState::Damaged);
    assert!(
        report
            .opening
            .iter()
            .any(|i| i.resolution == Resolution::Replica && i.damage == Damage::Missing)
    );
    Ok(())
}

#[test]
fn repository_progress_and_source_damage_are_independent() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    repo.add(&b"first"[..], b"")?;
    repo.add(&b"second"[..], b"")?;
    repo.protect(Parity::Ten)?;
    let lost = pack(&mem);
    mem.0.lock().unwrap().remove(&lost);
    let unchanged = mem.0.lock().unwrap().clone();
    let dir = Temp::new()?;
    let direct = repo.audit(T::Repository, options(Recoverability))?;
    assert_eq!(direct.status, Complete, "{direct:?}");
    let mut total = 0;
    for _ in 0..100 {
        let r = repo.audit_pass(
            T::Repository,
            options(Recoverability),
            &dir.0,
            AuditBudget {
                requests: 2,
                ..Default::default()
            },
        )?;
        assert!(r.traffic.gets + r.traffic.ranges <= 2);
        total += r.traffic.bytes;
        if r.status == Complete {
            assert_eq!(r.logical_bytes, direct.logical_bytes);
            assert_eq!(r.versions, 2);
            assert_eq!(r.originals, OriginalState::Damaged);
            assert_eq!(r.restoration, RecoveryState::Verified);
            assert!(
                r.recovery
                    .unwrap()
                    .incidents
                    .iter()
                    .any(|i| i.object == lost && i.resolution == Resolution::Reconstructed)
            );
            assert_eq!(total, direct.traffic.bytes);
            assert_eq!(unchanged, *mem.0.lock().unwrap());
            return Ok(());
        }
        assert_eq!(r.status, Paused, "{r:?}");
    }
    panic!("whole audit did not converge")
}

#[test]
fn navigation_damage_and_unrelated_manifest_are_scoped() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    repo.add(&b"outside"[..], b"")?;
    let name = pack(&mem);
    let id = repo
        .backup_streams(&mut [Stream::new("one", &mut &b"inside"[..])])?
        .id;
    let version = repo.entries(id)?[0].version;
    mem.0.lock().unwrap().remove(&name);
    assert_eq!(
        repo.audit(T::File(version), options(Integrity))?.status,
        Complete
    );
    assert_eq!(
        repo.audit(T::Snapshot(id), options(Integrity))?.status,
        Complete
    );
    assert_ne!(
        repo.audit(T::Repository, options(Integrity))?.status,
        Complete
    );
    mem.0.lock().unwrap().retain(|k, _| !k.starts_with('j'));
    assert_ne!(
        repo.audit(T::Navigation(id), options(Structure))?.status,
        Complete
    );
    assert_eq!(
        repo.audit(T::Snapshot(id), options(Integrity))?.status,
        Complete
    );
    assert_eq!(repo.audit(T::Indexes, options(Integrity))?.status, Complete);
    Ok(())
}

#[test]
fn reconstructed_pack_can_be_evicted_before_its_manifest() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    // Exceed both the four-pack window and the two reconstruction slots.
    // One damaged member per separately protected append remains decodable.
    let mut damaged = Vec::new();
    for group in 0..3 {
        for i in 0..8 {
            repo.add(&[group, i][..], b"")?;
        }
        let before = mem.0.lock().unwrap().clone();
        repo.add(&[group, 8][..], b"")?;
        repo.protect(Parity::Twenty)?;
        let name = mem
            .0
            .lock()
            .unwrap()
            .keys()
            .find(|k| k.starts_with('p') && !before.contains_key(*k))
            .unwrap()
            .clone();
        damaged.push(name);
    }
    for truncate in [false, true] {
        {
            let mut map = mem.0.lock().unwrap();
            for name in &damaged {
                let bytes = map.get_mut(name).unwrap();
                if truncate {
                    bytes.pop();
                } else {
                    *bytes.last_mut().unwrap() ^= 1;
                }
            }
        }
        let r = repo.audit(T::Repository, options(Recoverability))?;
        assert_eq!(
            r.status, Complete,
            "evicted damaged manifest, truncate={truncate}"
        );
        assert_eq!((r.versions, r.logical_bytes), (27, 54));
        assert_eq!(r.originals, OriginalState::Damaged);
        assert!(repo.verify_all(16, |_| Ok(())).is_err());
    }
    Ok(())
}

#[test]
fn empty_population_and_missing_sample_are_never_redrawn() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let opts = AuditOptions::sample(3);
    let empty = repo.audit(T::Repository, opts)?;
    assert_eq!(
        (empty.status, empty.population, empty.selected.len()),
        (Complete, 0, 0)
    );
    for v in 0..8 {
        repo.add(&[v][..], b"")?;
    }
    let dir = Temp::new()?;
    mem.0
        .lock()
        .unwrap()
        .retain(|name, _| !name.starts_with('p'));
    let mut selected = None;
    for _ in 0..64 {
        let r = repo.audit_pass(
            T::Repository,
            opts,
            &dir.0,
            AuditBudget {
                requests: 1,
                ..Default::default()
            },
        )?;
        if r.population == 8 {
            assert_eq!(r.selected.len(), 3);
            assert_eq!(
                &r.selected,
                selected.get_or_insert_with(|| r.selected.clone())
            );
        }
        if r.status != Paused {
            assert!(matches!(r.status, Incomplete(_)));
            assert_eq!((r.unreadable, r.blocks), (3, 0));
            assert_eq!(r.originals, OriginalState::Damaged);
            let retry = repo.audit_pass(T::Repository, opts, &dir.0, AuditBudget::default())?;
            assert_eq!(retry.selected, r.selected);
            assert_eq!(retry.unreadable, 3);
            assert!(
                repo.audit_pass(
                    T::Repository,
                    AuditOptions::sample(4),
                    &dir.0,
                    AuditBudget::default()
                )
                .is_err()
            );
            return Ok(());
        }
    }
    panic!("sampling did not terminate")
}

#[test]
fn first_denied_read_cannot_hide_a_later_corrupt_block() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Mixed(Memory, AtomicBool);
    impl ReadStore for Mixed {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn last_publication(&self) -> Result<u64> {
            self.0.last_publication()
        }
        fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
            self.0.get(name)
        }
        fn range(&self, name: &str, start: usize, len: usize) -> Result<Vec<u8>> {
            if self.1.swap(false, Ordering::Relaxed) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            let mut value = self.0.range(name, start, len)?;
            value[0] ^= 1;
            Ok(value)
        }
    }
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    repo.add(&b"first"[..], b"")?;
    repo.add(&b"second"[..], b"")?;
    let read = Repository::open_read_only(Mixed(mem, AtomicBool::new(true)), &KEY)?;
    let report = read.audit(T::Repository, AuditOptions::sample(2))?;
    assert_eq!(report.unreadable, 2);
    assert_eq!(report.status, Incomplete(ErrorKind::PermissionDenied));
    assert_eq!(report.first_damage.unwrap().1, Damage::Unreadable);
    assert_eq!(report.originals, OriginalState::Damaged);
    Ok(())
}

#[test]
fn progress_is_bound_to_directory_and_scope_and_never_extends_a_grant() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let private = repo.add(&b"owner"[..], b"")?;
    let shared = repo.add(&b"shared"[..], b"")?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    repo.grant_once(OperationId::generate()?, &key.recipient()?, &[shared])?
        .delivery?;
    let dir = Temp::new()?;
    let other = Temp::new()?;
    let check = |version, offset, path: &std::path::Path| {
        repo.audit_pass(
            T::FileBlock { version, offset },
            options(Integrity),
            path,
            AuditBudget::default(),
        )
    };
    assert_eq!(check(private, 0, &dir.0)?.status, Complete);
    assert!(check(private, 1, &dir.0).is_err());
    assert!(check(shared, 0, &dir.0).is_err());
    fs::create_dir(other.0.join("00"))?;
    let marker = "00/a0000000000000000";
    fs::copy(dir.0.join(marker), other.0.join(marker))?;
    assert!(check(private, 0, &other.0).is_err());
    let reader = Reader::open(mem, key)?;
    let denied = reader.audit(
        1,
        T::FileBlock {
            version: private,
            offset: 0,
        },
        Integrity,
    )?;
    assert_eq!(denied.status, Incomplete(ErrorKind::PermissionDenied));
    assert_ne!(denied.originals, OriginalState::Checked);
    assert_eq!(
        reader.audit(1, T::File(shared), Integrity)?.status,
        Complete
    );
    Ok(())
}
