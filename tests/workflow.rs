mod common;
use common::Memory;
use std::io::{self, Result};
use steady_backup::*;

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
    assert!(report.healthy());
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
