//! Faults at the store boundary of the first publication.
#[allow(dead_code)]
mod common;
use common::Memory;
use std::io::{ErrorKind, Result};
use steady_backup::{access::*, store::*, *};

const FIRST: &str = "c0000000000000001";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    Probe,
    Empty,
    Listing,
    Prepare,
    Create,
    Lost,
    Denied,
    Missing,
    Short,
    Changed,
    FalseAck,
}
struct Interrupted(Memory, Fault);
impl ReadStore for Interrupted {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn last_publication(&self) -> Result<u64> {
        if self.1 == Fault::Listing {
            return Err(ErrorKind::TimedOut.into());
        }
        self.0.last_publication()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        assert_eq!(name, FIRST);
        if self.1 == Fault::Probe {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let Some(mut bytes) = self.0.get(name)? else {
            return Ok(None);
        };
        match self.1 {
            Fault::Denied => return Err(ErrorKind::PermissionDenied.into()),
            Fault::Missing => return Ok(None),
            Fault::Short => {
                bytes.pop();
            }
            Fault::Changed => bytes[0] ^= 1,
            _ => {}
        }
        Ok(Some(bytes))
    }
}
impl WriteStore for Interrupted {
    fn is_empty(&self) -> Result<bool> {
        if self.1 == Fault::Empty {
            return Err(ErrorKind::TimedOut.into());
        }
        self.0.is_empty()
    }
    fn prepare(&mut self) -> Result<()> {
        if self.1 == Fault::Prepare {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }
    fn create(&self, name: &str, bytes: &[u8]) -> Result<()> {
        assert_eq!(name, FIRST);
        match self.1 {
            Fault::Create => return Err(ErrorKind::Interrupted.into()),
            Fault::FalseAck => return Ok(()),
            _ => self.0.create(name, bytes)?,
        }
        if self.1 == Fault::Lost {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }
}
#[test]
fn first_publication_requires_exact_readback_and_never_replaces_a_winner() -> Result<()> {
    use Fault::*;
    for fault in [
        Probe, Empty, Listing, Prepare, Create, FalseAck, Lost, Denied, Missing, Short, Changed,
    ] {
        let owner = Owner::generate()?;
        let store = Memory::default();
        assert!(
            Repository::init(Interrupted(store.clone(), fault), &owner).is_err(),
            "{fault:?}"
        );
        if matches!(fault, Probe | Empty | Listing | Prepare | Create | FalseAck) {
            assert!(store.is_empty()?);
            Repository::init(store.clone(), &owner)?;
        }
        let bytes = store.get(FIRST)?.unwrap();
        let other = Owner::generate()?;
        assert!(Repository::open(store.clone(), &other).is_err());
        for key in [&owner, &other] {
            assert!(Repository::init(store.clone(), key).is_err());
        }
        let repo = Repository::open(store.clone(), &owner)?;
        assert_eq!(repo.snapshot().repository, owner.identity()?);
        assert_eq!(repo.snapshot().sequence, 1);
        assert!(repo.snapshots()?.is_empty());
        assert_eq!(store.get(FIRST)?.unwrap(), bytes);
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }
    Ok(())
}
#[test]
fn even_an_empty_shard_blocks_init() -> Result<()> {
    let owner = Owner::generate()?;
    let path = std::env::temp_dir().join(format!("steady-shard-{:x?}", owner.identity()?));
    std::fs::create_dir(&path)?;
    std::fs::create_dir(path.join("01"))?;
    assert!(Repository::init(Disk::new(&path)?, &owner).is_err());
    std::fs::remove_dir(path.join("01"))?;
    std::fs::remove_dir(path)
}

#[test]
fn foreign_tags_are_rejected_even_with_matching_keys() -> Result<()> {
    let owner = Owner::generate()?;
    let source = Memory::default();
    Repository::init(source.clone(), &owner)?;
    let mut bytes = source.get(FIRST)?.unwrap();
    // The outer tag is outside the signed body. Keep that body and its
    // signature valid so only the format check can reject the record.
    assert_eq!(&bytes[..3], &[0x84, 5, 2]);
    for tag in 0..=23 {
        if tag == 5 {
            continue;
        }
        bytes[1] = tag;
        let store = Memory::default();
        store.create(FIRST, &bytes)?;
        let reader = ReaderKey::generate(owner.identity()?)?;
        assert!(Repository::open(store.clone(), &owner).is_err());
        assert!(Repository::init(store.clone(), &owner).is_err());
        assert!(Reader::open(store.clone(), reader).is_err());
        assert_eq!(store.get(FIRST)?.unwrap(), bytes);
        assert_eq!(store.0.lock().unwrap().len(), 1);
    }
    Ok(())
}
