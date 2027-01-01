//! Run one step of the disposable cross-release fixture in scripts/check-v3.sh.
//! The library under test is always unmodified. All secrets are synthetic.
use super::*;
use std::{env, fs, io::Result};

// Hide exactly one pack in a read-only view. No fixture gets modified.
struct Missing(Disk, String);
impl ReadStore for Missing {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.0.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.0.last_protection()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        if key == self.1 {
            Ok(None)
        } else {
            self.0.get(key)
        }
    }
}

pub(super) fn credentials() -> Credentials<'static> {
    match env::var("STEADY_FIXTURE_SECRET").as_deref() {
        Ok("key") => Credentials::Key(&[47; 32]),
        Ok("password") => Credentials::Password(b"synthetic-only"),
        _ => panic!("missing fixture credential mode"),
    }
}

#[test]
#[ignore = "one step of the alternating release check"]
fn append_and_check() -> Result<()> {
    let path = super::exchange::fixture();
    let step: usize = env::var("STEADY_FIXTURE_STEP").unwrap().parse().unwrap();
    let levels = [
        Parity::Five,
        Parity::Twenty,
        Parity::Off,
        Parity::Ten,
        Parity::Fifteen,
    ];
    let creds = credentials();
    let objects = path.join("objects");
    if step == 0 {
        fs::create_dir_all(&objects)?;
    }
    let disk = Disk::new(&objects)?;
    let mut repo = if step == 0 {
        Repository::init(disk, creds)?
    } else {
        Repository::open(disk, creds)?
    };
    let snapshots = repo.snapshots()?;
    assert_eq!(snapshots.len(), step);
    if step > 0 {
        assert_eq!(repo.parity(), levels[step - 1]);
        assert_eq!(repo.snapshot().to_bytes(), fs::read(path.join("position"))?);
    }
    let data: Vec<u8> = (0..524_301).map(|i| (i % 251) as u8).collect();
    let key = ReaderKey::from_secret(repo.snapshot().repository, &[71; 32])?;
    for (i, snap) in snapshots.iter().enumerate() {
        assert_eq!(snap.requested_parity, levels[i]);
        let entries = repo.entries(snap.id)?;
        assert_eq!(entries.len(), 2);
        let mut bytes = Vec::new();
        let info = repo.restore((snap.id, "shared"), &mut bytes)?;
        assert_eq!(
            info.version.as_slice(),
            fs::read(path.join(format!("version-{i}")))?
        );
        assert_eq!(info.metadata, [0, i as u8, 255]);
        assert_eq!(bytes, data);
        let mut empty = Vec::new();
        repo.restore((snap.id, "empty"), &mut empty)?;
        assert!(empty.is_empty());
    }
    if step > 0 {
        let reader = Reader::open(
            Disk::new(&objects)?,
            ReaderKey::from_secret(repo.snapshot().repository, key.secret())?,
        )?;
        let entries = repo.entries(snapshots[0].id)?;
        let mut out = Vec::new();
        reader.restore(1, entries[0].version, &mut out)?;
        assert_eq!(out, data);
        assert!(
            reader
                .restore(1, entries[1].version, std::io::sink())
                .is_err()
        );
    }
    repo.verify_all(16, |_| Ok(()))?;
    if step == levels.len() {
        let missing = fs::read_to_string(path.join("first-pack"))?;
        let damaged = Missing(Disk::new(&objects)?, missing);
        let view = Repository::open_read_only(damaged, creds)?;
        let mut out = Vec::new();
        let (_, report) = view
            .restore_reported((snapshots[0].id, "shared"), &mut out, None)
            .map_err(|e| e.cause)?;
        assert_eq!(out, data);
        assert!(
            report
                .incidents
                .iter()
                .any(|i| i.resolution == Resolution::Reconstructed)
        );
        return Ok(());
    }
    repo.configure_parity(levels[step])?;
    let mut input = data.as_slice();
    let mut shared = Stream::new("shared", &mut input);
    let meta = [0, step as u8, 255];
    shared.metadata = &meta;
    let snapshot =
        repo.backup_streams(&mut [shared, Stream::new("empty", &mut std::io::empty())])?;
    let version = repo.entries(snapshot.id)?[0].version;
    fs::write(path.join(format!("version-{step}")), version)?;
    if step == 0 {
        let mut packs = Vec::new();
        for shard in fs::read_dir(&objects)? {
            for item in fs::read_dir(shard?.path())? {
                let name = item?.file_name().to_string_lossy().into_owned();
                if name.starts_with('p') {
                    packs.push(name);
                }
            }
        }
        assert_eq!(packs.len(), 1);
        fs::write(path.join("first-pack"), &packs[0])?;
        repo.grant_once(OperationId::generate()?, &key.recipient()?, &[version])?
            .delivery?;
        repo.revoke(&key.recipient()?)?;
        repo.protect(levels[0])?;
    } else {
        assert!(repo.grant(&key.recipient()?, &[version]).is_err());
    }
    fs::write(path.join("position"), repo.snapshot().to_bytes())
}
