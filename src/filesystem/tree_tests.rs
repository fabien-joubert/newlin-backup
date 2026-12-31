//! Generate V3 names independently of what the host volume can store.
use super::*;
use std::{env, fs, path::PathBuf, process::Command};

struct Lab(PathBuf);
impl Lab {
    fn new() -> Result<Self> {
        let path = env::temp_dir().join(format!(
            "steady-names-{}",
            libsodium_rs::utils::bin2hex(&Owner::generate()?.identity()?)
        ));
        fs::create_dir(&path)?;
        Ok(Self(path.canonicalize()?))
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(path: &Path, names: &[&str]) -> Result<(RepositoryWriter<Disk>, SnapshotId)> {
    let store = path.join("objects");
    fs::create_dir(&store)?;
    let mut repo = Repository::init(Disk::new(store)?, Credentials::Key(&[21; 32]))?;
    let (info, _) = repo.publish_snapshot(
        SnapshotKind::Tree,
        None,
        Default::default(),
        &mut None,
        |tx| {
            for &name in names {
                let (kind, name, mut body) = match name.strip_suffix('/') {
                    Some(dir) => (EntryKind::Directory, dir, &[][..]),
                    None => (EntryKind::File, name, name.as_bytes()),
                };
                tx.add(kind, Some(UNIX_EPOCH), Stream::new(name, &mut body))?;
            }
            Ok(())
        },
    )?;
    Ok((repo, info.id))
}

#[test]
fn target_rules_and_original_names() -> Result<()> {
    let lab = Lab::new()?;
    fs::write(lab.0.join("Probe"), [])?;
    fs::write(lab.0.join("é"), [])?;
    let folded = lab.0.join("probe").exists();
    let unicode = lab.0.join("e\u{301}").exists();
    println!("case aliases={folded}, Unicode aliases={unicode}");
    let names = [
        "photos/",
        "Photos/",
        "photos/sub/",
        "Photos/a",
        "photos/sub/z",
        "photos/b",
        "Photo.jpg",
        "photo.jpg",
        "photo (2).jpg",
        "file/",
        "FILE",
        "file/x",
        "é",
        "e\u{301}",
        "empty/",
        "photos !/",
        "photos !/nested/",
        "photos !/nested/x",
        ".steady-renames.jsonl",
    ];
    let (repo, id) = fixture(&lab.0, &names)?;
    let out = lab.0.join("out");
    let mut events = vec![];
    let (report, _) = repo
        .restore_tree_with_options(
            id,
            &out,
            TreeRestoreOptions {
                batch_size: 2,
                ..Default::default()
            },
            |ev| {
                events.push(ev.clone());
                Ok(())
            },
            None,
        )
        .map_err(|e| e.cause)?;
    assert_eq!(report.catalog.scans, 1);
    assert_eq!(report.changed, events.len() as u64);
    assert_eq!(report.report_path.is_some(), folded || unicode);
    if let Some(path) = report.report_path {
        assert_eq!(path.file_name().unwrap(), ".steady-renames (2).jsonl");
        let text = fs::read_to_string(path)?;
        assert!(text.contains("\"complete\":true"));
        assert_eq!(text.matches("\"confirmed\":").count(), events.len());
    }
    for raw in names {
        let orig = raw.trim_end_matches('/');
        let event = events.iter().find(|e| e.original == orig);
        let target = event.map_or(orig, |e| &e.restored);
        if raw.ends_with('/') {
            assert!(out.join(target).is_dir());
        } else {
            assert_eq!(fs::read(out.join(target))?, orig.as_bytes());
        }
    }
    if folded {
        assert_eq!(fs::read(out.join("photo (3).jpg"))?, b"photo.jpg");
        assert_eq!(fs::read(out.join("photos (2)/sub/z"))?, b"photos/sub/z");
        assert!(!out.join("Photos/b").exists());
    }
    assert_eq!(events.iter().any(|e| e.original == "é"), unicode);
    assert!(repo.restore_tree(id, &out).is_err());
    let original = repo.entries(id)?;
    assert_eq!(
        original.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        names.map(|n| n.trim_end_matches('/'))
    );
    let file = original.iter().find(|e| e.name == "Photo.jpg").unwrap();
    assert!(
        repo.restore_file(file.version, out.join("Photo.jpg"))
            .is_err()
    );
    Ok(())
}

#[test]
fn recovery_and_custom_report() -> Result<()> {
    let lab = Lab::new()?;
    let (repo, id) = fixture(
        &lab.0,
        &[
            "no-room/",
            "no-room/x",
            "no-room/y",
            "conflict",
            "conflict (2)",
            ".steady-recovered",
        ],
    )?;
    let out = lab.0.join("out");
    let custom = lab.0.join("custom.jsonl");
    let options = TreeRestoreOptions {
        report_path: Some(custom.clone()),
        batch_size: 1,
        ..Default::default()
    };
    filesystem::fault::SIMULATE.set(true);
    let mut events = vec![];
    let (report, _) = repo
        .restore_tree_with_options(
            id,
            &out,
            options.clone(),
            |ev| {
                events.push(ev.clone());
                Ok(())
            },
            None,
        )
        .map_err(|e| e.cause)?;
    assert_eq!(report.changed, 3);
    assert_eq!(report.report_path.as_ref(), Some(&custom));
    let text = fs::read_to_string(&custom)?;
    for event in events {
        assert_eq!(
            fs::read(out.join(&event.restored))?,
            event.original.as_bytes()
        );
        assert_eq!(event.report_path, custom);
        assert!(text.contains(&event.restored));
        if event.reason == RenameReason::Recovered {
            assert!(event.restored.starts_with(".steady-recovered-2/"));
        } else {
            assert_eq!(event.restored, "conflict (3)");
        }
    }
    let resumed = repo.resume_tree(id, &out)?;
    assert_eq!((resumed.reused_files, resumed.restored_files), (5, 0));
    assert!(!out.join(".steady-recovered-3").exists());
    assert!(repo.resume_tree(id, &lab.0).is_err());
    assert!(repo.resume_tree(id, lab.0.join("objects/invalid")).is_err());
    let retry = lab.0.join("retry");
    assert!(
        repo.restore_tree_with_options(id, &retry, options, |_| Ok(()), None)
            .is_err()
    );
    assert_eq!(text, fs::read_to_string(&custom)?);
    assert!(!retry.join("conflict (3)").exists());
    fs::remove_file(custom)?;
    filesystem::fault::SIMULATE.set(false);
    let exact = lab.0.join("exact");
    repo.restore_tree(id, &exact)?;
    assert_eq!(fs::read(exact.join("no-room/x"))?, b"no-room/x");
    assert!(!exact.join(".steady-renames.jsonl").exists());
    Ok(())
}

#[test]
fn tree_budget_and_rescans() -> Result<()> {
    let lab = Lab::new()?;
    let names: Vec<_> = (0..135)
        .map(|id| format!("{id:05}-{}", "a".repeat(90)))
        .collect();
    let (repo, id) = fixture(
        &lab.0,
        &names.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    let mut opts = TreeRestoreOptions {
        metadata_bytes: 16384,
        temporary: false,
        ..Default::default()
    };
    let out = lab.0.join("out");
    assert!(
        repo.restore_tree_with_options(id, &out, opts.clone(), |_| Ok(()), None)
            .is_err()
    );
    assert!(!out.exists());
    for temporary in [false, true] {
        let out = lab.0.join(temporary.to_string());
        opts.temporary = temporary;
        opts.allow_rescans = !temporary;
        let (report, _) = repo
            .restore_tree_with_options(id, &out, opts.clone(), |_| panic!(), None)
            .map_err(|e| e.cause)?;
        assert_eq!(report.catalog.scans == 1, temporary);
        assert_eq!(report.catalog.spill_bytes > 0, temporary);
        assert!(report.catalog.peak_batch_bytes <= 16384);
        assert!(report.report_path.is_none());
        for name in &names {
            assert_eq!(fs::read(out.join(name))?, name.as_bytes());
        }
    }
    Ok(())
}
#[test]
fn invalid_catalog_before_output() -> Result<()> {
    for names in [
        ["ok", "x", "x"],
        ["ok", "x/y", "x/"],
        ["ok", "x", "x/y"],
        ["ok", "x", "missing/z"],
    ] {
        let lab = Lab::new()?;
        let (repo, id) = fixture(&lab.0, &names)?;
        let out = lab.0.join("out");
        assert!(repo.restore_tree(id, &out).is_err());
        assert!(!out.exists());
    }
    Ok(())
}
#[test]
fn crash_at_report_boundary() -> Result<()> {
    if let Ok(path) = env::var("STEADY_RENAME_CRASH_PATH") {
        let root = Path::new(&path);
        let repo = Repository::open_read_only(
            Disk::new(root.join("objects"))?,
            Credentials::Key(&[21; 32]),
        )?;
        let id = repo.latest()?.unwrap().id;
        let cut = env::var("STEADY_RENAME_CUT").unwrap();
        filesystem::fault::CUT.set(Box::leak(cut.into_boxed_str()));
        filesystem::fault::SIMULATE.set(true);
        repo.restore_tree(id, root.join(env::var("STEADY_RENAME_CUT").unwrap()))?;
        panic!("missing cut");
    }
    let lab = Lab::new()?;
    let (repo, id) = fixture(&lab.0, &["conflict", "conflict (2)"])?;
    for (i, step) in [
        "before-intentions",
        "after-intentions",
        "after-install",
        "before-confirmations",
        "after-confirmations",
    ]
    .into_iter()
    .enumerate()
    {
        let result = Command::new(env::current_exe()?)
            .args(["--exact", "backup::tree_tests::crash_at_report_boundary"])
            .env("STEADY_RENAME_CRASH_PATH", &lab.0)
            .env("STEADY_RENAME_CUT", step)
            .output()?;
        assert_eq!(result.status.code(), Some(83), "{result:?}");
        let dir = lab.0.join(step);
        let text = fs::read_to_string(dir.join(".steady-renames.jsonl"))?;
        assert_eq!(text.contains("\"planned\":1"), i >= 1);
        assert_eq!(dir.join("conflict (3)").exists(), i >= 2);
        assert_eq!(text.contains("\"confirmed\":1"), i >= 4);
        assert!(!text.contains("\"complete\""));
        assert!(!dir.join("conflict (4)").exists());
        assert_eq!(fs::read(dir.join("conflict (2)"))?, b"conflict (2)");
        filesystem::fault::SIMULATE.set(true);
        let resumed = repo.resume_tree(id, &dir)?;
        assert_eq!(resumed.reused_files, if i >= 2 { 2 } else { 1 });
        assert_eq!(resumed.restored_files, u64::from(i < 2));
        assert_eq!(fs::read(dir.join("conflict (3)"))?, b"conflict");
        assert!(!dir.join("conflict (4)").exists());
        assert_eq!(fs::read_to_string(dir.join(".steady-renames.jsonl"))?, text);
        assert_eq!(repo.resume_tree(id, &dir)?.restored_files, 0);
        filesystem::fault::SIMULATE.set(false);
    }
    Ok(())
}

#[test]
fn report_errors_and_explicit_paths_stop_without_replacement() -> Result<()> {
    let lab = Lab::new()?;
    let (repo, id) = fixture(&lab.0, &["conflict", "conflict (2)"])?;
    filesystem::fault::SIMULATE.set(true);
    let out = lab.0.join("out");
    let opts = TreeRestoreOptions {
        batch_size: 0,
        ..Default::default()
    };
    assert!(
        repo.restore_tree_with_options(id, &out, opts, |_| Ok(()), None)
            .is_err()
    );
    assert!(!out.exists());
    let path = lab.0.join("objects/report");
    let opts = TreeRestoreOptions {
        report_path: Some(path.clone()),
        ..Default::default()
    };
    assert!(
        repo.restore_tree_with_options(id, &out, opts, |_| Ok(()), None)
            .is_err()
    );
    assert!(!path.exists());
    let out = lab.0.join("stop");
    let result = repo.restore_tree_with_options(
        id,
        &out,
        Default::default(),
        |_| Err(io::Error::other("observer stopped")),
        None,
    );
    assert!(result.is_err());
    let text = fs::read_to_string(out.join(".steady-renames.jsonl"))?;
    assert!(text.contains("\"confirmed\":1") && !text.contains("\"complete\""));
    assert_eq!(fs::read(out.join("conflict (3)"))?, b"conflict");
    let mut refused = true;
    let err = disk::atomic_status(&out.join("stage"), &mut refused, |_| -> Result<()> {
        Err(io::ErrorKind::AlreadyExists.into())
    })
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert!(!refused);
    assert!(!out.join("stage").exists());
    Ok(())
}

#[test]
fn sync_error_after_install_is_not_a_name_collision() -> Result<()> {
    let lab = Lab::new()?;
    let (repo, id) = fixture(&lab.0, &["conflict"])?;
    filesystem::fault::SIMULATE.set(true);
    filesystem::fault::CUT.set("late-sync");
    let out = lab.0.join("out");
    let args = repo.restore_tree(id, &out);
    filesystem::fault::CUT.set("");
    assert_eq!(args.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(out.join("conflict (2)"))?, b"conflict");
    assert!(!out.join("conflict (3)").exists());
    let report = fs::read_to_string(out.join(".steady-renames.jsonl"))?;
    assert!(report.contains("\"planned\":1"));
    assert!(!report.contains("\"confirmed\"") && !report.contains("\"refused\""));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn actual_long_path_preserves_bytes() -> Result<()> {
    let lab = Lab::new()?;
    let mut name = String::new();
    let mut paths = Vec::new();
    for _ in 0..8 {
        name.push_str(&"d".repeat(165));
        name.push('/');
        paths.push(name.clone());
    }
    name.push_str("document");
    paths.push(name.clone());
    let (repo, id) = fixture(
        &lab.0,
        &paths.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    let out = lab.0.join("out");
    let mut preview = repo.dry_run_tree(id, &out, Default::default())?;
    let result = preview.advance(|_| Ok(()))?;
    assert!(result.is_ready() && !out.exists());
    if cfg!(any(target_os = "macos", windows)) {
        assert!(result.risks > 0);
    }
    let mut actual = name.clone();
    repo.restore_tree_with_options(
        id,
        &out,
        Default::default(),
        |ev| {
            if ev.original == name {
                actual = ev.restored.clone();
            }
            Ok(())
        },
        None,
    )
    .map_err(|e| e.cause)?;
    assert_eq!(fs::read(out.join(actual))?, name.as_bytes());
    Ok(())
}

#[test]
fn preview_strict_and_adaptive_names() -> Result<()> {
    let lab = Lab::new()?;
    let (repo, id) = fixture(&lab.0, &["conflict", "conflict (2)", "other"])?;
    for (name, mode, probe) in [
        ("strict", ExecutionMode::Strict, false),
        ("adaptive", ExecutionMode::Adaptive, false),
        ("observed", ExecutionMode::Strict, true),
    ] {
        let dest = lab.0.join(name);
        let mut run = repo.dry_run_tree(
            id,
            &dest,
            DryRunOptions {
                probe,
                tree: TreeRestoreOptions {
                    report_path: Some(dest.join("changes.jsonl")),
                    ..Default::default()
                },
                ..Default::default()
            },
        )?;
        filesystem::fault::SIMULATE.set(probe);
        let summary = run.advance(|_| Ok(()))?;
        assert_eq!(summary.changed, u64::from(probe));
        assert!(!dest.exists());
        filesystem::fault::SIMULATE.set(true);
        let mut deviations = 0;
        let result = run.into_plan()?.execute(mode, |e| {
            if matches!(e, DryRunEvent::Deviation { .. }) {
                deviations += 1;
            }
            Ok(())
        });
        filesystem::fault::SIMULATE.set(false);
        if name == "strict" {
            assert!(result.is_err());
            assert!(!dest.join("conflict (3)").exists());
        } else {
            result?;
            assert_eq!(deviations, usize::from(!probe));
            assert!(dest.join("changes.jsonl").is_file());
            assert_eq!(fs::read(dest.join("conflict (3)"))?, b"conflict");
        }
    }
    Ok(())
}

#[test]
fn preview_case_unicode_and_nested_aliases() -> Result<()> {
    let lab = Lab::new()?;
    let (repo, id) = fixture(
        &lab.0,
        &[
            "Docs/", "docs/", "Docs/a", "docs/A", "docs/a", "é", "e\u{301}",
        ],
    )?;
    let dest = lab.0.join("restore");
    let mut passive = repo.dry_run_tree(id, &dest, Default::default())?;
    assert!(passive.advance(|_| Ok(()))?.risks >= 3);
    let mut observed = repo.dry_run_tree(
        id,
        &dest,
        DryRunOptions {
            probe: true,
            ..Default::default()
        },
    )?;
    let mut rows = Vec::new();
    observed.advance(|e| {
        if let DryRunEvent::Entry(e) = e
            && e.kind == Some(EntryKind::File)
        {
            rows.push((e.original.unwrap(), e.destination.unwrap()));
        }
        Ok(())
    })?;
    observed
        .into_plan()?
        .execute(ExecutionMode::Strict, |_| Ok(()))?;
    for (name, to) in &rows {
        assert_eq!(fs::read(dest.join(to))?, name.as_bytes());
    }
    let report = repo.resume_tree(id, &dest)?;
    assert_eq!(report.restored_files, 0);
    assert_eq!(report.reused_files, rows.len() as u64);
    assert!(report.tree.report_path.is_none());
    Ok(())
}

#[test]
fn verify_restored_plan_uses_confirmed_names_and_recovery_paths() -> Result<()> {
    let lab = Lab::new()?;
    let (repo, id) = fixture(
        &lab.0,
        &[
            "conflict/",
            "conflict/file",
            "no-room/",
            "no-room/x",
            ".steady-renames.jsonl",
            ".steady-recovered",
        ],
    )?;
    for (name, mode, probe) in [
        ("adaptive", ExecutionMode::Adaptive, false),
        ("strict", ExecutionMode::Strict, true),
    ] {
        let dest = lab.0.join(name);
        let mut run = repo.dry_run_tree(
            id,
            &dest,
            DryRunOptions {
                probe,
                ..Default::default()
            },
        )?;
        filesystem::fault::SIMULATE.set(probe);
        let summary = run.advance(|_| Ok(()))?;
        assert!(summary.is_ready());
        filesystem::fault::SIMULATE.set(true);
        let installed = run.into_plan()?.execute_tree(mode, |_| Ok(()));
        filesystem::fault::SIMULATE.set(false);
        let installed = installed?;
        assert_eq!(installed.report().changed, 3);
        let mut moved = None;
        let check = installed.verify(DiffMode::Fast, |event| {
            if event
                .expected
                .as_ref()
                .is_some_and(|e| e.name == "no-room/x")
            {
                moved = Some(event.path);
            }
            Ok(())
        })?;
        assert!(check.is_match(), "{check:?}");
        assert_eq!(check.identical, 6);
        assert!(
            !repo
                .verify_restored_tree(id, &dest, DiffMode::Fast, |_| Ok(()))?
                .is_match()
        );
        let moved = dest.join(moved.unwrap());
        fs::write(moved.with_file_name("new"), b"extra")?;
        fs::write(&moved, b"wrong")?;
        fs::write(
            installed.report().report_path.as_ref().unwrap(),
            b"fake paths",
        )?;
        fs::write(dest.join(".steady-renames.jsonl"), b"changed")?;
        let check = installed.verify(DiffMode::Verify, |_| Ok(()))?;
        assert_eq!((check.different, check.extra), (2, 1));
        assert!(!check.is_match());
    }
    Ok(())
}
