mod common;
use common::Memory;
use std::io::{self, Result};
use steady_backup::{access::*, backup::*, store::*, *};

struct Fault(Memory, u8);
impl WriteStore for Fault {
    fn is_empty(&self) -> Result<bool> {
        self.0.is_empty()
    }
    fn create(&self, k: &str, b: &[u8]) -> Result<()> {
        if self.1 == b'g' && k.starts_with('g') {
            return Err(io::Error::other("delivery unavailable"));
        }
        self.0.create(k, b)?;
        if self.1 == b'c' && k.starts_with('c') {
            return Err(io::Error::other("ack lost"));
        }
        Ok(())
    }
}
impl ReadStore for Fault {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn get(&self, k: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(k)
    }
}

#[test]
fn genesis_lost_ack() -> Result<()> {
    let mem = Memory::default();
    let owner = Owner::generate()?;
    let seed = *owner.secret();
    let anchor = common::TestAnchor::default();
    assert!(RepositoryWriter::create(Fault(mem.clone(), b'c'), owner, anchor.clone()).is_err());
    assert_eq!(mem.0.lock().unwrap().len(), 1);
    let writer = RepositoryWriter::create(mem, Owner::from_secret(&seed)?, anchor)?;
    assert_eq!(writer.snapshot().sequence, 1);
    Ok(())
}

#[test]
fn delivery_outage_and_revocation() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        Fault(mem.clone(), b'g'),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let v = repo.add(&b"data"[..], b"")?;
    let reader = ReaderKey::generate(repo.snapshot().repository)?;
    let key = reader.recipient()?;
    let op = OperationId::generate()?;
    let receipt = repo.grant_once(op, &key, &[v])?;
    assert!(receipt.delivery.is_err());
    let committed = repo.snapshot();
    assert_eq!(committed.sequence, 3);
    let revoke = OperationId::generate()?;
    let revoked = repo.revoke_once(revoke, &key)?;
    assert_eq!(repo.revoke_once(revoke, &key)?, revoked);
    assert!(repo.grant(&key, &[v]).is_err());
    assert_eq!(repo.grant_once(op, &key, &[v])?.snapshot, committed);
    repo.add(&b"more"[..], b"")?;
    assert_eq!(repo.snapshot().sequence, 5);
    assert!(repo.deliver_pending().is_err());
    Ok(())
}

enum GrantCall {
    Direct,
    Delegable,
    Accept,
}

fn delivery_failure(call: GrantCall) -> Result<()> {
    let mem = Memory::default();
    let anchor = common::TestAnchor::default();
    let owner = Owner::generate()?;
    let secret = *owner.secret();
    let mut repo = RepositoryWriter::create(mem.clone(), owner, anchor.clone())?;
    let v = repo.add(&b"data"[..], b"")?;
    let recipient = ReaderKey::generate(repo.snapshot().repository)?;
    let to = recipient.recipient()?;
    let viewer = Reader::open(mem.clone(), recipient)?;
    let delegate = ReaderKey::generate(repo.snapshot().repository)?;
    if matches!(call, GrantCall::Accept) {
        repo.grant_delegable_once(OperationId::generate()?, &delegate.recipient()?, &[v])?
            .delivery?;
    }
    let before = repo.snapshot();
    drop(repo);
    let mut repo = RepositoryWriter::open(
        Fault(mem.clone(), b'g'),
        Owner::from_secret(&secret)?,
        anchor.clone(),
    )?;
    let result = match call {
        GrantCall::Direct => repo.grant(&to, &[v]),
        GrantCall::Delegable => repo.grant_delegable(&to, &[v]),
        GrantCall::Accept => repo.accept(&delegate.request(before, &to, &[v])?),
    };
    let committed = repo.snapshot();
    assert_eq!(committed.sequence, before.sequence + 1);
    assert_eq!(viewer.versions(1)?, None);
    drop(repo);

    // A later revocation cannot undo a decision already in the signed journal.
    let mut repo = RepositoryWriter::open(mem, Owner::from_secret(&secret)?, anchor)?;
    assert_eq!(repo.snapshot(), committed);
    let revoked = repo.revoke(&to)?;
    repo.deliver_pending()?;
    repo.deliver_pending()?;
    assert_eq!(repo.snapshot(), revoked);
    assert_eq!(viewer.versions(1)?, Some(vec![v]));
    assert_eq!(viewer.versions(2)?, None);
    let receipt = result?;
    assert_eq!(receipt.ordinal, 1);
    assert_eq!(receipt.snapshot, committed);
    assert_eq!(receipt.delivery.unwrap_err().kind(), io::ErrorKind::Other);
    Ok(())
}

#[test]
fn grant_delivery_failure() -> Result<()> {
    delivery_failure(GrantCall::Direct)
}

#[test]
fn grant_delegable_delivery_failure() -> Result<()> {
    delivery_failure(GrantCall::Delegable)
}

#[test]
fn accept_delivery_failure() -> Result<()> {
    delivery_failure(GrantCall::Accept)
}

#[test]
fn missing_payload_at_grant() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let v = repo.add(&b"payload"[..], b"")?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    mem.0.lock().unwrap().retain(|n, _| !n.starts_with('p'));
    assert!(repo.grant(&key.recipient()?, &[v]).is_err());
    assert!(repo.verify().is_err());
    Ok(())
}

#[test]
fn individual_publication_cost() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    for n in 0u64..1024 {
        let mut data = [0; 1024];
        data[..8].copy_from_slice(&n.to_le_bytes());
        repo.add_with(&data[..], b"", Compression::Raw)?;
    }
    let stored = mem.0.lock().unwrap().values().map(Vec::len).sum::<usize>();
    println!("stored={stored}");
    assert!(stored <= 4 * 1024 * 1024);
    assert_eq!(repo.verify()?, 1024);
    Ok(())
}

#[test]
fn receipt_checks_whole_packs_freshly() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    for _ in 0..3 {
        repo.add(&b"data"[..], b"")?;
    }
    let receipt = repo.verify_all(1, |_| Ok(()))?;
    assert_eq!(receipt.snapshot(), repo.snapshot());
    assert_eq!(receipt.location(), mem.location()?);
    assert_eq!(
        (
            receipt.versions(),
            receipt.blocks(),
            receipt.logical_bytes(),
            receipt.packs()
        ),
        (3, 1, 12, 3)
    );
    assert!(
        repo.verify_all(1, |_| Err(io::Error::other("cancel")))
            .is_err()
    );
    mem.0
        .lock()
        .unwrap()
        .iter_mut()
        .find(|(k, _)| k.starts_with('p'))
        .unwrap()
        .1
        .push(0);
    assert!(repo.verify_all(1, |_| Ok(())).is_err());
    Ok(())
}

#[test]
fn silently_dropped_anchor_fails_before_publication() -> Result<()> {
    struct Dropped;
    impl AnchorStore for Dropped {
        fn load(&mut self) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn save(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
    }
    let mem = Memory::default();
    assert!(RepositoryWriter::create(mem.clone(), Owner::generate()?, Dropped).is_err());
    assert!(mem.is_empty()?);
    Ok(())
}
#[test]
fn checkpoint_loss_and_authenticated_replay() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    for _ in 0..8 {
        repo.add(&b"data"[..], b"")?;
    }
    let mut map = mem.0.lock().unwrap();
    let page = map
        .iter()
        .filter(|(k, _)| k.starts_with('o'))
        .max_by_key(|(_, v)| v.len())
        .unwrap()
        .0
        .clone();
    map.remove(&page);
    drop(map);
    assert!(repo.verify().is_err());
    repo.rebuild_indexes()?;
    assert_eq!(repo.verify()?, 8);
    assert!(!mem.0.lock().unwrap().contains_key(&page));
    Ok(())
}
