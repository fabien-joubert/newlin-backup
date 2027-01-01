#[allow(dead_code)]
mod common;
use common::Memory;
use std::{
    fs,
    io::{self, Result},
    path::PathBuf,
};
use steady_backup::{access::*, audit::*, backup::*, recovery::*, restore::*, *};
static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[47; 32]).unwrap());
struct Temp(PathBuf);
impl Temp {
    fn new() -> Result<Self> {
        let d = std::env::temp_dir().join(format!(
            "preview-test-{}",
            libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
        ));
        fs::create_dir(&d)?;
        Ok(Self(d))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture(n: usize) -> Result<(Memory, RepositoryWriter<Memory>, SnapshotId)> {
    let s = Memory::default();
    let mut repo = Repository::init(s.clone(), &KEY)?;
    let temp = Temp::new()?;
    fs::create_dir(temp.0.join("empty"))?;
    fs::create_dir(temp.0.join("sub"))?;
    fs::write(temp.0.join("sub/data"), [0, 255, 42])?;
    fs::write(temp.0.join("zero"), [])?;
    for i in 0..n {
        fs::write(temp.0.join(format!("item-{i:04}")), [1])?;
    }
    let id = repo.backup_tree(&temp.0)?.id;
    Ok((s, repo, id))
}
#[test]
fn tree_passes_and_exclusive_execution() -> Result<()> {
    let (store, repo, id) = fixture(0)?;
    let before = store.0.lock().unwrap().clone();
    let root = Temp::new()?;
    for (i, level) in [DryRunLevel::Fast, DryRunLevel::Metadata, DryRunLevel::Full]
        .into_iter()
        .enumerate()
    {
        let dest = root.0.join(format!("out-{i}"));
        let mut run = repo.dry_run_tree(
            id,
            &dest,
            DryRunOptions {
                level,
                probe: i == 1,
                ..Default::default()
            },
        )?;
        let mut entries = Vec::new();
        let r = run.advance(|event| {
            if let DryRunEvent::Entry(e) = event {
                entries.push(e);
            }
            Ok(())
        })?;
        assert!(r.is_ready(), "{r:?}");
        assert_eq!(r.indexed, i == 0);
        assert_eq!(r.manifests_checked, i != 0);
        assert_eq!((r.files, r.directories, r.logical_bytes), (2, 2, 3));
        assert_eq!(r.verified_files, if i == 2 { 2 } else { 0 });
        assert_eq!(entries.len(), 4);
        assert!(!dest.exists());
        assert_eq!(fs::read_dir(&root.0)?.count(), i);
        assert_eq!(r.volumes[0].logical_bytes, 3);
        assert_eq!(
            r.volumes[0].allocated_bytes,
            r.volumes[0].allocation_unit.map(u128::from)
        );
        run.into_plan()?
            .execute(ExecutionMode::Strict, |_| Ok(()))?;
        assert_eq!(fs::read(dest.join("sub/data"))?, [0, 255, 42]);
        assert!(dest.join("empty").is_dir());
    }
    assert_eq!(*store.0.lock().unwrap(), before);
    Ok(())
}
#[test]
fn stale_and_occupied_destinations_never_replace_files() -> Result<()> {
    let (_, repo, id) = fixture(0)?;
    let root = Temp::new()?;
    let mut run = repo.dry_run_tree(id, &root.0, Default::default())?;
    assert!(run.advance(|_| Ok(()))?.is_ready());
    fs::write(root.0.join("zero"), b"preserve")?;
    assert!(
        run.into_plan()?
            .execute(ExecutionMode::Adaptive, |_| Ok(()))
            .is_err()
    );
    let mut blocked = repo.dry_run_tree(id, &root.0, Default::default())?;
    assert!(!blocked.advance(|_| Ok(()))?.is_ready());
    assert!(blocked.into_plan().is_err());
    assert_eq!(fs::read(root.0.join("zero"))?, b"preserve");
    let owner_view = repo.browse(id, Default::default())?;
    let mut exact = owner_view.dry_run_file("zero", root.0.join("zero"), Default::default())?;
    assert!(!exact.advance(|_| Ok(()))?.is_ready());
    Ok(())
}
#[test]
fn selection_rights_and_streams() -> Result<()> {
    let (store, mut repo, id) = fixture(0)?;
    let root = Temp::new()?;
    let entries = repo.entries(id)?;
    let v = entries
        .iter()
        .find(|e| e.name == "sub/data")
        .unwrap()
        .version;
    let other = entries.iter().find(|e| e.name == "zero").unwrap().version;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let receipt = repo.grant(&key.recipient()?, &[v])?;
    receipt.delivery?;
    let ordinal = receipt.ordinal;
    let reader = Reader::open(store.clone(), key)?;
    let opts = DryRunOptions {
        level: DryRunLevel::Full,
        ..Default::default()
    };
    let mut denied = reader.dry_run_stream(ordinal, other, opts.clone())?;
    assert!(denied.advance(|_| Ok(())).is_err());
    let view = reader.browse(id, &[ordinal], Default::default())?;
    let mut named = view.dry_run_file("sub/data", root.0.join("x"), opts.clone())?;
    assert_eq!(named.advance(|_| Ok(()))?.verified_files, 1);
    named
        .into_plan()?
        .execute(ExecutionMode::Strict, |_| Ok(()))?;
    assert_eq!(fs::read(root.0.join("x"))?, [0, 255, 42]);
    let mut stream = reader.dry_run_stream(ordinal, v, opts.clone())?;
    assert!(stream.advance(|_| Ok(()))?.is_ready());
    let mut output = Vec::new();
    stream.into_plan()?.execute_stream(&mut output)?;
    assert_eq!(output, [0, 255, 42]);
    let mut data = &b"opaque"[..];
    let sid = repo
        .backup_streams(&mut [Stream::new("foo/bar", &mut data)])?
        .id;
    let mut run = repo.dry_run_named(sid, "foo/bar", opts.clone())?;
    let r = run.advance(|_| Ok(()))?;
    assert!(r.volumes.is_empty());
    assert_eq!(r.logical_bytes, 6);
    run.into_plan()?.execute_stream(&mut output)?;
    assert_eq!(&output[3..], b"opaque");
    let inventory = Salvage::open(store, &KEY)?;
    let mut salvage = inventory.dry_run_extract(Some(&[v]), root.0.join("saved"), opts)?;
    assert_eq!(salvage.advance(|_| Ok(()))?.verified_files, 1);
    let PlanResult::Salvage(rows) = salvage
        .into_plan()?
        .execute(ExecutionMode::Adaptive, |_| Ok(()))?
    else {
        panic!()
    };
    assert_eq!(
        fs::read(rows.into_iter().next().unwrap().result?)?,
        [0, 255, 42]
    );
    Ok(())
}
#[test]
fn pause_replay_restart_and_binding() -> Result<()> {
    let (_, repo, id) = fixture(0)?;
    let root = Temp::new()?;
    let dest = root.0.join("out");
    let progress = Temp::new()?;
    for durable in [false, true] {
        let options = DryRunOptions {
            progress: durable.then(|| progress.0.clone()),
            budget: Some(AuditBudget {
                requests: 1,
                bytes: u64::MAX,
            }),
            ..Default::default()
        };
        let mut run = repo.dry_run_tree(id, &dest, options.clone())?;
        let mut count = 0;
        let paused = run.advance(|e| {
            if matches!(e, DryRunEvent::Entry(_)) {
                count += 1;
            }
            Ok(())
        })?;
        assert_eq!(paused.status, DryRunStatus::Paused);
        assert_eq!(paused.traffic.gets + paused.traffic.ranges, 1);
        assert_eq!(count, 0);
        if durable {
            drop(run);
            assert!(
                repo.dry_run_tree(id, root.0.join("different"), options.clone())
                    .is_err()
            );
            run = repo.dry_run_tree(id, &dest, options.clone())?;
        }
        run.set_budget(AuditBudget::default());
        let done = run.advance(|_| Ok(()))?;
        assert!(done.is_ready());
        if durable {
            assert!(done.traffic.replayed_bytes > 0);
        }
        assert!(!dest.exists());
        if durable {
            fs::write(progress.0.join("00/a0000000000000000"), b"tamper")?;
            assert!(repo.dry_run_tree(id, &dest, options).is_err());
        }
    }
    Ok(())
}
#[test]
fn fallback_bounded_sort_and_observer_failure() -> Result<()> {
    let (s, repo, id) = fixture(125)?;
    s.0.lock()
        .unwrap()
        .retain(|k, _| !k.starts_with(['i', 'j']));
    let root = Temp::new()?;
    let options = DryRunOptions {
        tree: TreeRestoreOptions {
            metadata_bytes: 16384,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut run = repo.dry_run_tree(id, &root.0, options)?;
    let mut fallback = false;
    let mut names = std::collections::BTreeSet::new();
    let r = run.advance(|event| {
        match event {
            DryRunEvent::Fallback(_) => fallback = true,
            DryRunEvent::Entry(e) => {
                assert!(fallback);
                assert!(names.insert(e.original.unwrap()));
            }
            _ => (),
        }
        Ok(())
    })?;
    assert!(r.manifests_checked && !r.indexed);
    assert_eq!(names.len(), 129);
    assert!(r.sort.spill_bytes > 0);
    assert!(r.volumes.iter().any(|v| v.temporary_bytes > 0));
    assert!(run.advance(|_| Err(io::Error::other("cancel"))).is_err());
    assert!(run.into_plan().is_err());
    assert!(fs::read_dir(&root.0)?.next().is_none());
    Ok(())
}

#[test]
fn byte_limit_and_destination_rechecked_on_resume() -> Result<()> {
    let (_, repo, id) = fixture(0)?;
    let root = Temp::new()?;
    let opts = DryRunOptions {
        budget: Some(AuditBudget {
            bytes: 0,
            requests: 100,
        }),
        ..Default::default()
    };
    let mut run = repo.dry_run_tree(id, &root.0, opts)?;
    let r = run.advance(|_| Ok(()))?;
    assert_eq!(r.status, DryRunStatus::BudgetTooSmall);
    assert_eq!(r.traffic.gets + r.traffic.ranges, 0);
    run.set_budget(AuditBudget::default());
    fs::write(root.0.join("taken"), b"original")?;
    let r = run.advance(|_| Ok(()))?;
    assert_eq!(r.status, DryRunStatus::Complete);
    assert!(!r.is_ready());
    assert_eq!(fs::read(root.0.join("taken"))?, b"original");
    assert!(run.into_plan().is_err());
    Ok(())
}

#[test]
fn scratch_cannot_touch_destination() -> Result<()> {
    const CHILD: &str = "STEADY_PREVIEW_TEST_TEMP";
    if let Some(path) = std::env::var_os(CHILD) {
        let (_, repo, id) = fixture(0)?;
        let dest = PathBuf::from(path);
        assert_eq!(std::env::temp_dir().canonicalize()?, dest.canonicalize()?);
        let mut run = repo.dry_run_tree(id, &dest, Default::default())?;
        assert!(run.advance(|_| Ok(())).is_err());
        let options = DryRunOptions {
            progress: Some(dest.clone()),
            ..Default::default()
        };
        assert!(repo.dry_run_tree(id, &dest, options).is_err());
        assert!(fs::read_dir(dest)?.next().is_none());
        return Ok(());
    }
    let dir = Temp::new()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "scratch_cannot_touch_destination"])
        .env(CHILD, &dir.0)
        .env("TMPDIR", &dir.0)
        .env("TMP", &dir.0)
        .env("TEMP", &dir.0)
        .status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn report_conflict_and_restricted_progress_binding() -> Result<()> {
    let (store, mut repo, id) = fixture(0)?;
    let dir = Temp::new()?;
    let path = dir.0.join("report.jsonl");
    fs::write(&path, b"preserve")?;
    let opts = DryRunOptions {
        tree: TreeRestoreOptions {
            report_path: Some(path.clone()),
            ..Default::default()
        },
        probe: true,
        ..Default::default()
    };
    let mut run = repo.dry_run_tree(id, dir.0.join("new"), opts)?;
    let mut occupied = false;
    let r = run.advance(|e| {
        if let DryRunEvent::Issue(PlanIssue::Occupied(p)) = e {
            occupied = p == path.canonicalize()?;
        }
        Ok(())
    })?;
    assert!(occupied && !r.is_ready());
    assert_eq!(fs::read(path)?, b"preserve");
    drop(run);

    let version = repo
        .entries(id)?
        .into_iter()
        .find(|e| e.name == "zero")
        .unwrap()
        .version;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let other = ReaderKey::generate(repo.snapshot().repository)?;
    let receipt = repo.grant(&key.recipient()?, &[version])?;
    receipt.delivery?;
    let ordinal = receipt.ordinal;
    let a = Reader::open(store.clone(), key)?;
    let b = Reader::open(store, other)?;
    let progress = Temp::new()?;
    let options = DryRunOptions {
        progress: Some(progress.0.clone()),
        ..Default::default()
    };
    let mut first = a.dry_run_stream(ordinal, version, options.clone())?;
    assert!(first.advance(|_| Ok(()))?.is_ready());
    drop(first);
    assert!(b.dry_run_stream(ordinal, version, options.clone()).is_err());
    let mut again = a.dry_run_stream(ordinal, version, options)?;
    assert!(again.advance(|_| Ok(()))?.traffic.replayed_bytes > 0);
    Ok(())
}
