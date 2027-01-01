#[allow(dead_code)]
mod common;
use common::Memory;
use std::{
    fs,
    io::{self, Result},
};
use steady_backup::{access::*, backup::*, parity::*, recovery::*, store::*, *};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[50; 32]).unwrap());
static FRESH: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[51; 32]).unwrap());

fn payloads(store: &Memory) -> usize {
    store.0.lock().unwrap().values().map(Vec::len).sum()
}

#[test]
fn regroup_preserves_history_and_grants_and_leaves_no_orphans() -> Result<()> {
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), &KEY)?;
    repo.set_parity(Parity::Ten);
    let mut data = vec![0; 65536];
    for _ in 0..20 {
        libsodium_rs::random::fill_bytes(&mut data);
        repo.backup(&mut [Stream::new("one", &mut data.as_slice())])?;
    }
    let list = repo.snapshots()?;
    let version = repo.entries(list[19].id)?[0].version;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    repo.grant(&key.recipient()?, &[version])?.delivery?;
    let standalone = repo.add(&b"unlisted"[..], b"private")?;
    repo.protect(Parity::Ten)?;
    let orphan = format!("p{}", "0".repeat(64));
    s.create(&orphan, b"abandoned")?;
    let before = s.0.lock().unwrap().clone();
    let dst = Memory::default();
    let (copy, report) = repo.compact(dst.clone())?;
    assert_eq!(report.omitted_snapshots, 0);
    assert_eq!(report.source, repo.snapshot());
    assert_eq!(report.receipt.snapshot(), copy.snapshot());
    assert_eq!(report.snapshots.len(), 20);
    assert_eq!(copy.snapshots()?, list);
    assert_eq!(*s.0.lock().unwrap(), before);
    assert_eq!(dst.get(&orphan)?, None);
    assert!(report.integrity.healthy());
    let mut out = vec![];
    copy.restore(standalone, &mut out)?;
    assert_eq!(out, b"unlisted");
    let reader = Reader::open(dst.clone(), key)?;
    out.clear();
    reader.restore(1, version, &mut out)?;
    assert_eq!(out, data);
    assert!(reader.restore(1, standalone, io::sink()).is_err());
    let old = payloads(&s);
    let new = payloads(&dst);
    println!("full regroup: {old} -> {new} bytes");
    assert!(new * 10 < old * 7);
    let mut writer = Repository::open(dst, &KEY)?;
    assert_eq!(writer.parity(), Parity::Ten);
    writer.backup(&mut [Stream::new("next", &mut &b"after"[..])])?;
    assert!(writer.check().unwrap().healthy());
    Ok(())
}

#[test]
fn regroup_keeps_stronger_manual_protection_and_allows_cancellation_during_copy() -> Result<()> {
    let source = Memory::default();
    let mut repo = Repository::init(source.clone(), &KEY)?;
    for i in 0..20u8 {
        repo.add_with(&[i; 8192][..], b"", Compression::Raw)?;
    }
    repo.protect(Parity::Twenty)?;
    repo.set_parity(Parity::Five);
    repo.backup(&mut [Stream::new("new", &mut &b"data"[..])])?;
    assert_eq!(repo.check().unwrap().active, Some(Parity::Five));
    let before = source.0.lock().unwrap().clone();
    let (copy, report) = repo.compact(Memory::default())?;
    assert_eq!(report.integrity.active, Some(Parity::Twenty));
    assert_eq!(copy.saved_parity()?, Parity::Five);
    let mut stop = |event| match event {
        IntegrityEvent::Progress {
            phase: Phase::Repair,
            completed: 2,
        } => Err(io::ErrorKind::Interrupted.into()),
        _ => Ok(()),
    };
    let err = repo
        .compact_with_progress(Memory::default(), Some(&mut stop))
        .err()
        .unwrap();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert_eq!(*source.0.lock().unwrap(), before);
    Ok(())
}

#[test]
fn retention_keeps_order_metadata_and_content_even_after_media_loss() -> Result<()> {
    let source = Memory::default();
    let mut repo = Repository::init(source.clone(), &KEY)?;
    repo.set_parity(Parity::Ten);
    let mut list = vec![];
    for i in 0..4 {
        let data = [i; 200];
        let mut input = data.as_slice();
        let mut stream = Stream::new("payload", &mut input);
        stream.metadata = b"binary";
        list.push(repo.backup(&mut [stream])?.snapshot);
    }
    let lost = source
        .0
        .lock()
        .unwrap()
        .keys()
        .find(|k| k.starts_with('p'))
        .unwrap()
        .clone();
    source.0.lock().unwrap().remove(&lost);
    let before = source.0.lock().unwrap().clone();
    let dst = Memory::default();
    let (all, full) = repo.compact_snapshots(dst.clone(), &FRESH, Retention::All, Parity::Ten)?;
    assert!(full.integrity.healthy());
    assert_ne!(all.snapshot().repository, repo.snapshot().repository);
    assert!(
        full.source_incidents
            .iter()
            .any(|i| i.object == lost && i.resolution == Resolution::Reconstructed)
    );
    assert!(Repository::open(dst, &KEY).is_err());
    for keep in [
        Retention::Latest(2),
        Retention::Only(vec![list[3].id, list[2].id]),
    ] {
        let (r, report) = repo.compact_snapshots(Memory::default(), &FRESH, keep, Parity::Five)?;
        assert_eq!(report.omitted_snapshots, 2);
        assert!(r.snapshot_info(list[0].id).is_err());
        let new = r.snapshots()?;
        for (i, snap) in new.iter().enumerate() {
            let prior = list[i + 2];
            assert_eq!(report.snapshots[i], (prior.id, snap.id));
            assert_ne!(snap.id, prior.id);
            assert_eq!(snap.created_unix_seconds, prior.created_unix_seconds);
            let mut out = vec![];
            assert_eq!(
                r.restore((snap.id, "payload"), &mut out)?.metadata,
                b"binary"
            );
            assert_eq!(out, vec![i as u8 + 2; 200]);
        }
        assert_eq!(r.verify()?, 2);
        assert_eq!(r.saved_parity()?, Parity::Five);
    }
    assert_eq!(*source.0.lock().unwrap(), before);
    Ok(())
}

#[test]
fn fail_closed_on_invalid_target_selection_or_interruption() -> Result<()> {
    let src = Memory::default();
    let mut w = Repository::init(src.clone(), &KEY)?;
    let id = w
        .backup(&mut [Stream::new("item", &mut &b"content"[..])])?
        .id;
    let before = src.0.lock().unwrap().clone();
    let target = Memory::default();
    for spec in [
        Retention::Latest(0),
        Retention::Only(vec![id, id]),
        Retention::Only(vec![SnapshotId([0; 32])]),
    ] {
        assert!(
            w.compact_snapshots(target.clone(), &FRESH, spec, Parity::Off)
                .is_err()
        );
    }
    assert!(
        w.compact_snapshots(target.clone(), &KEY, Retention::All, Parity::Ten)
            .is_err()
    );
    assert!(
        w.compact_snapshots(src.clone(), &FRESH, Retention::All, Parity::Ten)
            .is_err()
    );
    assert!(w.compact(src.clone()).is_err());
    assert!(target.is_empty()?);
    let mut stop = |_| Err(io::ErrorKind::Interrupted.into());
    assert!(
        w.compact_snapshots_with_progress(
            target.clone(),
            &FRESH,
            Retention::All,
            Parity::Ten,
            Some(&mut stop)
        )
        .is_err()
    );
    assert!(w.compact(target).is_err());
    assert_eq!(*src.0.lock().unwrap(), before);
    let mut another = Repository::open(src, &KEY)?;
    another.add(io::empty(), b"")?;
    assert!(w.compact(Memory::default()).is_err());
    Ok(())
}

#[test]
fn disk_retention_preserves_empty_dirs_and_timestamps() -> Result<()> {
    let root = std::env::temp_dir().join(format!(
        "steady-compact-{}",
        libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
    ));
    fs::create_dir(&root)?;
    let result = (|| {
        fs::create_dir_all(root.join("input/empty"))?;
        fs::write(root.join("input/data"), b"contents")?;
        fs::create_dir(root.join("objects"))?;
        fs::create_dir(root.join("new"))?;
        let mut repo = Repository::init(Disk::new(root.join("objects"))?, &KEY)?;
        let saved = repo.backup(&root.join("input"))?;
        assert!(repo.usage()?.bytes > 0);
        let entries = repo.entries(saved.id)?;
        let (r, report) = repo.compact_snapshots(
            Disk::new(root.join("new"))?,
            &FRESH,
            Retention::Latest(1),
            Parity::Ten,
        )?;
        let id = report.snapshots[0].1;
        r.restore(id, root.join("restored"))?;
        assert!(root.join("restored/empty").is_dir());
        assert_eq!(fs::read(root.join("restored/data"))?, b"contents");
        for (a, b) in r.entries(id)?.iter().zip(entries) {
            assert_eq!(a.modified, b.modified);
            assert_eq!(a.name, b.name);
        }
        Ok(())
    })();
    fs::remove_dir_all(root)?;
    result
}
