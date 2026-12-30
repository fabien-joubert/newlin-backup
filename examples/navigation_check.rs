//! Companion to alternate.rs. Only the current build needs the navigation API.
//! The caller supplies a disposable mixed-version fixture and a new copy path.
use std::{env, fs, io::Result, path::PathBuf};
use steady_backup::*;

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let path = PathBuf::from(args.next().unwrap());
    let creds = if args.next().unwrap() == "password" {
        Credentials::Password(b"synthetic-only")
    } else {
        Credentials::Key(&[47; 32])
    };
    let copy = PathBuf::from(args.next().unwrap());
    let objects = path.join("objects");
    let mut repo = Repository::open(Disk::new(&objects)?, creds)?;
    let position = repo.snapshot();
    let snapshots = repo.snapshots()?;
    let report = repo.audit(AuditTarget::Repository, AuditOptions::default())?;
    assert_eq!(report.status, AuditStatus::Complete);
    assert_eq!(report.snapshots, snapshots.len() as u64);
    assert_eq!(report.versions, repo.verify_all(16, |_| Ok(()))?.versions());
    let mut indexed = 0;
    for info in &snapshots {
        let v = repo.browse(info.id, Default::default())?;
        if v.indexed() {
            indexed += 1;
        } else {
            repo.build_path_index(info.id, Default::default())?;
        }
        let v = repo.browse(info.id, Default::default())?;
        assert!(v.indexed());
        let mut bytes = Vec::new();
        v.restore_named("shared", &mut bytes)?;
        assert_eq!(bytes.len(), 524301);
        assert!(bytes.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
        assert_eq!(v.stream(None, |_, _| Ok(true))?.accepted, 2);
    }
    assert!(indexed > 0 && indexed < snapshots.len());
    assert_eq!(position, repo.snapshot());
    let reader = Reader::open(
        Disk::new(&objects)?,
        ReaderKey::from_secret(position.repository, &[71; 32])?,
    )?;
    let granted = reader.browse(snapshots[0].id, &[1], Default::default())?;
    assert_eq!(granted.stream(None, |_, _| Ok(true))?.accepted, 1);
    assert!(matches!(granted.lookup("empty")?, PathLookup::Absent));
    // Copy only the original V3 objects. No cursor, root or auxiliary pages.
    fs::create_dir(&copy)?;
    for shard in fs::read_dir(&objects)? {
        let shard = shard?;
        let dest = copy.join(shard.file_name());
        fs::create_dir(&dest)?;
        for entry in fs::read_dir(shard.path())? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with(['i', 'j']) {
                fs::copy(entry.path(), dest.join(entry.file_name()))?;
            }
        }
    }
    let old = Repository::open_read_only(Disk::new(copy)?, creds)?;
    assert_eq!(old.snapshot(), position);
    assert_eq!(
        old.audit(AuditTarget::Repository, AuditOptions::default())?
            .status,
        AuditStatus::Complete
    );
    for info in snapshots {
        let v = old.browse(info.id, Default::default())?;
        assert!(!v.indexed());
        v.restore_named("shared", std::io::sink())?;
    }
    Ok(())
}
