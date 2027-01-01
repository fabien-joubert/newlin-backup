// Standalone integration test injected only into a disposable archive of each release.
// The harness supplies "extern crate ... as implementation;" for that release.
use implementation::{backup::*, parity::Parity, *};
use std::{env, fs, io::Result, path::PathBuf};

#[test]
fn historical_snapshot() -> Result<()> {
    let dir = PathBuf::from(env::var_os("V5_EXPERIMENT").unwrap());
    let action = env::var("V5_ACTION").unwrap();
    let key = dir.join("test-key");
    if action == "create" {
        assert_eq!(env!("CARGO_PKG_VERSION"), "0.8.0");
        let owner = Owner::generate()?;
        fs::write(key, owner.secret())?;
        let mut writer = Repository::init(Disk::new(dir.join("original"))?, &owner)?;
        writer.set_parity(Parity::Ten);
        let snap = writer.backup_tree(&dir.join("input"))?;
        assert_eq!(
            writer.last_protection().unwrap().request.backup,
            Some(snap.id)
        );
        fs::write(dir.join("a.id"), snap.id.0)?;
        return Ok(());
    }

    assert_eq!(env!("CARGO_PKG_VERSION"), "0.8.1");
    let owner = Owner::from_secret(&fs::read(key)?.try_into().unwrap())?;
    if action == "access" {
        use implementation::access::{Reader, ReaderKey};
        let open = || Disk::new(dir.join("probe"));
        let mut repo = Repository::open(open()?, &owner)?;
        let first = repo.snapshots()?[0].id;
        let version = repo.entries(first)?[0].version;
        let actor = ReaderKey::from_secret(owner.identity()?, &[31; 32])?;
        let target = ReaderKey::from_secret(owner.identity()?, &[32; 32])?;
        let a = actor.recipient()?;
        let b = target.recipient()?;
        repo.configure_parity(Parity::Off)?;
        repo.resume(
            OperationId([1; 32]),
            std::io::Cursor::new(b"one"),
            b"m",
            Compression::Raw,
        )?;
        repo.batch_once(
            OperationId([2; 32]),
            &mut [Source {
                input: &mut &b"two"[..],
                size: 3,
                digest: Digest::of(b"two")?,
                metadata: b"n",
            }],
            Compression::Zstd(-1),
        )?;
        repo.grant_delegable_once(OperationId([3; 32]), &a, &[version])?
            .delivery?;
        let request = actor.request(repo.snapshot(), &b, &[version])?;
        fs::write(dir.join("request"), &request)?;
        repo.accept_once(OperationId([5; 32]), &request)?.delivery?;
        repo.revoke_once(OperationId([4; 32]), &a)?;
        let reader = Reader::open(open()?, target)?;
        let mut data = Vec::new();
        reader.restore(1, version, &mut data)?;
        assert_eq!(data, b"abc");
        reader
            .browse(first, &[1], Default::default())?
            .stream(None, |_, pos| {
                fs::write(dir.join("scope"), pos.cursor()?)?;
                Ok(true)
            })?;
        repo.verify_all(16, |_| Ok(()))?;
        return Ok(());
    }
    if action == "kem" {
        // The Python binding lacks X-Wing. Only the primitive runs here,
        // with synthetic inputs supplied by the interoperability probe.
        use libsodium_rs::crypto_kem::xwing;
        for n in [31, 32] {
            let bytes = fs::read(dir.join(format!("kem-{n}")))?;
            let key = xwing::KeyPair::from_seed(&bytes[..32]).unwrap();
            let ct = xwing::Ciphertext::from_bytes(&bytes[32..]).unwrap();
            let secret = xwing::decapsulate(&ct, &key.secret_key).unwrap();
            fs::write(dir.join(format!("pk-{n}")), key.public_key.as_bytes())?;
            fs::write(dir.join(format!("ss-{n}")), secret.as_bytes())?;
        }
        return Ok(());
    }
    if action == "probe" {
        let source = Disk::new(dir.join("probe"))?;
        let mut repo = RepositoryWriter::open(
            Disk::new(dir.join("probe"))?,
            owner,
            store::FileAnchor::new(dir.join("anchor")),
        )?;
        let (recovered, _) = recovery::recover_resumable(
            &[&source],
            Disk::new(dir.join("recovered"))?,
            repo.view_key()?,
            repo.snapshot(),
            recovery::RecoveryMode::FullHistory,
            &mut store::FileAnchor::new(dir.join("ticket")),
        )?;
        recovered.verify_all(16, |_| Ok(()))?;
        let snapshots = repo.snapshots()?;
        assert_eq!(snapshots.len(), 1);
        let first = snapshots[0];
        repo.verify_all(16, |_| Ok(()))?;
        assert!(repo.check().unwrap().healthy());
        let retry = parity::ProtectionRequest::from_bytes(&fs::read(dir.join("retry"))?)?;
        assert_eq!(repo.resume_protection(retry)?.cost.added_bytes, 0);
        {
            let view = repo.browse(first.id, Default::default())?;
            assert!(view.indexed());
            let cursor = fs::read(dir.join("cursor"))?;
            let mut names = Vec::new();
            view.stream(Some(&cursor), |entry, _| {
                names.push(entry.name.clone());
                Ok(true)
            })?;
            assert_eq!(names, ["z"]);
        }
        let replay = repo.backup_once(
            OperationId([77; 32]),
            BackupSource::Streams(&mut [
                Stream::new("z", &mut &b"abc"[..]),
                Stream::new("a", &mut &b"abc"[..]),
            ]),
        )?;
        assert_eq!(first, replay);
        assert_eq!(repo.snapshot().sequence, 2);
        repo.backup_streams(&mut [Stream::new("later", &mut &b"def"[..])])?;
        assert_eq!(repo.snapshot().sequence, 3);
        repo.verify_all(16, |_| Ok(()))?;
        return Ok(());
    }
    let original = action == "read-original";
    let store = Disk::new(dir.join(if original { "original" } else { "copy" }))?;
    if action == "append" {
        let mut writer = Repository::open(store, &owner)?;
        let snap = writer.backup_tree(&dir.join("input"))?;
        assert_eq!(
            writer.last_protection().unwrap().request.backup,
            Some(snap.id)
        );
        fs::write(dir.join("b.id"), snap.id.0)?;
        return Ok(());
    }

    assert!(original || action == "read-copy");
    let reader = Repository::open_read_only(store, &owner)?;
    let snaps = reader.snapshots()?;
    assert_eq!(snaps.len(), if original { 1 } else { 2 });
    for (snap, label) in snaps.iter().zip(["a", "b"]) {
        assert_eq!(
            snap.id.0.as_slice(),
            fs::read(dir.join(format!("{label}.id")))?
        );
        reader.restore(snap.id, &dir.join(format!("{action}-{label}")))?;
    }
    reader.verify_all(16, |_| Ok(()))?;
    Ok(())
}
