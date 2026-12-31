mod common;
use common::Memory;
use std::io::{self, Result};
use steady_backup::{access::*, backup::*, parity::*, store::*, *};

const KEY: Credentials<'static> = Credentials::Key(&[47; 32]);

#[test]
fn configured_policy_survives_reopen_rebuild_and_replication() -> Result<()> {
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), KEY)?;
    assert_eq!(repo.check().unwrap().protection, ProtectionStatus::Disabled);
    repo.configure_parity(Parity::RECOMMENDED)?;
    let policy = repo.snapshot();
    repo.configure_parity(Parity::Ten)?;
    assert_eq!(repo.snapshot(), policy);
    assert_eq!(repo.latest()?, None);
    assert_eq!(
        repo.check().unwrap().protection,
        ProtectionStatus::Incomplete
    );
    let mut reopened = Repository::open(s.clone(), KEY)?;
    assert_eq!(reopened.parity(), Parity::Ten);
    let first = reopened.backup(&mut [Stream::new("one", &mut &b"first"[..])])?;
    assert_eq!(first.protection.unwrap().request.backup, Some(first.id));
    assert_eq!(
        reopened.check().unwrap().protection,
        ProtectionStatus::Complete
    );
    reopened.set_parity(Parity::Twenty);
    let second = reopened.backup(&mut [Stream::new("two", &mut &b"second"[..])])?;
    assert_eq!(second.protection.unwrap().request.level, Parity::Twenty);
    reopened.rebuild_indexes()?;
    assert_eq!(Repository::open(s.clone(), KEY)?.parity(), Parity::Twenty);
    reopened.protect(Parity::Twenty)?;
    let dest = Memory::default();
    let (reader, report) = reopened.repair(dest.clone())?;
    assert_eq!(report.protected_through, Some(reopened.snapshot()));
    assert_eq!(reader.saved_parity()?, Parity::Twenty);
    assert_eq!(reader.check().unwrap().active, Some(Parity::Twenty));
    let mut dest_repo = Repository::open(dest.clone(), KEY)?;
    dest_repo.configure_parity(Parity::Off)?;
    assert_eq!(Repository::open(dest, KEY)?.parity(), Parity::Off);
    assert_eq!(dest_repo.snapshots()?.len(), 2);
    assert_eq!(
        dest_repo.check().unwrap().protection,
        ProtectionStatus::Disabled
    );
    Ok(())
}

#[test]
fn cancellable_backup_has_unambiguous_outcomes_and_can_resume_after_restart() -> Result<()> {
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), KEY)?;
    repo.set_parity(Parity::Ten);
    let mut stop = |_| Err(io::ErrorKind::Interrupted.into());
    let result = repo.backup_with_options(
        &mut [Stream::new("one", &mut &b"first"[..])],
        BackupOptions::default(),
        Some(&mut stop),
    );
    assert!(matches!(result, Err(BackupError::Failed(_))));
    assert!(repo.snapshots()?.is_empty());
    let mut stop = |event| match event {
        IntegrityEvent::Progress {
            phase: Phase::Protection,
            ..
        } => Err(io::ErrorKind::Interrupted.into()),
        _ => Ok(()),
    };
    let failed = repo.backup_with_options(
        &mut [Stream::new("one", &mut &b"first"[..])],
        BackupOptions::default(),
        Some(&mut stop),
    );
    let Err(BackupError::ProtectionIncomplete(failure)) = failed else {
        panic!("expected a committed backup")
    };
    let mut repo = Repository::open(s, KEY)?;
    assert_eq!(repo.parity(), Parity::Ten);
    assert_eq!(
        repo.check().unwrap().protection,
        ProtectionStatus::Incomplete
    );
    assert!(!repo.check().unwrap().healthy());
    let receipt = repo.resume_protection(failure.request)?;
    assert_eq!(repo.snapshot(), receipt.request.snapshot);
    let id = receipt.request.backup.unwrap();
    let mut bytes = Vec::new();
    let (_, report) = repo
        .restore_reported((id, "one"), &mut bytes, None)
        .unwrap();
    assert!(report.scope_clean());
    assert!(!report.healthy());
    assert_eq!(bytes, b"first");
    assert_eq!(repo.snapshots()?.len(), 1);
    assert!(repo.check().unwrap().healthy());
    let mut events = vec![];
    repo.repair_with_progress(
        Memory::default(),
        Some(&mut |event| {
            events.push(event);
            Ok(())
        }),
    )?;
    assert!(events.iter().any(|e| matches!(
        e,
        IntegrityEvent::Progress {
            phase: Phase::Repair,
            ..
        }
    )));
    Ok(())
}

#[test]
fn anchored_writer_restores_staged_policy() -> Result<()> {
    let s = Memory::default();
    let anchor = common::TestAnchor::default();
    let owner = || Owner::from_secret(&[48; 32]);
    let mut repo = RepositoryWriter::create(s.clone(), owner()?, anchor.clone())?;
    repo.set_parity(Parity::Five);
    repo.backup(&mut [Stream::new("one", &mut &b"data"[..])])?;
    drop(repo);
    let repo = RepositoryWriter::open(s, owner()?, anchor)?;
    assert_eq!(repo.parity(), Parity::Five);
    Ok(())
}

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Default)]
struct Meter {
    store: Memory,
    reads: Arc<AtomicUsize>,
    packs: Arc<AtomicUsize>,
}
impl Meter {
    fn reset(&self) -> (usize, usize) {
        (
            self.reads.swap(0, Ordering::Relaxed),
            self.packs.swap(0, Ordering::Relaxed),
        )
    }
}
impl ReadStore for Meter {
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.store.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.store.last_protection()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let value = self.store.get(key)?;
        if key.starts_with('p') {
            self.packs
                .fetch_add(value.as_ref().map_or(0, Vec::len), Ordering::Relaxed);
        }
        Ok(value)
    }
}
impl WriteStore for Meter {
    fn is_empty(&self) -> Result<bool> {
        self.store.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.store.create(key, bytes)
    }
}

#[test]
fn discovery_cost_and_authenticated_checkpoint() -> Result<()> {
    let s = Meter::default();
    let mut repo = Repository::init(s.clone(), KEY)?;
    repo.set_parity(Parity::Ten);
    repo.backup(&mut [Stream::new("one", &mut &b"first"[..])])?;
    repo.set_parity(Parity::Off);
    let mut checkpoint = repo.snapshot();
    for i in 1..=100 {
        checkpoint = repo.snapshot();
        repo.backup(&mut [Stream::new("item", &mut &[i; 2][..])])?;
    }
    s.reset();
    let cost = repo.estimate_protection(Parity::Off)?;
    assert!(cost.retained_parity_bytes > 0);
    let reads = s.reset().0;
    println!("100 unprotected publications after parity, estimate {reads} object reads");
    assert!(reads <= 40);
    let full = Repository::open(s.clone(), KEY)?;
    let normal = s.reset().0;
    let fast = Repository::open_since(s.clone(), KEY, checkpoint)?;
    let accelerated = s.reset().0;
    println!("open {normal} reads, trusted checkpoint {accelerated} reads");
    assert_eq!(fast.snapshot(), full.snapshot());
    assert_eq!(fast.parity(), Parity::Off);
    assert!(accelerated + 90 < normal);
    let mut wrong = checkpoint;
    wrong.digest[0] ^= 1;
    assert!(Repository::open_since(s.clone(), KEY, wrong).is_err());
    let mut ahead = repo.snapshot();
    ahead.sequence += 1;
    assert!(Repository::open_read_only_since(s, KEY, ahead).is_err());
    Ok(())
}

#[test]
fn replication_skips_accepted_pages_and_packs_but_copies_the_delta() -> Result<()> {
    let s = Meter::default();
    let mut repo = Repository::init(s.clone(), KEY)?;
    repo.set_parity(Parity::Ten);
    for i in 0..20 {
        repo.backup(&mut [Stream::new("item", &mut &[i; 1024][..])])?;
    }
    let mut target = Meter::default();
    let after = repo.snapshot();
    repo.repair(target.clone())?;
    target.reset();
    s.reset();
    assert_eq!(
        repo.copy_since_with_protection(&mut target, after)?,
        (after, Some(after))
    );
    let (reads, bytes) = target.reset();
    println!("no changes: {reads} destination reads, {bytes} pack bytes");
    assert_eq!(bytes, 0);
    assert_eq!(s.reset().1, 0);
    let previous: usize = target
        .store
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.starts_with('p'))
        .map(|(_, b)| b.len())
        .sum();
    let id = repo
        .backup(&mut [Stream::new("extra", &mut &b"delta"[..])])?
        .id;
    let head = repo.snapshot();
    assert_eq!(
        repo.copy_since_with_protection(&mut target, after)?,
        (head, Some(head))
    );
    let delta_bytes = target.reset().1;
    assert!(delta_bytes > 0 && delta_bytes < previous);
    let copy = Repository::open_read_only(target, KEY)?;
    let mut out = vec![];
    copy.restore((id, "extra"), &mut out)?;
    assert_eq!(out, b"delta");
    assert!(copy.check().unwrap().healthy());
    Ok(())
}

struct Quota(Memory, u8);
impl ReadStore for Quota {
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(k)
    }
    fn last_publication(&self) -> Result<u64> {
        self.0.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.0.last_protection()
    }
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
}
impl WriteStore for Quota {
    fn is_empty(&self) -> Result<bool> {
        self.0.is_empty()
    }
    fn create(&self, k: &str, b: &[u8]) -> Result<()> {
        if k.as_bytes()[0] == self.1 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.0.create(k, b)
    }
}
#[test]
fn out_of_space_never_loses_the_previous_snapshot_or_duplicates_a_retry() -> Result<()> {
    for cut in b"pocykbq" {
        let s = Memory::default();
        let mut original = Repository::init(s.clone(), KEY)?;
        let prior = original
            .backup(&mut [Stream::new("one", &mut &b"first"[..])])?
            .id;
        let mut w = Repository::open(Quota(s.clone(), *cut), KEY)?;
        w.set_parity(Parity::Ten);
        let op = OperationId::generate()?;
        let options = BackupOptions {
            operation: Some(op),
            ..Default::default()
        };
        let err = w
            .backup_with_options(
                &mut [Stream::new("two", &mut &b"second"[..])],
                options,
                None,
            )
            .unwrap_err();
        assert_eq!(err.cause().kind(), io::ErrorKind::StorageFull);
        let mut fresh = Repository::open(s.clone(), KEY)?;
        let mut bytes = vec![];
        fresh.restore((prior, "one"), &mut bytes)?;
        assert_eq!(bytes, b"first");
        if b"ykbq".contains(cut) {
            let BackupError::ProtectionIncomplete(failure) = err else {
                panic!("snapshot must be committed")
            };
            assert_eq!(fresh.snapshots()?.len(), 2);
            fresh.resume_protection(failure.request)?;
        } else {
            assert_eq!(fresh.snapshots()?.len(), 1);
            if *cut == b'c' {
                assert!(
                    matches!(err,BackupError::PublicationUncertain{operation:Some(id),..} if id==op)
                );
            } else {
                assert!(matches!(err, BackupError::Failed(_)));
            }
            fresh.set_parity(Parity::Ten);
        }
        fresh.backup_with_options(
            &mut [Stream::new("two", &mut &b"second"[..])],
            options,
            None,
        )?;
        assert_eq!(fresh.snapshots()?.len(), 2);
        assert!(fresh.check().unwrap().healthy());
    }
    Ok(())
}

#[test]
fn read_windows_020_fixture_then_extend_without_losing_grants() -> Result<()> {
    // Public, disposable credentials and object bytes from the Windows 0.2.0 job.
    let bytes = include_bytes!("fixtures/v3-windows-0.2.0.bin");
    let key = Credentials::Key(bytes[..32].try_into().unwrap());
    let reader = ReaderKey::from_secret(
        bytes[32..64].try_into().unwrap(),
        bytes[64..96].try_into().unwrap(),
    )?;
    let s = Memory::default();
    let mut objects = &bytes[96..];
    while let Some((&len, rest)) = objects.split_first() {
        let (key, rest) = rest.split_at(usize::from(len));
        let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        let (value, remaining) = rest[4..].split_at(size);
        s.create(std::str::from_utf8(key).unwrap(), value)?;
        objects = remaining;
    }
    let raw = s.0.lock().unwrap().clone();
    let mut repo = Repository::open(s.clone(), key)?;
    assert_eq!(repo.parity(), Parity::Ten);
    let list = repo.snapshots()?;
    assert_eq!(list.len(), 2);
    assert_eq!(repo.verify_all(16, |_| Ok(()))?.snapshots(), 2);
    // The old fixture granted access after the last protected backup.
    assert_eq!(
        repo.check().unwrap().protection,
        ProtectionStatus::Incomplete
    );
    let mut output = vec![];
    let info = repo.restore((list[1].id, "export"), &mut output)?;
    assert_eq!(info.metadata, b"binary");
    assert_eq!(output.len(), 5_000_123);
    assert!(
        output
            .iter()
            .enumerate()
            .all(|(i, b)| *b == (i % 251) as u8)
    );
    assert_eq!(raw, *s.0.lock().unwrap());
    // Reconstruct from the actual Windows parity before creating any new
    // parity with this build. The original fixture stays unchanged.
    let damaged = Memory::default();
    let pack = raw.keys().find(|k| k.starts_with('p')).unwrap();
    for (name, value) in &raw {
        if name != pack {
            damaged.create(name, value)?;
        }
    }
    let old = Repository::open_read_only(damaged, key)?;
    let (recovered, report) = old.repair(Memory::default())?;
    assert!(
        report
            .incidents
            .iter()
            .any(|i| i.object == *pack && i.resolution == Resolution::Reconstructed)
    );
    assert_eq!(recovered.storage().get(pack)?.unwrap(), raw[pack]);
    assert_eq!(recovered.verify_all(16, |_| Ok(()))?.snapshots(), 2);

    repo.backup(&mut [Stream::new("new", &mut &b"new"[..])])?;
    assert!(repo.check().unwrap().healthy());
    let guest = Reader::open(s, reader)?;
    let allowed = guest.entries(1)?;
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].name, "report.bin");
    let mut contents = vec![];
    guest.restore(1, allowed[0].version, &mut contents)?;
    assert_eq!(contents, output);
    Ok(())
}
