#[allow(dead_code)]
mod common;
use common::Memory;
use std::{
    fs,
    io::{self, Result},
    path::PathBuf,
};
use steady_backup::{access::*, backup::*, parity::*, recovery::*, store::*, *};
const KEY: Credentials<'static> = Credentials::Key(&[36; 32]);
fn save(w: &mut RepositoryWriter<impl WriteStore>, name: &str, mut bytes: &[u8]) -> Result<Id> {
    let info = w.backup_streams(&mut [Stream::new(name, &mut bytes)])?;
    Ok(w.entries(info.id)?[0].version)
}
fn keys(s: &Memory, kind: char) -> Vec<String> {
    s.0.lock()
        .unwrap()
        .keys()
        .filter(|k| k.starts_with(kind))
        .cloned()
        .collect()
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "steady-rescue-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn old_protection_recovers_new_version_and_never_switches_snapshots() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    w.set_parity(Parity::Ten);
    let first = save(&mut w, "old", b"shared bytes")?;
    let old = w.snapshot();
    let pack = keys(&s, 'p').pop().unwrap();
    let pages = keys(&s, 'k');
    save(&mut w, "between", b"shared bytes")?;
    let recent = save(&mut w, "new", b"shared bytes")?;
    let head = w.snapshot();
    assert_ne!(first, recent);
    assert_eq!(w.verify_all(16, |_| Ok(()))?.blocks(), 1);
    drop(w);
    {
        let mut objects = s.0.lock().unwrap();
        objects.remove(&pack).unwrap();
        objects.retain(|name, _| !name.starts_with('k') || pages.contains(name));
    }
    let before = s.0.lock().unwrap().clone();
    let repo = Repository::open_read_only(s.clone(), KEY)?;
    let mut out = vec![];
    let (info, report) = repo
        .restore_reported(recent, &mut out, None)
        .map_err(|e| e.cause)?;
    assert_eq!(out, b"shared bytes");
    assert_eq!(info.version, recent);
    assert_eq!(info.entry.unwrap().name, "new");
    assert_eq!(report.snapshot, head);
    assert_eq!(report.recoveries.last().unwrap().directory, old);
    assert!(!report.scope_clean());
    assert_eq!(report.searched_positions, 3);
    let error = repo
        .restore_with_search(recent, io::sink(), Some(1), None)
        .err()
        .unwrap();
    assert!(error.report.search_incomplete);
    assert_eq!(error.cause.kind(), io::ErrorKind::Interrupted);
    let mut cancel = |event| {
        if matches!(event, IntegrityEvent::Searching { .. }) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    };
    let error = repo.check_file(recent, Some(&mut cancel)).err().unwrap();
    assert!(error.report.search_incomplete);
    assert_eq!(*s.0.lock().unwrap(), before);
    Ok(())
}

#[test]
fn signed_sibling_directory_is_not_an_ancestor() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    let v = save(&mut w, "common", b"original")?;
    let pack = keys(&s, 'p').pop().unwrap();
    let other = Memory::default();
    *other.0.lock().unwrap() = s.0.lock().unwrap().clone();
    let mut fork = Repository::open(other.clone(), KEY)?;
    fork.set_parity(Parity::Ten);
    save(&mut fork, "branch", b"branched")?;
    save(&mut w, "main", b"not branched")?;
    save(&mut w, "main", b"latest")?;
    for (name, bytes) in other.0.lock().unwrap().iter() {
        if matches!(name.as_bytes()[0], b'q' | b'k' | b'y' | b'b') {
            s.0.lock().unwrap().insert(name.clone(), bytes.clone());
        }
    }
    s.0.lock().unwrap().remove(&pack).unwrap();
    assert!(w.check_file(v, None).is_err());
    Ok(())
}

#[test]
fn disconnected_history_and_older_protection_are_separate_evidence() -> Result<()> {
    for budget in [0, 1] {
        let s = Memory::default();
        let mut w = Repository::init(s.clone(), KEY)?;
        w.configure_protection_cache(budget, None)?;
        w.set_parity(Parity::Ten);
        let a = save(&mut w, "report.pdf", b"correct bytes")?;
        let source = w.snapshot();
        let pack = keys(&s, 'p').pop().unwrap();
        w.set_parity(Parity::Off);
        save(&mut w, "lost", b"middle")?;
        let b = save(&mut w, "report.pdf", b"correct bytes")?;
        assert_ne!(a, b);
        drop(w);
        s.0.lock().unwrap().remove(&pack).unwrap();
        s.0.lock().unwrap().remove("c0000000000000003").unwrap();
        let before = s.0.lock().unwrap().clone();
        assert!(Repository::open_read_only(s.clone(), KEY).is_err());
        let inventory = Salvage::open(s.clone(), KEY)?;
        assert!(inventory.issues().contains(&SalvageIssue::Disconnected(4)));
        assert_eq!(
            inventory
                .entries()
                .filter(|v| v
                    .manifest
                    .as_ref()
                    .and_then(|f| f.entry.as_ref())
                    .is_some_and(|e| e.name == "report.pdf"))
                .count(),
            2
        );
        let dir = Temp::new()?;
        let results = inventory.extract(&[b, a], dir.0.join("export"))?;
        assert_eq!(results[0].version, b);
        assert!(results[0].recoveries.iter().any(|r| r.directory == source));
        for file in results {
            assert_eq!(fs::read(file.result?)?, b"correct bytes");
        }
        assert!(inventory.extract(&[a], dir.0.join("export")).is_err());
        assert_eq!(*s.0.lock().unwrap(), before);
    }
    Ok(())
}

#[test]
fn scoped_inventory_crosses_a_missing_grant_without_expanding_access() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    let key = ReaderKey::generate(w.snapshot().repository)?;
    let recipient = key.recipient()?;
    let a = save(&mut w, "same", b"A")?;
    let b = save(&mut w, "same", b"B")?;
    let denied = save(&mut w, "private", b"B")?;
    w.grant(&recipient, &[a])?.delivery?;
    let first = keys(&s, 'g');
    w.grant(&recipient, &[denied])?.delivery?;
    let missing = keys(&s, 'g')
        .into_iter()
        .find(|k| !first.contains(k))
        .unwrap();
    w.grant(&recipient, &[b])?.delivery?;
    s.0.lock().unwrap().remove(&missing).unwrap();
    let salvage = Salvage::restricted(s.clone(), key)?;
    assert_eq!(salvage.entries().len(), 2);
    assert!(
        salvage
            .entries()
            .any(|e| e.grant == Some(3) && e.version == b)
    );
    assert!(
        salvage
            .issues()
            .contains(&SalvageIssue::MissingGrants { first: 2, last: 2 })
    );
    let dir = Temp::new()?;
    assert!(
        salvage
            .extract(&[denied], dir.0.join("not-granted"))
            .is_err()
    );
    let result = salvage.extract(&[b], dir.0.join("export"))?.pop().unwrap();
    assert_eq!(fs::read(result.result?)?, b"B");
    Ok(())
}

#[test]
fn intact_manifest_is_not_a_complete_file_and_names_are_never_paths() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    let a = save(&mut w, "../outside", b"version one")?;
    let old = keys(&s, 'p');
    let b = save(&mut w, "../outside", b"version two")?;
    let bad = keys(&s, 'p')
        .into_iter()
        .find(|k| !old.contains(k))
        .unwrap();
    s.0.lock().unwrap().get_mut(&bad).unwrap()[0] ^= 1;
    let inv = Salvage::from_view(s.clone(), w.view_key()?)?;
    assert_eq!(inv.entries().filter(|e| e.manifest.is_some()).count(), 2);
    let dir = Temp::new()?;
    let dest = dir.0.join("export");
    let files = inv.extract(&[b, a], &dest)?;
    assert!(files[0].result.is_err());
    assert_eq!(fs::read(files[1].result.as_ref().unwrap())?, b"version one");
    assert_eq!(fs::read_dir(dest)?.count(), 1);
    assert!(!dir.0.join("outside").exists());
    Ok(())
}

#[test]
fn independent_index_and_bootstrap_failures_do_not_hide_good_files() -> Result<()> {
    let temp = Temp::new()?;
    let root = temp.0.join("objects");
    fs::create_dir(&root)?;
    let mut writer = Repository::init(Disk::new(&root)?, KEY)?;
    let first = save(&mut writer, "a", b"first")?;
    save(&mut writer, "middle", b"middle")?;
    let last = save(&mut writer, "b", b"last")?;
    drop(writer);
    for seq in [1, 3] {
        fs::remove_file(root.join(format!("{seq:02x}")).join(format!("c{seq:016x}")))?;
    }
    let salvage = Salvage::open(Disk::new(&root)?, KEY)?;
    assert!(salvage.extract(&[first], root.join("bad")).is_err());
    assert!(
        salvage
            .extract(&[first, last], temp.0.join("good"))?
            .iter()
            .all(|e| e.result.is_ok())
    );
    assert!(Salvage::open(Disk::new(&root)?, Credentials::Password(b"impossible")).is_err());
    Ok(())
}

#[test]
fn unreadable_shard_does_not_hide_unrelated_versions() -> Result<()> {
    let temp = Temp::new()?;
    let root = temp.0.join("objects");
    fs::create_dir(&root)?;
    let mut w = Repository::init(Disk::new(&root)?, KEY)?;
    let version = save(&mut w, "survivor", b"verified")?;
    drop(w);
    let unavailable = (0..256)
        .map(|n| root.join(format!("{n:02x}")))
        .find(|path| !path.exists())
        .unwrap();
    fs::write(unavailable, b"not a directory")?;
    assert!(Repository::open_read_only(Disk::new(&root)?, KEY).is_err());
    let inv = Salvage::open(Disk::new(&root)?, KEY)?;
    assert!(
        inv.issues()
            .contains(&SalvageIssue::Listing(io::ErrorKind::InvalidData))
    );
    let result = inv.extract(&[version], temp.0.join("out"))?.pop().unwrap();
    assert_eq!(fs::read(result.result?)?, b"verified");
    Ok(())
}

#[test]
fn unreadable_tip_does_not_hide_an_earlier_recipient_decision() -> Result<()> {
    let temp = Temp::new()?;
    let root = temp.0.join("objects");
    fs::create_dir(&root)?;
    let mut w = Repository::init(Disk::new(&root)?, KEY)?;
    let key = ReaderKey::generate(w.snapshot().repository)?;
    let version = save(&mut w, "allowed", b"verified")?;
    w.grant(&key.recipient()?, &[version])?.delivery?;
    save(&mut w, "private", b"verified")?;
    drop(w);
    let tip = root.join("04").join("c0000000000000004");
    fs::remove_file(&tip)?;
    fs::create_dir(tip)?;
    let inv = Salvage::restricted(Disk::new(&root)?, key)?;
    assert!(
        inv.issues()
            .contains(&SalvageIssue::Publication(4, io::ErrorKind::InvalidData))
    );
    assert_eq!(inv.entries().len(), 1);
    let result = inv.extract(&[version], temp.0.join("out"))?.pop().unwrap();
    assert_eq!(fs::read(result.result?)?, b"verified");
    Ok(())
}

#[test]
fn weaker_successor_does_not_clear_an_earlier_request() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    w.set_parity(Parity::Twenty);
    let mut stop = |event| match event {
        IntegrityEvent::Progress {
            phase: Phase::Protection,
            ..
        } => Err(io::ErrorKind::Interrupted.into()),
        _ => Ok(()),
    };
    let failed = w.backup_with_options(
        &mut [Stream::new("one", &mut &b"bytes"[..])],
        BackupOptions::default(),
        Some(&mut stop),
    );
    let Err(BackupError::ProtectionIncomplete(failure)) = failed else {
        panic!("expected incomplete protection")
    };
    let prior = failure.request;
    drop(w);
    let mut w = Repository::open(s.clone(), KEY)?;
    w.set_parity(Parity::Five);
    let receipt = w
        .backup(&mut [Stream::new("two", &mut &b"bytes"[..])])
        .unwrap();
    let previous = receipt.previous.unwrap().unwrap();
    assert!(previous.incomplete());
    assert_eq!(previous.requested, Parity::Twenty);
    assert_eq!(previous.confirmed, Parity::Off);
    assert_eq!(receipt.protection.unwrap().request.level, Parity::Five);
    drop(w);
    let mut w = Repository::open(s, KEY)?;
    let gaps = w.protection_gaps()?;
    assert_eq!(gaps.len(), 1);
    assert_eq!(Some(gaps[0].backup), prior.backup);
    assert_eq!(gaps[0].confirmed, Parity::Five);
    assert_eq!(w.check().unwrap().protection, ProtectionStatus::Incomplete);
    let head = w.snapshot();
    w.resume_protection(prior)?;
    assert_eq!(w.snapshot(), head);
    assert_eq!(w.snapshots()?.len(), 2);
    assert!(w.protection_gaps()?.is_empty());
    assert!(w.check().unwrap().healthy());
    Ok(())
}

#[test]
fn inherited_shard_loss_and_interrupted_inspection() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    w.set_parity(Parity::Ten);
    save(&mut w, "first", b"bytes")?;
    let old = w.snapshot();
    let pack = keys(&s, 'p').pop().unwrap();
    {
        let mut objects = s.0.lock().unwrap();
        let shard = objects
            .keys()
            .find(|k| k.starts_with('y') && objects[*k] == objects[&pack])
            .unwrap()
            .clone();
        objects.remove(&shard);
    }
    let b = save(&mut w, "second", b"bytes")?;
    assert_eq!(w.last_protection().unwrap().inherited, Some(old));
    let logical = w.check_file(b, None).unwrap().1;
    assert!(logical.scope_clean() && !logical.healthy());
    assert!(logical.margins.is_empty());
    let partial = w.inspect_versions(&[b], None).unwrap();
    assert!(partial.margins.iter().any(|g| g.remaining() == 0));
    assert!(partial.inspection.is_some());
    let full = w.check().unwrap();
    assert_eq!(full.protection, ProtectionStatus::Degraded);
    assert!(full.checked_groups > partial.checked_groups);
    let mut stop = |e| {
        if matches!(e, IntegrityEvent::GroupChecked(1)) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    };
    let interrupted = w.inspect_versions(&[b], Some(&mut stop)).unwrap_err();
    assert!(!interrupted.report.complete);
    assert_eq!(interrupted.report.margins.len(), 1);
    s.0.lock().unwrap().remove(&pack);
    assert!(
        w.inspect_versions(&[b], None)
            .unwrap()
            .margins
            .iter()
            .any(|g| g.remaining() < 0)
    );
    Ok(())
}

#[derive(Default, Clone)]
struct Count {
    memory: Memory,
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl ReadStore for Count {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let bytes = self.memory.get(key)?;
        if key.starts_with('k') && bytes.is_some() {
            self.reads
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(bytes)
    }
    fn last_publication(&self) -> Result<u64> {
        self.memory.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.memory.last_protection()
    }
    fn location(&self) -> Result<Id> {
        self.memory.location()
    }
}
impl WriteStore for Count {
    fn is_empty(&self) -> Result<bool> {
        self.memory.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.memory.create(key, bytes)
    }
}
#[test]
fn count_actual_old_page_reads_on_hot_and_saturated_writers() -> Result<()> {
    for budget in [0, 1, 1 << 20] {
        let s = Count::default();
        let mut w = Repository::init(s.clone(), KEY)?;
        w.configure_protection_cache(budget, None)?;
        w.set_parity(Parity::Ten);
        for n in 0..10 {
            s.reads.store(0, std::sync::atomic::Ordering::Relaxed);
            save(&mut w, "same", b"same")?;
            // Five fresh readbacks to publish one new page.
            let old = s.reads.load(std::sync::atomic::Ordering::Relaxed) - 5;
            assert_eq!(old, if budget < 2 { n } else { n.min(1) });
            let stats = w.protection_cache_stats();
            assert!(stats.index_bytes <= budget);
            assert_eq!(stats.saturated, budget < 2);
            let actual = w.last_protection().unwrap().cost;
            let cold = w.estimate_protection(Parity::Ten)?;
            assert_eq!(
                ProtectionCost {
                    added_bytes: 0,
                    added_parity_bytes: 0,
                    ..actual
                },
                cold
            );
        }
        let stats = w.protection_cache_stats();
        assert_eq!(stats.repository_pages, if budget < 2 { 45 } else { 9 });
        assert_eq!(stats.hits, if budget < 2 { 0 } else { 9 });
        assert!(w.check().unwrap().healthy());
    }
    Ok(())
}

#[test]
fn persistent_cache_is_optional_bound_and_never_replaces_the_tail() -> Result<()> {
    let temp = Temp::new()?;
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    w.configure_protection_cache(65536, Some(&temp.0))?;
    w.set_parity(Parity::Ten);
    for _ in 0..4 {
        save(&mut w, "one", b"constant")?;
    }
    drop(w);
    let mut again = Repository::open(s.clone(), KEY)?;
    again.configure_protection_cache(65536, Some(&temp.0))?;
    save(&mut again, "two", b"second")?;
    assert_eq!(again.protection_cache_stats().local_pages, 3);
    let clone = Memory::default();
    *clone.0.lock().unwrap() = s.0.lock().unwrap().clone();
    let mut other = Repository::open(clone, KEY)?;
    other.configure_protection_cache(65536, Some(&temp.0))?;
    save(&mut other, "three", b"third")?;
    assert_eq!(other.protection_cache_stats().local_pages, 0);
    for item in fs::read_dir(&temp.0)? {
        fs::write(item?.path(), b"corrupt")?;
    }
    let mut fresh = Repository::open(s.clone(), KEY)?;
    fresh.configure_protection_cache(65536, Some(&temp.0))?;
    let old = keys(&s, 'k');
    save(&mut fresh, "three", b"third")?;
    assert_eq!(fresh.protection_cache_stats().local_pages, 0);
    assert_eq!(fresh.protection_cache_stats().repository_pages, 5);
    assert!(fresh.check().unwrap().healthy());
    s.0.lock()
        .unwrap()
        .retain(|k, _| !k.starts_with('k') || old.contains(k));
    let result = fresh.backup(&mut [Stream::new("four", &mut &b"fourth"[..])]);
    assert!(matches!(result, Err(BackupError::ProtectionIncomplete(_))));
    assert_eq!(fresh.snapshots()?.len(), 7);
    Ok(())
}

#[test]
fn catalog_loss_preserves_independent_versions_and_unrelated_manifest_failures() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    let snapshot = w.backup_streams(&mut [
        Stream::new("one", &mut &b"survivor"[..]),
        Stream::new("two", &mut &b"neighbor"[..]),
    ])?;
    let entries = w.entries(snapshot.id)?;
    let a = entries[0].version;
    let b = entries[1].version;
    let whole = Salvage::open(s.clone(), KEY)?;
    assert_eq!(
        whole.entries().find(|e| e.version == a).unwrap().ordinal,
        Some(1)
    );
    let before = s.0.lock().unwrap().clone();
    let mut found = false;
    for key in keys(&s, 'o') {
        s.0.lock().unwrap().remove(&key);
        let inv = Salvage::open(s.clone(), KEY)?;
        if inv
            .issues()
            .iter()
            .any(|issue| matches!(issue, SalvageIssue::Catalog(..)))
        {
            assert!(w.entries(snapshot.id).is_err());
            assert_eq!(inv.entries().len(), 2);
            assert!(inv.entries().all(|e| e.ordinal.is_none()));
            let tmp = Temp::new()?;
            assert!(
                inv.extract_all(tmp.0.join("all"))?
                    .iter()
                    .all(|e| e.result.is_ok())
            );
            found = true;
        }
        *s.0.lock().unwrap() = before.clone();
    }
    assert!(found);
    let pack = keys(&s, 'p').pop().unwrap();
    s.0.lock().unwrap().get_mut(&pack).unwrap().pop();
    assert!(w.entries(snapshot.id).is_err());
    let inv = Salvage::open(s, KEY)?;
    assert!(
        inv.issues()
            .iter()
            .any(|issue| matches!(issue,SalvageIssue::Manifest(v,_) if *v==b))
    );
    let tmp = Temp::new()?;
    let outputs = inv.extract(&[b, a], tmp.0.join("partial"))?;
    assert!(outputs[0].result.is_err());
    assert_eq!(fs::read(outputs[1].result.as_ref().unwrap())?, b"survivor");
    Ok(())
}

#[test]
fn a_cached_prefix_does_not_certify_surviving_pages() -> Result<()> {
    let s = Memory::default();
    let mut w = Repository::init(s.clone(), KEY)?;
    w.set_parity(Parity::Ten);
    save(&mut w, "first", b"bytes")?;
    let old = keys(&s, 'k');
    save(&mut w, "second", b"bytes")?;
    let prior = w.snapshot();
    s.0.lock().unwrap().retain(|k, _| !old.contains(k));
    save(&mut w, "third", b"bytes")?;
    assert_eq!(w.last_protection().unwrap().inherited, Some(prior));
    assert!(!w.check().unwrap_err().report.complete);
    let tmp = Temp::new()?;
    let inv = Salvage::open(s, KEY)?;
    assert!(
        inv.extract_all(tmp.0.join("verified"))?
            .iter()
            .all(|e| e.result.is_ok())
    );
    Ok(())
}
