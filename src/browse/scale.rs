//! Generate real V3 tree manifests without two million host directory entries.
//! Keep writer buffers, reader allocations and the streaming oracle independent.
use super::*;
use std::{env, fs, path::PathBuf, process::Command, time::Instant};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
const BUDGET: usize = 4 << 20;
fn options() -> BrowseOptions {
    BrowseOptions {
        sort_bytes: BUDGET,
        read: ReadOptions {
            cache_bytes: 8 << 20,
        },
        ..Default::default()
    }
}
fn name(i: u64, root: u64) -> String {
    match i {
        0 => "album".into(),
        i if i < root => format!("photo-{i:08}"),
        _ => format!("album/child-{:08}", i - root),
    }
}
fn generate(path: &Path, n: u64, root: u64) -> Result<()> {
    let owner = Owner::generate()?;
    fs::write(path.join("key"), owner.secret())?;
    fs::create_dir(path.join("objects"))?;
    let mut repo = Repository::init(
        Disk::new(path.join("objects"))?,
        Credentials::Key(owner.secret()),
    )?;
    repo.set_index_options(options())?;
    let now = Instant::now();
    let (info, capture) = repo.publish_snapshot(
        SnapshotKind::Tree,
        None,
        BackupOptions::default(),
        &mut None,
        |tx| {
            // Parent first, then reverse logical order to exercise all merge runs.
            for i in std::iter::once(0).chain((1..n).rev()) {
                let bytes = (i % 1024).to_be_bytes();
                let mut input = if i == 0 { &[][..] } else { &bytes[..] };
                tx.add(
                    if i == 0 {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                    Some(UNIX_EPOCH),
                    Stream::new(&name(i, root), &mut input),
                )?;
                if (n - i).is_multiple_of(250000) && i != 0 {
                    println!("{} entries written in {:?}", n - i, now.elapsed());
                }
            }
            Ok(())
        },
    )?;
    assert_eq!(info.entries, n);
    repo.after_backup(info, capture);
    let stats = repo.last_index_attempt().unwrap().result.unwrap();
    assert!(stats.peak_batch_bytes <= BUDGET);
    assert_eq!(stats.scans, 0);
    assert!(stats.spill_bytes > 0);
    println!(
        "writer {:?}, {stats:?}, {:?}",
        now.elapsed(),
        repo.storage().usage()?
    );
    Ok(())
}
fn read(path: &Path, n: u64, root: u64) -> Result<()> {
    let seed: Id = fs::read(path.join("key"))?.try_into().unwrap();
    let repo =
        Repository::open_read_only(Disk::new(path.join("objects"))?, Credentials::Key(&seed))?;
    let info = repo.latest()?.unwrap();
    assert_eq!(info.entries, n);
    let now = Instant::now();
    // Match the tree API's production page cache. Keep the 4 MiB sort limit.
    let mut catalog = browse::RestoreCatalog::prepare(
        &repo,
        info.id,
        BrowseOptions {
            sort_bytes: BUDGET,
            ..Default::default()
        },
        false,
    )?;
    let mut children = 0;
    catalog.walk(|row| {
        if let browse::TreeRow::Child(entry) = row {
            assert_eq!(entry.name, name(children, root));
            children += 1;
        }
        Ok(())
    })?;
    assert_eq!(children, n);
    assert_eq!(catalog.stats.scans, 1);
    assert!(catalog.stats.peak_batch_bytes <= BUDGET);
    println!("{children} restore entries, {:?}", catalog.stats);
    drop(catalog);
    let destination = path.join("preview-only");
    let mut run = repo.dry_run_tree(
        info.id,
        &destination,
        DryRunOptions {
            tree: TreeRestoreOptions {
                metadata_bytes: BUDGET,
                ..Default::default()
            },
            ..Default::default()
        },
    )?;
    let mut listed = 0;
    let summary = run.advance(|event| {
        if let DryRunEvent::Entry(e) = event {
            assert_eq!(e.original.as_deref(), Some(name(listed, root).as_str()));
            listed += 1;
        }
        Ok(())
    })?;
    assert_eq!(listed, n);
    assert!(summary.is_ready() && summary.indexed && !destination.exists());
    assert_eq!(summary.logical_bytes, u128::from(n - 1) * 8);
    assert!(summary.sort.peak_batch_bytes <= BUDGET);
    println!(
        "{listed} preview entries, {:?}, {:?}, {:?}",
        summary.sort, summary.traffic, summary.volumes
    );
    drop(run);
    let view = repo.browse(info.id, options())?;
    assert!(view.indexed());
    for i in [1, n / 2, n - 1] {
        let mut bytes = Vec::new();
        view.restore_path(&name(i, root), &mut bytes)?;
        assert_eq!(bytes, (i % 1024).to_be_bytes());
    }
    assert!(matches!(view.lookup("album/missing")?, PathLookup::Absent));
    let mut pos = None;
    let mut count = 0;
    for limit in [417, usize::MAX] {
        let start = pos.take();
        let report = view.stream(start.as_deref(), |entry, cursor| {
            assert_eq!(entry.name, name(count, root));
            assert_eq!(entry.size, if count == 0 { 0 } else { 8 });
            count += 1;
            if count == limit as u64 {
                pos = Some(cursor.cursor()?);
                return Ok(false);
            }
            Ok(true)
        })?;
        assert!(report.indexed && !report.manifests_checked);
        assert_eq!(report.complete, pos.is_none());
    }
    assert_eq!(count, n);
    let mut i = root;
    loop {
        let page = view.read_dir(
            "album",
            pos.as_deref(),
            if pos.is_some() { 4093 } else { 417 },
        )?;
        assert!(page.report.indexed);
        for entry in page.entries {
            assert_eq!(entry.name, name(i, root));
            i += 1;
        }
        pos = page.next;
        if page.report.complete {
            break;
        }
        assert!(pos.is_some());
    }
    assert_eq!(i, n);
    println!(
        "reader {:?}, {count} ordered entries and {} children",
        now.elapsed(),
        n - root
    );
    #[cfg(target_os = "linux")]
    println!(
        "{:?}",
        fs::read_to_string("/proc/self/status")?
            .lines()
            .find(|line| line.starts_with("VmHWM:"))
    );
    Ok(())
}
fn audit(path: &Path, n: u64) -> Result<()> {
    let seed: Id = fs::read(path.join("key"))?.try_into().unwrap();
    let repo =
        Repository::open_read_only(Disk::new(path.join("objects"))?, Credentials::Key(&seed))?;
    let now = Instant::now();
    let report = repo.audit(AuditTarget::Repository, AuditOptions::default())?;
    assert_eq!(report.status, AuditStatus::Complete);
    assert_eq!(report.versions, n);
    assert_eq!(report.snapshots, 1);
    assert_eq!(report.blocks, 1024);
    assert_eq!(report.logical_bytes, (n - 1) * 8);
    println!(
        "audit {:?}, {n} verified versions, {:?}",
        now.elapsed(),
        report.traffic
    );
    #[cfg(target_os = "linux")]
    println!(
        "{:?}",
        fs::read_to_string("/proc/self/status")?
            .lines()
            .find(|line| line.starts_with("VmHWM:"))
    );
    Ok(())
}
fn run(test: &str, n: u64, children: u64) -> Result<()> {
    if let Some(path) = env::var_os("STEADY_NAVIGATION_READ") {
        if env::var_os("STEADY_AUDIT_CHILD").is_some() {
            return audit(Path::new(&path), n);
        }
        return read(Path::new(&path), n, n - children);
    }
    let dir = Scratch(env::temp_dir().join(format!(
        "steady-nav-{}",
        libsodium_rs::utils::bin2hex(&Owner::generate()?.identity()?)
    )));
    fs::create_dir(&dir.0)?;
    generate(&dir.0, n, n - children)?;
    for integrity in [false, true] {
        let mut child = Command::new(env::current_exe()?);
        // BSD time -l can exit unsuccessfully *after* a passing child when
        // sysctl is sandboxed. Probe the optional counter independently.
        // Never reinterpret or retry a failed test process.
        #[cfg(target_os = "macos")]
        if Command::new("/usr/bin/time")
            .args(["-l", "/usr/bin/true"])
            .output()
            .is_ok_and(|probe| probe.status.success())
        {
            child = Command::new("/usr/bin/time");
            child.arg("-l").arg(env::current_exe()?);
        }
        if integrity {
            child.env("STEADY_AUDIT_CHILD", "1");
        } else {
            child.env_remove("STEADY_AUDIT_CHILD");
        }
        let result = child
            .args(["--include-ignored", "--exact", test, "--nocapture"])
            .env("STEADY_NAVIGATION_READ", &dir.0)
            .output()?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        println!("{stdout}{}", String::from_utf8_lossy(&result.stderr));
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    Ok(())
}
#[test]
#[ignore = "full independent snapshot qualification"]
fn two_million_entries() -> Result<()> {
    run("backup::scale::two_million_entries", 2_000_000, 300_000)
}
#[test]
#[ignore = "smaller disk and external sort check"]
fn navigation_runs() -> Result<()> {
    run("backup::scale::navigation_runs", 36_000, 10_000)
}
