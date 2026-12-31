use super::*;
use std::{collections::BTreeSet, fs, path::PathBuf};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn every_request_cut_including_eof_with_and_without_eviction() -> Result<()> {
    let path = std::env::temp_dir()
        .canonicalize()?
        .join(format!("audit-{}", bin2hex(&random_id())));
    fs::create_dir(&path)?;
    let dir = Temp(path);
    let objects = dir.0.join("objects");
    fs::create_dir(&objects)?;
    let credentials = Credentials::Key(&[45; 32]);
    let mut writer = Repository::init(Disk::new(&objects)?, credentials)?;
    let bytes: Vec<u8> = (0..10)
        .flat_map(|i| std::iter::repeat_n(i, 1 << 20))
        .collect();
    let id = writer.add(&bytes[..], b"")?;
    drop(writer);
    let target = AuditTarget::File(id);
    let opts = AuditOptions::default();
    let repo = Repository::open_read_only(Disk::new(&objects)?, credentials)?;
    let direct = repo.audit(target, opts)?;
    assert_eq!(direct.status, AuditStatus::Complete);
    let mut boundaries = BTreeSet::from([0]);
    let mut offset = 0;
    while offset < bytes.len() as u64 {
        let block = repo.audit(
            AuditTarget::FileBlock {
                version: id,
                offset,
            },
            opts,
        )?;
        assert!(block.logical_bytes > 0);
        offset += block.logical_bytes;
        boundaries.insert(offset);
    }
    assert!(boundaries.len() >= 4);
    let pass = |path: &Path, requests, evict| -> Result<_> {
        let repo = Repository::open_read_only(Disk::new(&objects)?, credentials)?;
        let mut r = AuditReport::new(repo.snapshot(), repo.store.location()?, target, opts);
        let log = Log::open(&repo, path, &mut r)?;
        let seed = log.seed;
        let src = Source::new(
            &repo.store,
            Some(log),
            AuditBudget {
                requests,
                ..Default::default()
            },
        );
        src.state()?.evict = evict;
        let view = repo.on_store(src)?;
        let result = run(&view, &view.store, &mut r, seed);
        r.logical_complete = result.is_ok();
        r.finish(&view.store, result)?;
        Ok(r)
    };
    for evict in [false, true] {
        let probe = dir.0.join(format!("probe-{evict}"));
        fs::create_dir(&probe)?;
        let full = pass(&probe, u64::MAX, evict)?;
        let total = full.traffic.gets + full.traffic.ranges;
        let mut seen = BTreeSet::new();
        for cut in 0..=total {
            let path = dir.0.join(format!("{evict}-{cut}"));
            fs::create_dir(&path)?;
            let partial = pass(&path, cut, evict)?;
            seen.insert(partial.staged_bytes);
            if cut < total {
                assert_eq!(
                    partial.status,
                    if cut == 0 {
                        AuditStatus::BudgetTooSmall
                    } else {
                        AuditStatus::Paused
                    }
                );
                assert_eq!(partial.versions, 0);
                assert_ne!(partial.originals, OriginalState::Checked);
            }
            let done = pass(&path, u64::MAX, evict)?;
            assert_eq!(done.status, direct.status);
            assert_eq!(done.originals, direct.originals);
            assert_eq!(done.restoration, direct.restoration);
            assert_eq!(
                (done.logical_complete, done.versions, done.logical_bytes),
                (true, 1, bytes.len() as u64)
            );
        }
        assert_eq!(seen, boundaries);

        // A genuine EOF cursor alone must not certify the file.
        let mut report = AuditReport::new(repo.snapshot(), repo.store.location()?, target, opts);
        let log = Log::open(&repo, &probe, &mut report)?;
        assert_eq!(decision::cursor(&log)?.1, offset);
        let m = Manifest::load(
            &repo.store,
            &repo.head.repository,
            id,
            &repo.key_for(&id)?,
            None,
        )?;
        let (part, _) = locate(&repo.store, &repo.head.repository, &m, 0)?;
        let first = pack::Reference::parse(&part)?;
        let name = log.name(&key(
            &pack::name(&first.id),
            Some((first.offset, first.len)),
        ))?;
        let path = probe.join(&name[name.len() - 2..]).join(name);
        let mut raw = fs::read(&path)?;
        raw[0] ^= 1;
        fs::write(&path, raw)?;
        let damaged = repo.audit_pass(target, opts, &probe, AuditBudget::default())?;
        assert!(matches!(damaged.status, AuditStatus::Incomplete(_)));
        assert_eq!(damaged.staged_bytes, offset);
        assert_eq!(damaged.versions, 0);
        assert_ne!(damaged.originals, OriginalState::Checked);
    }
    Ok(())
}
