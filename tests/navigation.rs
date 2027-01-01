#[allow(dead_code)]
mod common;
use common::Memory;
use std::{
    fs,
    io::{self, Result},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
};
use steady_backup::{access::*, backup::*, browse::*, diff::*, parity::*, restore::*, store::*, *};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[45; 32]).unwrap());
#[derive(Clone, Default)]
struct Store {
    data: Memory,
    requests: Arc<Mutex<Vec<(char, usize)>>>,
    fail: Arc<AtomicU8>,
}
impl Store {
    fn record(&self, k: &str, n: usize) {
        self.requests
            .lock()
            .unwrap()
            .push((k.as_bytes()[0] as char, n));
    }
    fn reset(&self) {
        self.requests.lock().unwrap().clear();
    }
    fn count(&self, k: char) -> usize {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| *p == k)
            .count()
    }
    fn keys(&self, p: char) -> Vec<String> {
        self.data
            .0
            .lock()
            .unwrap()
            .keys()
            .filter(|k| k.starts_with(p))
            .cloned()
            .collect()
    }
    fn remove_index(&self) {
        self.data
            .0
            .lock()
            .unwrap()
            .retain(|k, _| !k.starts_with(['i', 'j']));
    }
}
impl ReadStore for Store {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.record(key, 0);
        self.data.get(key)
    }
    fn range(&self, key: &str, start: usize, len: usize) -> Result<Vec<u8>> {
        self.record(key, len);
        if self.fail.load(Ordering::SeqCst) == b'R' && key.starts_with('p') && len > 8192 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.data.range(key, start, len)
    }
    fn location(&self) -> Result<Id> {
        self.data.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.data.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.data.last_protection()
    }
}
impl WriteStore for Store {
    fn is_empty(&self) -> Result<bool> {
        self.data.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let f = self.fail.load(Ordering::SeqCst);
        if key.as_bytes()[0] == f {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.data.create(key, bytes)?;
        if key.starts_with('i') && f == 1 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "steady-path-{}",
            libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn tree(writer: &mut RepositoryWriter<impl WriteStore>, n: usize) -> Result<SnapshotInfo> {
    let d = Scratch::new()?;
    fs::create_dir_all(d.0.join("photos/nested"))?;
    fs::create_dir(d.0.join("empty"))?;
    fs::write(d.0.join("photos/nested/private"), b"private")?;
    for i in 0..30 {
        fs::write(d.0.join(format!("photos/photo-{i:02}")), [i, 255, 0, 13])?;
    }
    for i in 0..n {
        fs::write(d.0.join(format!("other-{i:04}")), [])?;
    }
    writer.backup_tree(d.0.as_path())
}
fn streams(writer: &mut RepositoryWriter<impl WriteStore>, n: usize) -> Result<SnapshotInfo> {
    let names: Vec<_> = (0..n)
        .rev()
        .map(|i| format!("id/{i:05}{}", "v".repeat(i % 93)))
        .collect();
    let mut bytes = vec![&b"item"[..]; n];
    let mut inputs: Vec<_> = names
        .iter()
        .zip(&mut bytes)
        .map(|(name, data)| Stream::new(name, data))
        .collect();
    writer.backup_streams(&mut inputs)
}
fn tiny(temporary: bool) -> BrowseOptions {
    BrowseOptions {
        sort_bytes: 16384,
        temporary,
        ..Default::default()
    }
}

#[test]
fn cold_navigation_costs_tree_paths_and_exclusive_output() -> Result<()> {
    for n in [0, 950] {
        let s = Store::default();
        let mut writer = Repository::init(s.clone(), &KEY)?;
        let snap = tree(&mut writer, n)?;
        let view_key = writer.view_key()?;
        drop(writer);
        let repo = Repository::open_view(s.clone(), view_key)?;
        s.reset();
        assert_eq!(repo.entries(snap.id)?.len(), snap.entries as usize);
        assert_eq!(s.count('p'), snap.entries as usize);
        let view = repo.browse(snap.id, Default::default())?;
        assert!(view.indexed());
        s.reset();
        let page = view.read_dir("photos", None, 50)?;
        assert_eq!(page.entries.len(), 31);
        assert_eq!(page.entries[0].name, "photos/nested");
        assert_eq!(s.count('p'), 0);
        assert!(s.count('j') <= 6);
        assert!(view.read_dir("empty", None, 10)?.entries.is_empty());
        assert!(view.read_dir("missing", None, 10).is_err());
        assert!(view.read_dir("photos/photo-00", None, 10).is_err());
        assert!(view.read_dir("photos", None, 0).is_err());
        assert!(matches!(view.lookup("photos/absent")?, PathLookup::Absent));
        assert!(view.lookup("photos/../outside").is_err());
        assert!(view.restore_path("photos", io::sink()).is_err());
        assert_eq!(s.count('p'), 0);
        let mut out = Vec::new();
        repo.browse(snap.id, Default::default())?
            .restore_path("photos/photo-29", &mut out)?;
        assert_eq!(out, [29, 255, 0, 13]);
        assert_eq!(s.count('p'), 2); // one manifest and one data block
        s.reset();
        let verified = repo.browse(
            snap.id,
            BrowseOptions {
                verify_manifests: true,
                ..Default::default()
            },
        )?;
        let checked = verified.read_dir("photos", None, 50)?;
        assert!(checked.report.manifests_checked);
        assert_eq!(s.count('p'), 31);
        let dest = Scratch::new()?;
        let file = dest.0.join("saved");
        view.restore_file("photos/photo-29", &file)?;
        assert!(view.restore_file("photos/photo-00", &file).is_err());
        assert_eq!(fs::read(file)?, out);
    }
    Ok(())
}

#[test]
fn resume_after_any_entry_and_reject_wrong_scopes() -> Result<()> {
    let s = Store::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let snap = tree(&mut w, 0)?;
    let mut first = Vec::new();
    let mut token = None;
    let v = w.browse(snap.id, Default::default())?;
    let page = v.read_dir("photos", None, 7)?;
    let r = v.stream(None, |entry, p| {
        first.push(entry.name.clone());
        if first.len() == 12 {
            token = Some(p.cursor()?);
            return Ok(false);
        }
        Ok(true)
    })?;
    assert!(!r.complete && r.accepted == 12);
    let mut calls = 0;
    assert!(
        v.stream(None, |_, _| {
            calls += 1;
            Err(io::ErrorKind::Interrupted.into())
        })
        .is_err()
    );
    assert_eq!(calls, 1);
    let mut cursor = token.unwrap();
    assert!(!cursor.windows(6).any(|s| s == b"photos"));
    s.remove_index();
    assert_eq!(w.build_path_index(snap.id, tiny(true))?.scans, 1);
    let other = tree(&mut w, 0)?;
    drop(w);
    let repo = Repository::open_read_only(s, &KEY)?;
    let resumed = repo.browse(snap.id, Default::default())?;
    let r = resumed.stream(Some(&cursor), |entry, _| {
        first.push(entry.name.clone());
        Ok(true)
    })?;
    assert!(r.complete && r.accepted + 12 == snap.entries);
    let mut full = Vec::new();
    resumed.stream(None, |e, _| {
        full.push(e.name.clone());
        Ok(true)
    })?;
    assert_eq!(first, full);
    assert_eq!(
        resumed
            .read_dir("photos", page.next.as_deref(), 45)?
            .entries
            .len(),
        24
    );
    assert!(resumed.read_dir("empty", page.next.as_deref(), 10).is_err());
    assert!(resumed.read_dir("photos", Some(&cursor), 10).is_err());
    let wrong = repo.browse(other.id, Default::default())?;
    assert!(wrong.stream(Some(&cursor), |_, _| panic!()).is_err());
    let strict = repo.browse(
        snap.id,
        BrowseOptions {
            verify_manifests: true,
            ..Default::default()
        },
    )?;
    assert!(strict.stream(Some(&cursor), |_, _| panic!()).is_err());
    cursor[0] ^= 1;
    assert!(resumed.stream(Some(&cursor), |_, _| panic!()).is_err());
    Ok(())
}

#[test]
fn scratch_and_repeated_scans_agree_across_variable_length_names() -> Result<()> {
    let s = Store::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    w.set_index_options(tiny(false))?;
    let snap = streams(&mut w, 330)?;
    let initial = w.last_index_attempt().unwrap().result.unwrap();
    assert!(initial.scans > 0 && initial.spill_bytes == 0);
    let mut names = Vec::new();
    assert!(
        w.browse(snap.id, Default::default())?
            .stream(None, |e, _| {
                names.push(e.name.clone());
                Ok(true)
            })?
            .indexed
    );
    assert!(names.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(names.len(), 330);
    s.remove_index();
    let before = s.data.0.lock().unwrap().clone();
    for temp in [true, false] {
        let v = w.browse(snap.id, tiny(temp))?;
        assert!(!v.indexed());
        let mut actual = Vec::new();
        let r = v.stream(None, |e, _| {
            actual.push(e.name.clone());
            Ok(true)
        })?;
        assert!(r.complete && r.manifests_checked && !r.indexed);
        assert_eq!(actual, names);
        assert_eq!(r.sort.spill_bytes > 0, temp);
        assert_eq!(r.sort.scans > 1, !temp);
        assert!(r.sort.peak_batch_bytes <= 16384);
        assert_eq!(*s.data.0.lock().unwrap(), before);
    }
    assert!(w.build_path_index(snap.id, tiny(true))?.spill_bytes > 0);
    let v = w.browse(snap.id, Default::default())?;
    assert!(v.read_dir("", None, 1).is_err());
    assert!(v.restore_path(&names[0], io::sink()).is_err());
    v.restore_named(&names[0], io::sink())?;
    Ok(())
}

#[test]
fn irrelevant_manifest_failure_and_uncertain_candidate_are_distinct() -> Result<()> {
    let s = Store::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let snap = w.backup_streams(&mut [
        Stream::new("one", &mut &b"survivor"[..]),
        Stream::new("other", &mut &b"broken"[..]),
    ])?;
    let id = w.entries(snap.id)?[0].version;
    let pack = s.keys('p').pop().unwrap();
    s.data.0.lock().unwrap().get_mut(&pack).unwrap().pop();
    assert!(w.entries(snap.id).is_err());
    let v = w.browse(snap.id, Default::default())?;
    let mut bytes = Vec::new();
    v.restore_named("one", &mut bytes)?;
    assert_eq!(bytes, b"survivor");
    assert_eq!(v.stream(None, |_, _| Ok(true))?.accepted, 2);
    let strict = w.browse(
        snap.id,
        BrowseOptions {
            verify_manifests: true,
            ..Default::default()
        },
    )?;
    assert!(strict.stream(None, |_, _| Ok(true)).is_err());
    s.remove_index();
    let fallback = w.browse(snap.id, Default::default())?;
    assert!(
        matches!(fallback.lookup("one")?,PathLookup::Indeterminate{candidate:Some(e),grant:None,..} if e.version==id)
    );
    assert!(matches!(
        fallback.lookup("absent")?,
        PathLookup::Indeterminate {
            candidate: None,
            ..
        }
    ));
    bytes.clear();
    assert!(fallback.restore_named("one", &mut bytes).is_err());
    assert!(bytes.is_empty());
    w.restore(id, &mut bytes)?;
    assert_eq!(bytes, b"survivor");
    assert!(w.build_path_index(snap.id, tiny(true)).is_err());
    assert!(s.keys('i').is_empty());
    Ok(())
}

#[test]
fn damaged_pages_are_local_and_foreign_roots_cannot_attest_absence() -> Result<()> {
    let s = Store::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let a = streams(&mut w, 1800)?;
    let first_root = s.keys('i').pop().unwrap();
    let object = s.keys('j').pop().unwrap();
    let raw = s.data.get(&object)?.unwrap();
    assert!(!raw.windows(8).any(|s| s == b"id/00000"));
    assert!(
        !s.data
            .get(&first_root)?
            .unwrap()
            .windows(32)
            .any(|v| v == a.id.0)
    );
    // The first leaf and the last leaf share a container but have distinct authentication.
    s.data.0.lock().unwrap().get_mut(&object).unwrap()[6] ^= 1;
    let v = w.browse(a.id, Default::default())?;
    let last = format!("id/01799{}", "v".repeat(1799 % 93));
    s.reset();
    v.restore_named(&last, io::sink())?;
    assert_eq!(s.count('p'), 2);
    let mut seen = 0;
    let fallback = v.stream(None, |_, _| {
        seen += 1;
        Ok(true)
    })?;
    assert_eq!(seen, 1800);
    assert!(fallback.index_error.is_some() && !fallback.indexed);
    let head = w.snapshot();
    w.build_path_index(a.id, tiny(true))?;
    assert_eq!(w.snapshot(), head);
    assert_eq!(s.keys('i').len(), 2);
    assert!(
        w.browse(a.id, Default::default())?
            .stream(None, |_, _| Ok(true))?
            .indexed
    );
    let b = streams(&mut w, 1)?;
    let mut map = s.data.0.lock().unwrap();
    let unrelated = map[&first_root].clone();
    for (k, v) in map.iter_mut() {
        if k.starts_with('i') {
            *v = unrelated.clone()
        }
    }
    drop(map);
    let v = w.browse(b.id, Default::default())?;
    assert!(!v.indexed());
    assert!(matches!(v.lookup("id/00000")?, PathLookup::Found(_)));
    Ok(())
}

#[test]
fn child_only_grant_restores_without_parent_or_sibling_access() -> Result<()> {
    let s = Store::default();
    let mut writer = Repository::init(s.clone(), &KEY)?;
    let snap = tree(&mut writer, 0)?;
    let entries = writer.entries(snap.id)?;
    let find = |name: &str| entries.iter().find(|e| e.name == name).unwrap();
    let child = find("photos/photo-01");
    let key = ReaderKey::generate(writer.snapshot().repository)?;
    let receipt = writer.grant(&key.recipient()?, &[child.version])?;
    receipt.delivery?;
    let ordinal = receipt.ordinal;
    drop(writer);

    s.reset();
    let reader = Reader::open(s.clone(), key)?;
    assert_eq!(reader.entries(ordinal)?, std::slice::from_ref(child));
    let mut bytes = Vec::new();
    let info = reader.restore(ordinal, child.version, &mut bytes)?;
    assert_eq!(info.entry.as_ref(), Some(child));
    assert_eq!(bytes, [1, 255, 0, 13]);

    let view = reader.browse(snap.id, &[ordinal], tiny(true))?;
    bytes.clear();
    view.restore_path(&child.name, &mut bytes)?;
    assert_eq!(bytes, [1, 255, 0, 13]);
    for name in ["photos", "photos/photo-00"] {
        assert!(matches!(view.lookup(name)?, PathLookup::Absent));
        bytes.clear();
        let denied = find(name).version;
        assert!(reader.restore(ordinal, denied, &mut bytes).is_err());
        assert!(bytes.is_empty());
    }
    assert_eq!(s.count('o') + s.count('i') + s.count('j'), 0);
    Ok(())
}

#[test]
fn grants_never_open_the_global_index_and_cursors_do_not_delegate() -> Result<()> {
    let s = Store::default();
    let mut w = Repository::init(s.clone(), &KEY)?;
    let snap = tree(&mut w, 1)?;
    let entries = w.entries(snap.id)?;
    let version = |name: &str| entries.iter().find(|e| e.name == name).unwrap().version;
    let key = ReaderKey::generate(w.snapshot().repository)?;
    let who = key.recipient()?;
    let receipt = w.grant(&who, &[version("photos/photo-00")])?;
    receipt.delivery?;
    let a = receipt.ordinal;
    let receipt = w.grant(&who, &[version("photos/photo-01")])?;
    receipt.delivery?;
    let b = receipt.ordinal;
    let reader = Reader::open(s.clone(), key)?;
    s.reset();
    let one = reader.browse(snap.id, &[a], tiny(true))?;
    let page = one.read_dir("photos", None, 1)?;
    assert_eq!(page.entries[0].name, "photos/photo-00");
    assert!(
        one.read_dir("photos", page.next.as_deref(), 4)?
            .entries
            .is_empty()
    );
    assert!(matches!(one.lookup("photos/photo-01")?, PathLookup::Absent));
    assert!(one.restore_path("photos/photo-01", io::sink()).is_err());
    let both = reader.browse(snap.id, &[b, a, a], tiny(true))?;
    assert!(both.read_dir("photos", page.next.as_deref(), 4).is_err());
    assert_eq!(both.stream(None, |_, _| Ok(true))?.accepted, 2);
    let mut restored = Vec::new();
    both.restore_path("photos/photo-01", &mut restored)?;
    assert_eq!(restored, [1, 255, 0, 13]);
    assert_eq!(s.count('i') + s.count('j'), 0);
    assert!(
        w.browse(snap.id, tiny(true))?
            .read_dir("photos", page.next.as_deref(), 1)
            .is_err()
    );
    Ok(())
}

#[test]
fn failed_index_is_repairable_without_an_extra_commit_or_protection_change() -> Result<()> {
    for fault in [b'i', b'j', 1] {
        let s = Store::default();
        let mut w = Repository::init(s.clone(), &KEY)?;
        w.set_parity(Parity::Ten);
        s.fail.store(fault, Ordering::SeqCst);
        let snap = streams(&mut w, 2)?;
        let attempt = w.last_index_attempt().unwrap();
        assert_eq!(attempt.snapshot, snap.id);
        assert_eq!(attempt.result.is_ok(), fault == 1);
        assert_eq!(w.browse(snap.id, Default::default())?.indexed(), fault == 1);
        let pin = w.snapshot();
        assert_eq!(w.entries(snap.id)?.len(), 2);
        s.fail.store(0, Ordering::SeqCst);
        let mut fresh = Repository::open(s.clone(), &KEY)?;
        fresh.build_path_index(snap.id, tiny(true))?;
        let saved = s.data.0.lock().unwrap().clone();
        fresh.build_path_index(snap.id, tiny(true))?;
        assert_eq!(saved, *s.data.0.lock().unwrap());
        assert_eq!(fresh.snapshot(), pin);
        assert!(fresh.browse(snap.id, Default::default())?.indexed());
        assert!(fresh.check().unwrap().healthy());
        assert!(fresh.backup_streams(&mut []).is_err());
        assert!(fresh.last_index_attempt().is_none());
    }
    Ok(())
}

#[test]
fn empty_snapshot_long_names_failed_destination_and_last_pause() -> Result<()> {
    let root = Scratch::new()?;
    let source = Scratch::new()?;
    let mut repo = Repository::init(Disk::new(&root.0)?, &KEY)?;
    let first = repo.backup_tree(&source.0)?;
    let empty = repo.browse(first.id, Default::default())?;
    assert!(empty.indexed());
    assert!(empty.stream(None, |_, _| panic!())?.complete);
    assert!(empty.read_dir("", None, 1)?.entries.is_empty());
    assert!(matches!(empty.lookup("missing")?, PathLookup::Absent));
    fs::write(source.0.join("file"), b"data")?;
    let tree = repo.backup_tree(&source.0)?;
    let v = repo.browse(tree.id, Default::default())?;
    assert!(v.restore_file("file", root.0.join("forbidden")).is_err());
    let name = "ü".repeat(2048);
    let snap = repo.backup_streams(&mut [Stream::new(&name, &mut io::empty())])?;
    let v = repo.browse(snap.id, tiny(true))?;
    let mut token = None;
    let r = v.stream(None, |e, p| {
        assert_eq!(e.name, name);
        token = Some(p.cursor()?);
        Ok(false)
    })?;
    assert!(!r.complete);
    assert!(v.stream(token.as_deref(), |_, _| panic!())?.complete);
    assert!(v.lookup(&(name + "a")).is_err());
    Ok(())
}

#[test]
fn late_index_damage_returns_an_error_without_replaying_the_visitor() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let snap = streams(&mut repo, 1500)?;
    let object = store.keys('j').pop().unwrap();
    let v = repo.browse(snap.id, Default::default())?;
    let mut count = 0;
    let mut token = None;
    let result = v.stream(None, |_, pos| {
        if count == 0 {
            store.data.0.lock().unwrap().remove(&object);
        }
        count += 1;
        token = Some(pos.cursor()?);
        Ok(true)
    });
    assert!(result.is_err());
    assert!(count > 0 && count < snap.entries);
    let remaining = repo
        .browse(snap.id, Default::default())?
        .stream(token.as_deref(), |_, _| Ok(true))?;
    assert!(!remaining.indexed && remaining.complete);
    assert_eq!(count + remaining.accepted, snap.entries);
    Ok(())
}

#[test]
fn failed_content_is_never_installed_and_parity_can_restore_it() -> Result<()> {
    for level in [Parity::Off, Parity::Ten] {
        let store = Store::default();
        let mut repo = Repository::init(store.clone(), &KEY)?;
        repo.set_parity(level);
        let snap = tree(&mut repo, 0)?;
        let pack = store.keys('p').pop().unwrap();
        store.data.0.lock().unwrap().remove(&pack);
        let out = Scratch::new()?;
        let path = out.0.join("restored");
        let v = repo.browse(snap.id, Default::default())?;
        assert!(matches!(v.lookup("photos/photo-08")?, PathLookup::Found(_)));
        let result = v.restore_file("photos/photo-08", &path);
        if level == Parity::Off {
            assert!(result.is_err());
            assert!(fs::read_dir(&out.0)?.next().is_none());
        } else {
            result?;
            assert_eq!(fs::read(path)?, [8, 255, 0, 13]);
        }
        assert!(store.data.get(&pack)?.is_none());
    }
    Ok(())
}

#[test]
fn preview_discards_partial_index_before_notifying_entries() -> Result<()> {
    let s = Store::default();
    let mut repo = Repository::init(s.clone(), &KEY)?;
    let snap = tree(&mut repo, 950)?;
    let dir = Scratch::new()?;
    let mut run = repo.dry_run_tree(snap.id, &dir.0, Default::default())?;
    let mut damaged = false;
    let mut warning = false;
    let mut paths = std::collections::BTreeSet::new();
    let report = run.advance(|event| {
        match event {
            DryRunEvent::Progress(1) if !damaged => {
                s.remove_index();
                damaged = true;
            }
            DryRunEvent::Fallback(_) => {
                assert!(paths.is_empty());
                warning = true;
            }
            DryRunEvent::Entry(e) => {
                assert!(warning);
                assert!(paths.insert(e.original.unwrap()));
            }
            _ => (),
        }
        Ok(())
    })?;
    assert!(damaged && warning && report.is_ready());
    assert_eq!(paths.len() as u64, snap.entries);
    Ok(())
}

#[test]
fn preview_fast_does_not_certify_lost_content() -> Result<()> {
    for level in [Parity::Off, Parity::Ten] {
        let s = Store::default();
        let mut repo = Repository::init(s.clone(), &KEY)?;
        repo.set_parity(level);
        let snap = tree(&mut repo, 0)?;
        let dest = Scratch::new()?;
        let mut ready = repo.dry_run_tree(snap.id, &dest.0, Default::default())?;
        assert!(ready.advance(|_| Ok(()))?.is_ready());
        let missing = s.keys('p').pop().unwrap();
        s.data.0.lock().unwrap().remove(&missing);
        let fast = repo
            .dry_run_tree(snap.id, &dest.0, Default::default())?
            .advance(|_| Ok(()))?;
        assert!(fast.is_ready() && fast.indexed && fast.verified_files == 0);
        let full = repo
            .dry_run_tree(
                snap.id,
                &dest.0,
                DryRunOptions {
                    level: DryRunLevel::Full,
                    ..Default::default()
                },
            )?
            .advance(|_| Ok(()))?;
        if level == Parity::Off {
            assert_eq!(full.status, DryRunStatus::Incomplete);
            assert!(full.failure.is_some());
        } else {
            assert!(full.is_ready() && !full.incidents.is_empty());
            assert_eq!(full.files, full.verified_files);
        }
        assert!(fs::read_dir(&dest.0)?.next().is_none());
        let actual = ready
            .into_plan()?
            .execute(ExecutionMode::Strict, |_| Ok(()));
        assert_eq!(actual.is_ok(), level != Parity::Off);
    }
    Ok(())
}

#[test]
fn resume_after_stop_rechecks_local_bytes_and_skips_payloads() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let snap = tree(&mut repo, 0)?;
    let out = Scratch::new()?;
    let dest = out.0.join("restore");
    let mut written = 0;
    let interrupted = repo.resume_tree_with_options(
        snap.id,
        &dest,
        Default::default(),
        |ev| {
            assert_eq!(ev.action, ResumeAction::Installed);
            if ev.entry.kind == EntryKind::File {
                written += 1;
                if written == 9 {
                    return Err(io::Error::other("stop"));
                }
            }
            Ok(())
        },
        None,
    );
    assert!(interrupted.is_err());
    assert_eq!(written, 9);
    drop(repo);
    let read = Repository::open_read_only(store.clone(), &KEY)?;
    assert!(read.restore(snap.id, &dest).is_err());
    let changed = dest.join("photos/photo-02");
    let original_time = fs::metadata(&changed)?.modified()?;
    fs::write(&changed, b"edit")?;
    fs::File::options()
        .write(true)
        .open(&changed)?
        .set_modified(original_time)?;
    let truncated = dest.join("photos/photo-04");
    fs::write(&truncated, b"")?;
    fs::write(dest.join(".stage-leftover"), b"keep")?;
    store.remove_index();
    store.reset();
    let mut changed_paths = Vec::new();
    let (r, _) = read
        .resume_tree_with_options(
            snap.id,
            &dest,
            Default::default(),
            |e| {
                if e.entry.name != e.path {
                    changed_paths.push(e.path.to_string());
                }
                Ok(())
            },
            None,
        )
        .map_err(|e| e.cause)?;
    assert_eq!((r.reused_files, r.restored_files), (7, 24));
    assert_eq!((r.reused_bytes, r.restored_bytes), (28, 99));
    assert_eq!(r.tree.changed, 2);
    assert_eq!(
        changed_paths,
        ["photos/photo-02 (2)", "photos/photo-04 (2)"]
    );
    assert_eq!(fs::read(changed)?, b"edit");
    assert_eq!(fs::read(truncated)?, b"");
    assert_eq!(fs::read(dest.join(&changed_paths[0]))?, [2, 255, 0, 13]);
    assert_eq!(fs::read(dest.join(&changed_paths[1]))?, [4, 255, 0, 13]);
    assert_eq!(fs::read(dest.join(".stage-leftover"))?, b"keep");
    assert_eq!(fs::read(dest.join("photos/nested/private"))?, b"private");
    let old_report = r.tree.report_path.unwrap();
    fs::write(&old_report, b"untrusted, incomplete report")?;
    store.reset();
    let again = read.resume_tree(snap.id, &dest)?;
    assert_eq!((again.reused_files, again.restored_files), (31, 0));
    assert!(again.tree.report_path.is_none());
    assert_eq!(fs::read(old_report)?, b"untrusted, incomplete report");
    assert!(!dest.join("photos/photo-02 (3)").exists());
    Ok(())
}

#[test]
fn resume_reads_one_manifest_per_original_and_handles_encrypted_spill() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let snap = tree(&mut repo, 150)?;
    let out = Scratch::new()?;
    repo.restore(snap.id, &out.0)?;
    let original = store.data.0.lock().unwrap().clone();
    store.reset();
    let options = TreeRestoreOptions {
        metadata_bytes: 16384,
        ..Default::default()
    };
    let (report, _) = repo
        .resume_tree_with_options(snap.id, &out.0, options, |_| Ok(()), None)
        .map_err(|e| e.cause)?;
    assert!(report.tree.catalog.spill_bytes > 0);
    assert_eq!(report.reused_files, 181);
    assert_eq!(report.reused_bytes, 127);
    assert_eq!(report.restored_files, 0);
    assert_eq!(store.count('p'), snap.entries as usize);
    assert_eq!(*store.data.0.lock().unwrap(), original);
    Ok(())
}

#[test]
fn resume_obeys_selected_snapshot_and_checks_catalog_first() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let input = Scratch::new()?;
    let out = Scratch::new()?;
    fs::write(input.0.join("v"), b"AAAA")?;
    let old = repo.backup_tree(&input.0)?.id;
    fs::write(input.0.join("v"), b"BBBB")?;
    let new = repo.backup_tree(&input.0)?.id;
    repo.restore(new, &out.0)?;
    assert_eq!(repo.resume_tree(old, &out.0)?.restored_files, 1);
    assert_eq!(fs::read(out.0.join("v"))?, b"BBBB");
    assert_eq!(fs::read(out.0.join("v (2)"))?, b"AAAA");
    assert_eq!(repo.resume_tree(old, &out.0)?.reused_files, 1);
    assert_eq!(repo.resume_tree(new, &out.0)?.reused_files, 1);
    store
        .data
        .0
        .lock()
        .unwrap()
        .retain(|k, _| !k.starts_with('p'));
    let missing = out.0.join("never-created");
    assert!(repo.resume_tree(old, &missing).is_err());
    assert!(!missing.exists());
    assert!(repo.resume_tree(new, &out.0).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn resume_refuses_symlinks_and_hardlinks() -> Result<()> {
    use std::os::unix::fs::symlink;
    let mut repo = Repository::init(Store::default(), &KEY)?;
    let snap = tree(&mut repo, 0)?;
    let dir = Scratch::new()?;
    let other = Scratch::new()?;
    symlink(&other.0, dir.0.join("photos"))?;
    assert!(repo.resume_tree(snap.id, &dir.0).is_err());
    assert!(fs::read_dir(&other.0)?.next().is_none());
    fs::remove_file(dir.0.join("photos"))?;
    fs::create_dir(dir.0.join("photos"))?;
    fs::write(other.0.join("data"), [0, 255, 0, 13])?;
    fs::hard_link(other.0.join("data"), dir.0.join("photos/photo-00"))?;
    assert!(repo.resume_tree(snap.id, &dir.0).is_err());
    assert_eq!(fs::read(other.0.join("data"))?, [0, 255, 0, 13]);
    Ok(())
}

#[test]
fn resume_rechecks_large_local_files_and_uses_parity_for_missing_ones() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    repo.set_parity(Parity::Ten);
    let src = Scratch::new()?;
    let out = Scratch::new()?;
    let body = vec![19u8; 3 * 128 * 1024 + 5];
    fs::write(src.0.join("data"), &body)?;
    fs::write(src.0.join("missing"), b"verified")?;
    let id = repo.backup_tree(&src.0)?.id;
    fs::write(out.0.join("data"), &body)?;
    let pack = store.keys('p').pop().unwrap();
    store.data.0.lock().unwrap().remove(&pack);
    let (result, evidence) = repo
        .resume_tree_with_options(id, &out.0, Default::default(), |_| Ok(()), None)
        .map_err(|e| e.cause)?;
    assert_eq!(result.reused_bytes, body.len() as u128);
    assert_eq!(result.restored_bytes, 8);
    assert_eq!(fs::read(out.0.join("missing"))?, b"verified");
    assert!(!evidence.incidents.is_empty());
    assert!(store.data.get(&pack)?.is_none());
    Ok(())
}

#[test]
fn verify_restored_tree_reads_local_bytes_and_exact_names() -> Result<()> {
    use RestoreStatus::*;
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let snap = tree(&mut repo, 1)?;
    let out = Scratch::new()?;
    repo.restore(snap.id, &out.0)?;
    let original = store.data.0.lock().unwrap().clone();
    store.reset();
    let summary = repo.verify_restored_tree(snap.id, &out.0, DiffMode::Fast, |_| Ok(()))?;
    assert!(summary.is_match());
    assert_eq!(summary.identical, snap.entries);
    assert_eq!(store.count('p'), snap.entries as usize);

    let file = out.0.join("photos/photo-00");
    let time = file.metadata()?.modified()?;
    fs::write(&file, [0, 254, 0, 13])?;
    fs::File::options()
        .write(true)
        .open(&file)?
        .set_modified(time)?;
    fs::remove_dir_all(out.0.join("photos/nested"))?;
    fs::rename(out.0.join("empty"), out.0.join("stage"))?;
    fs::rename(out.0.join("stage"), out.0.join("EMPTY"))?;
    fs::remove_file(out.0.join("other-0000"))?;
    fs::create_dir(out.0.join("other-0000"))?;
    fs::write(out.0.join("other-0000/new"), [])?;
    for mode in [DiffMode::Fast, DiffMode::Verify] {
        let mut rows = std::collections::BTreeMap::new();
        let summary = repo.verify_restored_tree(snap.id, &out.0, mode, |item| {
            assert!(rows.insert(item.path, item.status).is_none());
            Ok(())
        })?;
        assert!(!summary.is_match());
        assert_eq!(
            (
                summary.different,
                summary.extra,
                summary.missing,
                summary.unreadable
            ),
            (2, 2, 3, 0)
        );
        assert_eq!(summary.identical, snap.entries - 5);
        for (name, status) in [
            ("photos/photo-00", Different),
            ("photos/photo-01", Identical),
            ("photos/nested/private", Missing),
            ("empty", Missing),
            ("EMPTY", Extra),
            ("other-0000", Different),
            ("other-0000/new", Extra),
        ] {
            assert_eq!(rows[std::path::Path::new(name)], status);
        }
    }
    assert_eq!(fs::read(file)?, [0, 254, 0, 13]);
    assert_eq!(*store.data.0.lock().unwrap(), original);
    Ok(())
}

#[test]
fn verify_restored_tree_aborts_on_catalog_failure_or_cancellation() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let snap = tree(&mut repo, 0)?;
    let out = Scratch::new()?;
    let err = repo
        .verify_restored_tree(snap.id, &out.0, DiffMode::Fast, |_| {
            Err(io::ErrorKind::Interrupted.into())
        })
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    store
        .data
        .0
        .lock()
        .unwrap()
        .retain(|k, _| !k.starts_with('p'));
    assert!(
        repo.verify_restored_tree(snap.id, &out.0, DiffMode::Fast, |_| panic!("catalog gap"))
            .is_err()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn verify_restored_tree_never_descends_into_links_or_loses_native_names() -> Result<()> {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    let mut repo = Repository::init(Store::default(), &KEY)?;
    let snap = tree(&mut repo, 0)?;
    let out = Scratch::new()?;
    repo.restore(snap.id, &out.0)?;
    fs::rename(out.0.join("photos/nested"), out.0.join("outside"))?;
    symlink("../outside", out.0.join("photos/nested"))?;
    symlink(".", out.0.join("loop"))?;
    let native = if cfg!(target_os = "macos") {
        // APFS requires well-formed UTF-8. This character is outside V3.
        PathBuf::from("extra:local")
    } else {
        PathBuf::from(std::ffi::OsString::from_vec(vec![0xff]))
    };
    fs::write(out.0.join(&native), [])?;
    let mut rows = std::collections::BTreeMap::new();
    let summary = repo.verify_restored_tree(snap.id, &out.0, DiffMode::Fast, |item| {
        assert!(rows.insert(item.path, item.status).is_none());
        Ok(())
    })?;
    assert_eq!(
        (summary.different, summary.missing, summary.extra),
        (1, 1, 4)
    );
    assert_eq!(rows[&native], RestoreStatus::Extra);
    assert_eq!(
        rows[std::path::Path::new("photos/nested/private")],
        RestoreStatus::Missing
    );
    assert_eq!(
        rows[std::path::Path::new("outside/private")],
        RestoreStatus::Extra
    );
    Ok(())
}

#[test]
fn verify_restored_tree_payload_failure_is_a_gap_and_other_files_continue() -> Result<()> {
    let store = Store::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    repo.set_parity(Parity::Off);
    let src = Scratch::new()?;
    let out = Scratch::new()?;
    let mut body = Vec::new();
    for _ in 0..1024 {
        body.extend(OperationId::generate()?.0);
    }
    fs::write(src.0.join("a"), &body)?;
    fs::write(src.0.join("b"), [0])?;
    let id = repo.backup_tree(&src.0)?.id;
    repo.restore(id, &out.0)?;
    store.fail.store(b'R', Ordering::SeqCst);
    assert!(
        repo.verify_restored_tree(id, &out.0, DiffMode::Fast, |_| Ok(()))?
            .is_match()
    );
    let mut seen = Vec::new();
    let report = repo.verify_restored_tree(id, &out.0, DiffMode::Verify, |event| {
        seen.push((event.path, event.status));
        Ok(())
    })?;
    assert!(!report.is_match());
    assert_eq!((report.unreadable, report.identical), (1, 1));
    assert_eq!(seen[0].0, PathBuf::from("a"));
    assert!(matches!(seen[0].1, RestoreStatus::Unreadable(_)));
    assert_eq!(seen[1], ("b".into(), RestoreStatus::Identical));
    Ok(())
}

#[test]
fn verify_restored_tree_empty_root_and_mutation_do_not_hide_extras() -> Result<()> {
    let mut repo = Repository::init(Store::default(), &KEY)?;
    let dir = Scratch::new()?;
    let root = dir.0.join("root");
    let moved = dir.0.join("moved");
    fs::create_dir(&root)?;
    let id = repo.backup_tree(&root)?.id;
    let summary = repo.verify_restored_tree(id, &root, DiffMode::Fast, |_| Ok(()))?;
    assert!(summary.is_match());
    assert_eq!(summary.identical, 0);
    fs::write(root.join("extra"), [])?;
    assert!(
        repo.verify_restored_tree(id, &root, DiffMode::Fast, |_| fs::rename(&root, &moved))
            .is_err()
    );
    let summary = repo.verify_restored_tree(id, &moved, DiffMode::Fast, |_| Ok(()))?;
    assert_eq!(summary.extra, 1);
    assert!(!summary.is_match());
    Ok(())
}

#[cfg(unix)]
#[test]
fn verify_restored_tree_access_gaps_are_not_missing() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut repo = Repository::init(Store::default(), &KEY)?;
    let snap = tree(&mut repo, 0)?;
    let out = Scratch::new()?;
    repo.restore(snap.id, &out.0)?;
    let dir = out.0.join("photos/nested");
    let file = out.0.join("photos/photo-00");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000))?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000))?;
    // A privileged process can still read entries with mode 000.
    let denied =
        u64::from(fs::read_dir(&dir).is_err()) * 2 + u64::from(fs::File::open(&file).is_err());
    let result = repo.verify_restored_tree(snap.id, &out.0, DiffMode::Fast, |_| Ok(()));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    let report = result?;
    assert_eq!((report.unreadable, report.missing), (denied, 0));
    assert_eq!(report.identical, snap.entries - denied);
    assert_eq!(report.is_match(), denied == 0);
    Ok(())
}
