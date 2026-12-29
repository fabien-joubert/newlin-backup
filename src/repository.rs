use crate::{
    AnchorStore, Id, Owner, ReadStore, Snapshot, WriteStore,
    anchor::Anchor,
    crypto::*,
    invalid,
    record::{array, decode, encode},
};
use std::io::Result;
use zeroize::Zeroizing;

pub(crate) fn commit_name(n: u64) -> String {
    format!("c{n:016x}")
}
pub(crate) fn required(store: &impl ReadStore, name: &str) -> Result<Vec<u8>> {
    store
        .get(name)?
        .filter(|b| b.len() <= crate::MAX_OBJECT)
        .ok_or_else(|| invalid("missing or oversized immutable object"))
}
pub(crate) fn publish(store: &impl WriteStore, name: &str, bytes: &[u8]) -> Result<()> {
    store.create(name, bytes)?;
    if required(store, name)? != bytes {
        return Err(invalid("publication readback mismatch"));
    }
    Ok(())
}

/// Retry a reserved object only when its entire representation is identical.
pub(crate) fn ensure(store: &impl WriteStore, name: &str, bytes: &[u8]) -> Result<()> {
    match store.get(name)? {
        None => publish(store, name, bytes),
        Some(existing) if existing == bytes => store.confirm_existing(name),
        _ => Err(invalid("conflicting immutable object")),
    }
}

impl Snapshot {
    pub(crate) fn for_root(repository: Id, sequence: u64, raw: &[u8]) -> Result<Self> {
        Ok(Self {
            repository,
            sequence,
            digest: hash(raw, None)?,
        })
    }
}
pub(crate) struct SignedRoot<'a> {
    aad: &'a [u8],
    cipher: &'a [u8],
    previous: Id,
    pub decision: Id,
}
pub(crate) fn signed_root(head: Snapshot, bytes: &[u8]) -> Result<SignedRoot<'_>> {
    if hash(bytes, None)? != head.digest {
        return Err(invalid("unexpected snapshot"));
    }
    let [body, signature] = decode(bytes, 2)?;
    verify(&head.repository, body, signature)?;
    let [aad, cipher] = decode(body, 3)?;
    let [pk, seq, previous, decision] = decode(aad, 4)?;
    if pk != head.repository || seq != head.sequence.to_be_bytes() {
        return Err(invalid("wrong root"));
    }
    Ok(SignedRoot {
        aad,
        cipher,
        previous: array(previous)?,
        decision: array(decision)?,
    })
}
pub(crate) struct Root {
    pub previous: Id,
    pub indexes: crate::index::Roots,
    pub delivery: Plain,
}
pub(crate) fn private_root(owner: &ViewKey, head: Snapshot, raw: &[u8]) -> Result<Root> {
    let signed = signed_root(head, raw)?;
    if head.sequence == 0 || (head.sequence == 1 && signed.previous != [0; 32]) {
        return Err(invalid("invalid history origin"));
    }
    let plain = open(&*owner.derive(b"ROOTKEY1")?, signed.aad, signed.cipher)?;
    let [state, delivery] = decode(&plain, 14)?;
    let indexes = crate::index::Roots::parse(state)?;
    if signed.decision != hash(delivery, None)? {
        return Err(invalid("invalid grant commitment"));
    }
    Ok(Root {
        previous: signed.previous,
        indexes,
        delivery: Zeroizing::new(delivery.to_vec()),
    })
}
/// An authenticated, immutable owner view. No signing material is retained.
pub struct Repository<S> {
    pub(crate) store: S,
    pub(crate) owner: ViewKey,
    pub(crate) head: Snapshot,
    pub(crate) state: Plain,
    pub(crate) delivery: Plain,
}
pub struct RepositoryWriter<S> {
    pub(crate) view: Repository<S>,
    authority: Owner,
    anchor: Anchor,
    uncertain: bool,
}
impl<S> std::ops::Deref for RepositoryWriter<S> {
    type Target = Repository<S>;
    fn deref(&self) -> &Self::Target {
        &self.view
    }
}
pub(crate) fn probe(store: &impl ReadStore) -> Result<Option<Id>> {
    let Some(raw) = store.get(&commit_name(1))? else {
        return Ok(None);
    };
    let [body, _] = decode(&raw, 2)?;
    let [aad, _] = decode(body, 3)?;
    let [key, _, _, _] = decode(aad, 4)?;
    let repository = array(key)?;
    let signed = signed_root(Snapshot::for_root(repository, 1, &raw)?, &raw)?;
    if signed.previous != [0; 32] {
        return Err(invalid("invalid genesis"));
    }
    Ok(Some(repository))
}
impl<S: ReadStore> Repository<S> {
    pub fn open(store: S, owner: ViewKey, head: Snapshot) -> Result<Self> {
        if owner.repository != head.repository || probe(&store)? != Some(head.repository) {
            return Err(invalid("foreign repository"));
        }
        let (state, delivery) = load(&store, &owner, head)?;
        Ok(Self {
            store,
            owner,
            head,
            state,
            delivery,
        })
    }
    pub fn snapshot(&self) -> Snapshot {
        self.head
    }
    pub fn storage(&self) -> &S {
        &self.store
    }
}
fn load(store: &impl ReadStore, owner: &ViewKey, head: Snapshot) -> Result<(Plain, Plain)> {
    let raw = required(store, &commit_name(head.sequence))?;
    let root = private_root(owner, head, &raw)?;
    Ok((root.indexes.search_state(), root.delivery))
}
impl<S: WriteStore> RepositoryWriter<S> {
    pub fn create(store: S, authority: Owner, anchor: impl AnchorStore + 'static) -> Result<Self> {
        Self::start(store, authority, anchor, true)
    }
    pub fn open(store: S, authority: Owner, anchor: impl AnchorStore + 'static) -> Result<Self> {
        Self::start(store, authority, anchor, false)
    }
    fn start(
        mut store: S,
        authority: Owner,
        sink: impl AnchorStore + 'static,
        create: bool,
    ) -> Result<Self> {
        let owner = authority.view_key()?;
        let genesis = probe(&store)?;
        if genesis.is_some_and(|id| id != owner.repository) {
            return Err(invalid("foreign repository"));
        }
        if genesis.is_none() && !store.is_empty()? {
            return Err(invalid("incomplete or occupied namespace"));
        }
        let mut anchor = Anchor::new(sink, &authority, store.location()?)?;
        let saved = anchor.load()?;
        let initial = Snapshot {
            repository: owner.repository,
            sequence: 0,
            digest: [0; 32],
        };
        let (head, pending) = match saved {
            Some((head, pending))
                if create && (head.sequence > 1 || (head.sequence == 1 && !pending.is_empty())) =>
            {
                return Err(std::io::ErrorKind::AlreadyExists.into());
            }
            Some(pair) => pair,
            None if create && genesis.is_none() => (initial, vec![]),
            None => return Err(invalid("missing publication authority")),
        };
        if head.repository != owner.repository
            || (head.sequence > 0 && genesis.is_none())
            || (head.sequence == 0 && pending.is_empty() && genesis.is_some())
        {
            return Err(invalid("inconsistent anchor"));
        }
        let (state, delivery) = if head.sequence > 0 {
            load(&store, &owner, head)?
        } else {
            (Plain::default(), Plain::default())
        };
        let next = head.next_sequence()?;
        if let Some(existing) = store.get(&commit_name(next))?
            && (pending.is_empty() || existing != pending)
        {
            return Err(invalid("untrusted successor"));
        }
        store.prepare()?;
        let mut writer = Self {
            view: Repository {
                store,
                owner,
                head,
                state,
                delivery,
            },
            authority,
            anchor,
            uncertain: false,
        };
        if !pending.is_empty() {
            writer.finish(&pending)?;
        }
        if writer.head.sequence == 0 {
            writer.commit(vec![])?;
        }
        Ok(writer)
    }
    pub(crate) fn ready(&mut self) -> Result<()> {
        if self.uncertain {
            return Err(invalid("reopen to reconcile uncertain publication"));
        }
        if self.head.sequence != 0 {
            let Some((head, pending)) = self.anchor.load()? else {
                return Err(invalid("missing anchor"));
            };
            if head != self.head || !pending.is_empty() {
                return Err(invalid("stale publisher"));
            }
            load(&self.store, &self.owner, head)?;
        }
        Ok(())
    }
    pub(crate) fn commit(&mut self, bytes: Vec<u8>) -> Result<Snapshot> {
        self.commit_with(bytes, vec![])
    }
    pub(crate) fn commit_with(&mut self, bytes: Vec<u8>, delivery: Vec<u8>) -> Result<Snapshot> {
        self.ready()?;

        let state = Zeroizing::new(bytes);
        let delivery = Zeroizing::new(delivery);
        let seq = self.head.next_sequence()?;
        let aad = encode(
            4,
            &[
                &self.head.repository,
                &seq.to_be_bytes(),
                &self.head.digest,
                &hash(&delivery, None)?,
            ],
        );
        let payload = seal(
            &*self.owner.derive(b"ROOTKEY1")?,
            &aad,
            &Zeroizing::new(encode(14, &[&state, &delivery])),
        )?;
        let raw = self.authority.sign(&encode(3, &[&aad, &payload]))?;
        self.uncertain = true;
        self.anchor.save(self.view.head, &raw)?;
        self.finish(&raw)?;

        Ok(self.head)
    }
    fn finish(&mut self, raw: &[u8]) -> Result<()> {
        let sequence = self.head.next_sequence()?;
        let head = Snapshot::for_root(self.head.repository, sequence, raw)?;
        let root = private_root(&self.owner, head, raw)?;
        if root.previous != self.head.digest {
            return Err(invalid("divergent publication"));
        }
        let name = commit_name(sequence);
        ensure(&self.store, &name, raw)?;
        self.anchor.save(head, &[])?;
        self.view.head = head;
        self.view.state = root.indexes.search_state();
        self.view.delivery = root.delivery;
        self.uncertain = false;
        Ok(())
    }
}
impl<S: ReadStore> Repository<S> {
    pub(crate) fn publication_at(&self, sequence: u64) -> Result<Option<(Snapshot, Plain)>> {
        let mut found = None;
        self.history_from(self.head, |head, root| {
            if head.sequence == sequence {
                found = Some((head, root.delivery));
            }
            Ok(found.is_none())
        })?;
        Ok(found)
    }
    pub(crate) fn history_from(
        &self,
        mut current: Snapshot,
        mut visit: impl FnMut(Snapshot, Root) -> Result<bool>,
    ) -> Result<()> {
        while current.sequence > 0 {
            let raw = required(&self.store, &commit_name(current.sequence))?;
            let root = private_root(&self.owner, current, &raw)?;
            let previous = root.previous;
            if !visit(current, root)? {
                break;
            }
            current.sequence -= 1;
            current.digest = previous;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_is_pinned() -> Result<()> {
        let owner = Owner::generate()?;
        let bytes = owner.sign(&encode(
            3,
            &[
                &encode(
                    4,
                    &[&owner.identity()?, &1u64.to_be_bytes(), &[0; 32], &[0; 32]],
                ),
                b"test",
            ],
        ))?;
        let mut s = Snapshot {
            repository: owner.identity()?,
            sequence: 1,
            digest: hash(&bytes, None)?,
        };
        assert!(signed_root(s, &bytes).is_ok());
        s.repository = Owner::generate()?.identity()?;
        assert!(signed_root(s, &bytes).is_err());
        s.repository = owner.identity()?;
        let mut broken = bytes;
        *broken.last_mut().unwrap() ^= 1;
        s.digest = hash(&broken, None)?;
        assert!(signed_root(s, &broken).is_err());
        Ok(())
    }
}
