mod common;
use common::Memory;
use std::io::{self, Result};
use steady_backup::{access::*, store::*, *};

#[test]
fn offline_scope() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let id = repo.snapshot().repository;
    let key = ReaderKey::generate(id)?;
    let saved = *key.secret();
    let public = Recipient::from_bytes(&key.recipient()?.to_bytes())?;
    let a = repo.add(&b"shared"[..], b"chosen")?;
    let b = repo.add(&b"shared"[..], b"classified")?;
    let c = repo.add(&b"other private content"[..], b"hidden")?;
    let receipt = repo.grant(&public, &[a])?;
    receipt.delivery?;
    assert_eq!(receipt.ordinal, 1);
    assert!(repo.grant(&public, &[c, c]).is_err());
    drop(repo);
    drop(key);
    let r = Reader::open(mem.clone(), ReaderKey::from_secret(id, &saved)?)?;
    r.require_through(1)?;
    assert!(r.require_through(2).is_err());
    assert_eq!(r.versions(1)?, Some(vec![a]));
    assert_eq!(r.versions(2)?, None);
    let mut out = Vec::new();
    assert_eq!(r.restore(1, a, &mut out)?.metadata, b"chosen");
    assert_eq!(out, b"shared");
    for other in [b, c] {
        assert!(r.restore(1, other, io::sink()).is_err())
    }
    assert!(
        Reader::open(mem.clone(), ReaderKey::generate(id)?)?
            .versions(1)?
            .is_none()
    );
    let mut map = mem.0.lock().unwrap();
    assert!(
        map.values()
            .all(|v| !v.windows(10).any(|s| s == b"classified"))
    );
    let entry = map.iter_mut().find(|(k, _)| k.starts_with('g')).unwrap().1;
    *entry.last_mut().unwrap() ^= 1;
    drop(map);
    assert!(r.versions(1).is_err());
    Ok(())
}
#[test]
fn delegation_and_revocation() -> Result<()> {
    let mem = Memory::default();
    let owner = Owner::generate()?;
    let secret = *owner.secret();
    let mut repo = RepositoryWriter::create(mem.clone(), owner, common::TestAnchor::default())?;
    let id = repo.snapshot().repository;
    let a = repo.add(&b"data"[..], b"")?;
    let b = repo.add(&b"data"[..], b"")?;
    let alice = ReaderKey::generate(id)?;
    let bob = ReaderKey::generate(id)?;
    let pa = alice.recipient()?;
    let pb = bob.recipient()?;
    repo.grant(&pa, &[a, b])?.delivery?;
    assert!(
        repo.accept(&alice.request(repo.snapshot(), &pb, &[a])?)
            .is_err()
    );
    repo.grant_delegable(&pa, &[a])?.delivery?;
    assert!(
        repo.accept(&alice.request(repo.snapshot(), &pa, &[a])?)
            .is_err()
    );
    assert!(
        repo.accept(&alice.request(repo.snapshot(), &pb, &[a, b])?)
            .is_err()
    );
    let request = alice.request(repo.snapshot(), &pb, &[a])?;
    let mut bad = request.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(repo.accept(&bad).is_err());
    let receipt = repo.accept(&request)?;
    receipt.delivery?;
    assert_eq!(receipt.ordinal, 1);
    assert!(repo.accept(&request).is_err());
    assert!(
        repo.accept(&bob.request(repo.snapshot(), &pa, &[a])?)
            .is_err()
    );
    let stale = Repository::open_at(
        mem.clone(),
        Owner::from_secret(&secret)?.view_key()?,
        repo.snapshot(),
    )?;
    let pending = alice.request(repo.snapshot(), &pb, &[a])?;
    repo.revoke(&pa)?;
    assert_ne!(stale.snapshot(), repo.snapshot());
    assert!(repo.accept(&pending).is_err());
    assert!(
        repo.accept(&alice.request(repo.snapshot(), &pb, &[a])?)
            .is_err()
    );
    assert!(repo.grant(&pa, &[a]).is_err());
    let r = Reader::open(mem.clone(), bob)?;
    assert_eq!(r.versions(2)?, None);
    assert!(r.restore(1, b, io::sink()).is_err());
    Reader::open(mem, alice)?.restore(1, b, io::sink())?;
    Ok(())
}

#[test]
fn delivery_after_decision_only() -> Result<()> {
    use std::sync::atomic::{AtomicU8, Ordering::*};
    struct Gate(Memory, AtomicU8);
    impl WriteStore for Gate {
        fn is_empty(&self) -> Result<bool> {
            self.0.is_empty()
        }
        fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
            if key.as_bytes()[0] == self.1.load(Relaxed) {
                return Err(io::Error::other("power cut"));
            }
            self.0.create(key, bytes)
        }
    }
    impl ReadStore for Gate {
        fn location(&self) -> Result<Id> {
            self.0.location()
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            self.0.get(key)
        }
    }
    let mem = Memory::default();
    let owner = Owner::generate()?;
    let secret = *owner.secret();
    let anchor = common::TestAnchor::default();
    let mut r =
        RepositoryWriter::create(Gate(mem.clone(), AtomicU8::new(0)), owner, anchor.clone())?;
    let id = r.add(&b"private"[..], b"hidden")?;
    let before = r.snapshot();
    let reader = ReaderKey::generate(before.repository)?;
    let to = reader.recipient()?;
    let viewer = Reader::open(mem.clone(), reader)?;
    r.storage().1.store(b'c', Relaxed);
    assert!(r.grant(&to, &[id]).is_err());
    assert_eq!(viewer.versions(1)?, None);
    assert_eq!(r.snapshot(), before);
    drop(r);
    let mut r = RepositoryWriter::open(
        Gate(mem.clone(), AtomicU8::new(b'g')),
        Owner::from_secret(&secret)?,
        anchor.clone(),
    )?;
    assert!(r.deliver_pending().is_err());
    assert_eq!(viewer.versions(1)?, None);
    let pin = r.snapshot();
    assert_eq!(pin.sequence, before.sequence + 1);
    drop(r);
    let mut r = RepositoryWriter::open(mem, Owner::from_secret(&secret)?, anchor)?;
    assert_eq!(r.snapshot(), pin);
    r.revoke(&to)?;
    r.add(&b"later"[..], b"")?;
    r.deliver_pending()?;
    r.deliver_pending()?;
    assert!(r.grant(&to, &[id]).is_err());
    assert_eq!(viewer.versions(1)?, Some(vec![id]));
    assert_eq!(viewer.versions(2)?, None);
    Ok(())
}
#[test]
fn verify_all_batches_and_history() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let v = repo.add(&b"data"[..], &[])?;
    for _ in 0..4 {
        repo.add(&b"data"[..], b"")?;
    }
    repo.grant(&key.recipient()?, &[v])?.delivery?;
    let mut seen = Vec::new();
    assert_eq!(
        repo.verify_all(2, |n| {
            seen.push(n);
            Ok(())
        })?
        .versions(),
        5
    );
    assert_eq!(seen, [2, 4, 5]);
    assert!(
        repo.verify_all(2, |_| Err(io::Error::other("stop")))
            .is_err()
    );
    let mut map = mem.0.lock().unwrap();
    let k = map.keys().find(|k| k.starts_with('g')).unwrap().clone();
    map.remove(&k);
    drop(map);
    assert!(repo.verify().is_err());
    repo.deliver_pending()?;
    assert_eq!(repo.verify()?, 5);
    mem.0.lock().unwrap().remove("c0000000000000002");
    assert!(repo.verify().is_err());
    Ok(())
}
