//! Opt-in rehearsal for a frozen, representative tree on a private volume.
//! No application keys or existing backup repository are used.
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Result},
    path::{Path, PathBuf},
    time::Instant,
};
use steady_backup::{access::*, backup::*, parity::*, *};

fn private_child(parent: &Path) -> Result<PathBuf> {
    let path = parent.join(format!(
        "steady-trial-{}",
        libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&path)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&path)?;
    Ok(path)
}

fn require(condition: bool, message: &'static str) -> Result<()> {
    if !condition {
        return Err(io::Error::other(message));
    }
    Ok(())
}

// Check the source independently of the library's catalog and digests.
// Include empty directories and reject any extra output.
fn compare(source: &Path, restored: &Path, buffers: &mut [u8]) -> Result<u64> {
    let mut count = 0;
    let mut children = 0;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let other = restored.join(entry.file_name());
        let kind = entry.file_type()?;
        let output = fs::symlink_metadata(&other)?;
        if kind.is_dir() && output.is_dir() {
            count += compare(&entry.path(), &other, buffers)?;
        } else {
            require(kind.is_file() && output.is_file(), "entry type mismatch")?;
            let mut input = File::open(entry.path())?;
            let mut copy = File::open(other)?;
            let (left, right) = buffers.split_at_mut(buffers.len() / 2);
            loop {
                let read = input.read(left)?;
                if read == 0 {
                    require(copy.read(right)? == 0, "longer restored file")?;
                    break;
                }
                copy.read_exact(&mut right[..read])?;
                require(left[..read] == right[..read], "restored bytes differ")?;
            }
        }
        count += 1;
        children += 1;
    }
    for entry in fs::read_dir(restored)? {
        entry?;
        require(children > 0, "extra restored entry")?;
        children -= 1;
    }
    require(children == 0, "missing restored entry")?;
    Ok(count)
}

fn rehearse(source: &Path, scratch: &Path) -> Result<()> {
    let source = source.canonicalize()?;
    let scratch = scratch.canonicalize()?;
    require(
        source.is_dir()
            && scratch.is_dir()
            && !source.starts_with(&scratch)
            && !scratch.starts_with(&source),
        "provide two separate, non-overlapping directories",
    )?;
    let work = private_child(&scratch)?;
    let result = (|| {
        let start = Instant::now();
        let owner = Owner::generate()?;
        let key = Credentials::Key(owner.secret());
        let primary = private_child(&work)?;
        let replica = private_child(&work)?;
        let mut writer = Repository::init(Disk::new(&primary)?, key)?;
        writer.set_parity(Parity::RECOMMENDED);
        let saved = writer.backup(&source)?;
        let head = writer.snapshot();
        drop(writer);
        let source_repo = Repository::open_read_only(Disk::new(&primary)?, key)?;
        require(
            source_repo.snapshot() == head,
            "unexpected reopened journal",
        )?;
        let checked = source_repo.check().map_err(|e| e.cause)?;
        require(
            checked.healthy()
                && checked.protected_through == Some(head)
                && checked.active == Some(Parity::RECOMMENDED),
            "incomplete source protection",
        )?;
        let verified = source_repo.verify_all(4096, |_| Ok(()))?;
        let usage = source_repo.usage()?;
        let (copy, report) = source_repo.repair(Disk::new(&replica)?)?;
        require(
            report.incidents.is_empty() && report.protected_through == Some(head),
            "unexpected recovery incidents",
        )?;
        drop((copy, source_repo));
        let copy = Repository::open_read_only(Disk::new(replica)?, key)?;
        require(
            copy.snapshot() == head && copy.check().map_err(|e| e.cause)?.healthy(),
            "replica failed independent check",
        )?;
        let restored = work.join("restored");
        let (_, report) = copy
            .restore_reported(saved.id, &restored, None)
            .map_err(|e| e.cause)?;
        require(report.incidents.is_empty(), "unexpected restore incidents")?;
        let entries = compare(&source, &restored, &mut vec![0; 128 * 1024])?;
        require(entries == saved.entries, "entry count mismatch")?;
        println!(
            "Compared {entries} entries, {} logical bytes, {} stored bytes in {} objects, elapsed {:?}",
            verified.logical_bytes(),
            usage.bytes,
            usage.objects,
            start.elapsed()
        );
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(&work);
    result.and(cleanup)
}

#[test]
#[ignore = "requires STEADY_TRIAL_SOURCE and STEADY_TRIAL_SCRATCH on private storage"]
fn representative_tree() -> Result<()> {
    let path = |var| {
        env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing trial directory"))
    };
    rehearse(
        &path("STEADY_TRIAL_SOURCE")?,
        &path("STEADY_TRIAL_SCRATCH")?,
    )
}

#[test]
fn rehearsal_checks_contents_and_removes_only_its_own_scratch_data() -> Result<()> {
    let base = private_child(&env::temp_dir())?;
    let result = (|| {
        let source = private_child(&base)?;
        let scratch = private_child(&base)?;
        fs::create_dir_all(source.join("tree/empty"))?;
        fs::write(source.join("tree/data"), vec![7; 200_001])?;
        fs::write(source.join("empty"), b"")?;
        fs::write(scratch.join("keep"), b"unchanged")?;
        assert!(rehearse(&source, &source.join("tree")).is_err());
        rehearse(&source, &scratch)?;
        assert_eq!(fs::read_dir(&scratch)?.count(), 1);
        assert_eq!(fs::read(scratch.join("keep"))?, b"unchanged");
        assert_eq!(fs::read(source.join("tree/data"))?.len(), 200_001);
        Ok(())
    })();
    let cleanup = fs::remove_dir_all(base);
    result.and(cleanup)
}
