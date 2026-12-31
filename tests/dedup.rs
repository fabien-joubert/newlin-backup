mod common;
use common::Memory;
use std::io::{self, Result};
use steady_backup::{access::*, backup::*, *};

#[test]
fn across_versions() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let data = b"shared".repeat(9000);
    let a = repo.add_with(&data[..], b"m1", Compression::Raw)?;
    let (b, s) = repo.batch(Compression::Zstd(3), |tx| {
        let b = tx.add(&data[..], b"other")?;
        Ok((b, tx.stats()))
    })?;
    assert_ne!(a, b);
    assert_eq!((s.new_blocks, s.reused_blocks), (0, 1));
    repo.rebuild_block_index()?;
    assert_eq!(repo.verify()?, 2);
    // Damage only the common segment, leaving both manifests intact.
    let mut map = mem.0.lock().unwrap();
    let pack = map
        .iter_mut()
        .find(|(k, v)| k.starts_with('p') && v.len() > data.len())
        .unwrap()
        .1;
    pack[0] ^= 1;
    drop(map);
    let old = repo.snapshot();
    assert!(repo.add(&data[..], b"").is_err());
    assert_eq!(repo.snapshot(), old);
    for id in [a, b] {
        assert!(repo.restore(id, io::sink()).is_err())
    }
    Ok(())
}

#[test]
fn split_pages_and_reopen() -> Result<()> {
    let store = Memory::default();
    let key = Owner::generate()?;
    let secret = *key.secret();
    let mut r = RepositoryWriter::create(store.clone(), key, common::TestAnchor::default())?;
    let mut ids = Vec::new();
    for _ in 0..2 {
        r.batch(Compression::Raw, |tx| {
            for n in 0..1200u64 {
                ids.push(tx.add(n.to_be_bytes().as_slice(), b"")?)
            }
            Ok(())
        })?;
    }
    let fresh = Repository::open_at(
        store,
        Owner::from_secret(&secret)?.view_key()?,
        r.snapshot(),
    )?;
    ids.sort();
    let mut got = Vec::new();
    fresh.versions(Some(ids[997]), |id| {
        got.push(id);
        Ok(true)
    })?;
    assert_eq!(got, ids[998..]);
    assert_eq!(fresh.verify()?, 2400);
    Ok(())
}

#[test]
fn shifted_content() -> Result<()> {
    let mut repo = RepositoryWriter::create(
        Memory::default(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let mut bytes = vec![0; 20 * 1024 * 1024];
    libsodium_rs::random::fill_bytes(&mut bytes);
    repo.add_with(&bytes[..], b"", Compression::Raw)?;
    bytes.insert(0, 0);
    repo.batch(Compression::Raw, |tx| {
        tx.add(&bytes[..], b"")?;
        assert!(tx.stats().reused_blocks > 0);
        Ok(())
    })
}
