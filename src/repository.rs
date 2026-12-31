use crate::{
    AnchorStore, Credentials, Id, Owner, ReadStore, Snapshot, WriteStore,
    anchor::Anchor,
    crypto::*,
    invalid, publication,
    record::{array, decode, encode},
    unlock,
};
use std::io::Result;
use zeroize::Zeroizing;

pub(crate) fn commit_name(n: u64) -> String {
    format!("c{n:016x}")
}
pub(crate) fn sequence(key: &str) -> Result<u64> {
    key.strip_prefix('c')
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .filter(|&n| n != 0 && commit_name(n) == key)
        .ok_or_else(|| invalid("invalid publication key"))
}
pub(crate) fn required(store: &(impl ReadStore + ?Sized), name: &str) -> Result<Vec<u8>> {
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

// The journal slot adapter binds both operations to the same immutable
// key and namespace. Unlike other writes, a root advances the visible head.
struct JournalSlot<'a, S> {
    store: &'a S,
    name: &'a str,
}
impl<S: WriteStore> publication::Slot for JournalSlot<'_, S> {
    type Error = std::io::Error;
    fn create(&mut self, bytes: &[u8]) -> Result<()> {
        self.store.create(self.name, bytes)
    }
    fn read(&mut self) -> Result<Vec<u8>> {
        required(self.store, self.name)
    }
    fn invalid(&self, reason: &'static str) -> Self::Error {
        invalid(reason)
    }
}
impl publication::Position for Snapshot {
    fn sequence(&self) -> u64 {
        self.sequence
    }
    fn digest(&self) -> Id {
        self.digest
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
    unlock: &'a [u8],
}
pub(crate) fn signed_root(head: Snapshot, bytes: &[u8]) -> Result<SignedRoot<'_>> {
    if hash(bytes, None)? != head.digest {
        return Err(invalid("unexpected snapshot"));
    }
    let [body, signature] = decode(bytes, 2)?;
    verify(&head.repository, body, signature)?;
    let [aad, cipher] = decode(body, 3)?;
    let [pk, seq, previous, decision, unlock] = decode(aad, 4)?;
    if pk != head.repository || seq != head.sequence.to_be_bytes() {
        return Err(invalid("wrong root"));
    }
    if head.sequence == 1 {
        unlock::validate(unlock)?;
    } else if !unlock.is_empty() {
        return Err(invalid("unexpected unlock record"));
    }
    Ok(SignedRoot {
        aad,
        cipher,
        previous: array(previous)?,
        decision: array(decision)?,
        unlock,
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
    pub(crate) opening: Vec<crate::Incident>,
    pub(crate) store: S,
    pub(crate) owner: ViewKey,
    pub(crate) head: Snapshot,
    pub(crate) state: Plain,
    pub(crate) delivery: Plain,
}
/// A signing handle for one repository. It also exposes the read methods of `Repository`.
pub struct RepositoryWriter<S> {
    pub(crate) view: Repository<S>,
    pub(crate) authority: Owner,
    pub(crate) parity: crate::Parity,
    pub(crate) protection: Option<crate::ProtectionReceipt>,
    pub(crate) navigation: crate::BrowseOptions,
    pub(crate) index_attempt: Option<crate::IndexAttempt>,
    pub(crate) parity_cache: crate::parity::Cache,
    anchor: Option<Anchor>,
    pub(crate) uncertain: bool,
    prepared: bool,
}
impl<S> std::ops::Deref for RepositoryWriter<S> {
    type Target = Repository<S>;
    /// Borrow the writer’s current read-only repository view. O(1), no storage access.
    fn deref(&self) -> &Self::Target {
        &self.view
    }
}
pub(crate) fn probe(store: &impl ReadStore) -> Result<Option<Id>> {
    let Some(raw) = store.get(&commit_name(1))? else {
        return Ok(None);
    };
    Ok(Some(genesis(&raw)?.0.repository))
}
pub(crate) fn genesis(raw: &[u8]) -> Result<(Snapshot, &[u8])> {
    let [body, _] = decode(raw, 2)?;
    let [aad, _] = decode(body, 3)?;
    let [key, _, _, _, _] = decode(aad, 4)?;
    let repository = array(key)?;
    let head = Snapshot::for_root(repository, 1, raw)?;
    let signed = signed_root(head, raw)?;
    if signed.previous != [0; 32] {
        return Err(invalid("invalid genesis"));
    }
    Ok((head, signed.unlock))
}

fn unlock_owner(
    store: &impl ReadStore,
    credentials: Credentials<'_>,
) -> Result<(Owner, Snapshot, Vec<crate::Incident>)> {
    init()?;
    let mut opening = Vec::new();
    let raw = crate::parity::opening_genesis(store, &mut opening)?;
    let (head, record) = genesis(&raw)?;
    Ok((credentials.unlock(head.repository, record)?, head, opening))
}
impl<S: ReadStore> Repository<S> {
    /// Open an exact journal position supplied by a trusted caller.
    /// Checks genesis and the selected root without walking earlier history. O(1) bounded reads
    /// and buffers on intact storage.
    pub fn open_at(store: S, owner: ViewKey, head: Snapshot) -> Result<Self> {
        let mut opening = Vec::new();
        if owner.repository != head.repository
            || genesis(&crate::parity::opening_genesis(&store, &mut opening)?)?
                .0
                .repository
                != head.repository
        {
            return Err(invalid("foreign repository"));
        }
        let (_, root) = crate::parity::open_root(
            &store,
            &owner,
            head.sequence,
            head.sequence,
            Some(head),
            &mut opening,
        )?;
        Ok(Self {
            opening,
            store,
            owner,
            head,
            state: root.indexes.search_state(),
            delivery: root.delivery,
        })
    }
    /// Discover a repository with an owner secret, without preparing writes.
    /// Verifies predecessor links in order. O(names + publications) on a healthy local store, one
    /// root plus listing state. A hidden suffix can go undetected.
    pub fn open_read_only(store: S, credentials: Credentials<'_>) -> Result<Self> {
        let (owner, first, opening) = unlock_owner(&store, credentials)?;
        Self::discover(store, owner.view_key()?, first, first, opening)
    }
    /// Discover using an owner-wide read-only key.
    /// Walks the signed journal without an unlock step. O(names + publications) on a healthy
    /// local store, one root plus listing state.
    pub fn open_view(store: S, owner: ViewKey) -> Result<Self> {
        let mut opening = Vec::new();
        let raw = crate::parity::opening_genesis(&store, &mut opening)?;
        let first = genesis(&raw)?.0;
        Self::discover(store, owner, first, first, opening)
    }
    /// Revalidate a caller-trusted prefix boundary and every successor.
    /// This skips earlier journal reads. Keep the checkpoint outside this store.
    /// Sequential link checks take O(listing + suffix) work and one root plus listing state on
    /// intact storage.
    pub fn open_read_only_since(
        store: S,
        credentials: Credentials<'_>,
        trusted: Snapshot,
    ) -> Result<Self> {
        let (owner, first, opening) = unlock_owner(&store, credentials)?;
        Self::discover(store, owner.view_key()?, first, trusted, opening)
    }
    fn discover(
        store: S,
        owner: ViewKey,
        first: Snapshot,
        trusted: Snapshot,
        mut opening: Vec<crate::Incident>,
    ) -> Result<Self> {
        if first.repository != owner.repository
            || trusted.repository != first.repository
            || trusted.sequence == 0
            || (trusted.sequence == 1 && trusted != first)
        {
            return Err(invalid("foreign repository"));
        }
        let last = crate::parity::last_hint(&store, &owner, store.last_publication()?)?;
        if last < trusted.sequence {
            return Err(invalid("missing publication listing"));
        }
        let mut previous = [0; 32];
        let mut head = first;
        let mut current = None;
        for n in trusted.sequence..=last {
            let (pin, root) =
                crate::parity::open_root(&store, &owner, n, last, None, &mut opening)?;
            head = pin;
            if (n == trusted.sequence && head != trusted)
                || (n > trusted.sequence && root.previous != previous)
            {
                return Err(invalid("discontinuous publication history"));
            }
            previous = head.digest;
            current = Some(root);
        }
        if store.get(&commit_name(head.next_sequence()?))?.is_some() {
            return Err(invalid(
                "incomplete or stale publication listing, reopen repository",
            ));
        }
        let root = current.ok_or_else(|| invalid("empty journal"))?;
        Ok(Self {
            opening,
            store,
            owner,
            head,
            state: root.indexes.search_state(),
            delivery: root.delivery,
        })
    }
    /// Copy the authenticated journal position of this view, including technical commits. O(1),
    /// no I/O.
    pub fn snapshot(&self) -> Snapshot {
        self.head
    }
    /// Borrow the underlying adapter without refreshing the view. O(1), no I/O.
    pub fn storage(&self) -> &S {
        &self.store
    }
}
impl<S: WriteStore> Repository<S> {
    /// Create an independent V3 repository. Never initializes over existing data.
    /// Checks the namespace and publishes signed genesis. O(listed names) checks, one listing
    /// page at a time plus S3 token history. Password mode adds a fixed 64 MiB Argon2id
    /// workspace.
    pub fn init(mut store: S, credentials: Credentials<'_>) -> Result<RepositoryWriter<S>> {
        if probe(&store)?.is_some() || !store.is_empty()? || store.last_publication()? != 0 {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        let (authority, record) = credentials.create()?;
        let owner = authority.view_key()?;
        let head = Snapshot {
            repository: owner.repository,
            sequence: 0,
            digest: [0; 32],
        };
        store.prepare()?;
        let mut writer = RepositoryWriter {
            parity: Default::default(),
            protection: None,
            navigation: Default::default(),
            index_attempt: None,
            parity_cache: Default::default(),
            view: Self {
                opening: Vec::new(),
                store,
                owner,
                head,
                state: Plain::default(),
                delivery: Plain::default(),
            },
            authority,
            anchor: None,
            uncertain: false,
            prepared: true,
        };
        writer.publish_root(Vec::new(), Vec::new(), &record)?;
        Ok(writer)
    }

    /// Discover all visible publications without a local checkpoint or anchor.
    /// The first mutation enables write probes, never this read-only discovery.
    /// Follows the signed chain and loads the parity policy. O(names + publications) on a healthy
    /// local store plus a catalog scan at worst. Keeps one root and listing state.
    pub fn open(store: S, credentials: Credentials<'_>) -> Result<RepositoryWriter<S>> {
        let (authority, first, opening) = unlock_owner(&store, credentials)?;
        Self::writer_since(store, authority, first, first, opening)
    }
    /// Open using a previously accepted journal pin as a trusted lower bound.
    /// Checks the linked suffix and loads the saved policy. O(listing + suffix) plus a possible
    /// catalog scan, one root plus listing state.
    pub fn open_since(
        store: S,
        credentials: Credentials<'_>,
        trusted: Snapshot,
    ) -> Result<RepositoryWriter<S>> {
        let (authority, first, opening) = unlock_owner(&store, credentials)?;
        Self::writer_since(store, authority, first, trusted, opening)
    }
    fn writer_since(
        store: S,
        authority: Owner,
        first: Snapshot,
        trusted: Snapshot,
        opening: Vec<crate::Incident>,
    ) -> Result<RepositoryWriter<S>> {
        let view = Self::discover(store, authority.view_key()?, first, trusted, opening)?;
        Ok(RepositoryWriter {
            parity: view.saved_parity()?,
            protection: None,
            navigation: Default::default(),
            index_attempt: None,
            parity_cache: Default::default(),
            view,
            authority,
            anchor: None,
            uncertain: false,
            prepared: false,
        })
    }
}
fn load(store: &impl ReadStore, owner: &ViewKey, head: Snapshot) -> Result<(Plain, Plain)> {
    let raw = required(store, &commit_name(head.sequence))?;
    let root = private_root(owner, head, &raw)?;
    Ok((root.indexes.search_state(), root.delivery))
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Only used after a full, verified copy into an empty location.
    pub(crate) fn from_copy(view: Repository<S>, authority: Owner) -> Result<Self> {
        if view.head.repository != authority.identity()? {
            return Err(invalid("unexpected copy identity"));
        }
        Ok(Self {
            parity: view.saved_parity()?,
            view,
            authority,
            protection: None,
            navigation: Default::default(),
            index_attempt: None,
            parity_cache: Default::default(),
            anchor: None,
            uncertain: false,
            prepared: true,
        })
    }
    /// Derive a repository-wide read key without exporting signing authority. O(1) fixed-size key
    /// derivation.
    pub fn view_key(&self) -> Result<ViewKey> {
        self.authority.view_key()
    }
    /// Low-level opt-in anchored publisher. Prefer Repository::init.
    /// Bind the initial publication to an exclusive anchor. O(1) bounded records plus store
    /// preparation, emptiness checks and anchor I/O.
    pub fn create(store: S, authority: Owner, anchor: impl AnchorStore + 'static) -> Result<Self> {
        Self::start(store, authority, anchor, true)
    }
    /// Reconcile a locked anchor and its pending root. Reject unexpected successors. O(1) bounded
    /// records plus adapter preparation and any saved policy scan.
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
            parity: Default::default(),
            protection: None,
            navigation: Default::default(),
            index_attempt: None,
            parity_cache: Default::default(),
            view: Repository {
                opening: Vec::new(),
                store,
                owner,
                head,
                state,
                delivery,
            },
            authority,
            anchor: Some(anchor),
            uncertain: false,
            prepared: true,
        };
        if !pending.is_empty() {
            writer.finish(&pending)?;
        }
        if writer.head.sequence == 0 {
            writer.commit(vec![])?;
        }
        writer.parity = writer.saved_parity()?;
        Ok(writer)
    }
    pub(crate) fn ready(&mut self) -> Result<()> {
        if !self.view.opening.is_empty() {
            return Err(invalid(
                "recover the damaged journal to a fresh store before writing",
            ));
        }
        if self.uncertain {
            return Err(invalid("reopen to reconcile uncertain publication"));
        }
        if self.head.sequence != 0 {
            if let Some(anchor) = &mut self.anchor {
                let Some((head, pending)) = anchor.load()? else {
                    return Err(invalid("missing anchor"));
                };
                if head != self.view.head || !pending.is_empty() {
                    return Err(invalid("stale publisher"));
                }
            } else if self
                .store
                .get(&commit_name(self.head.next_sequence()?))?
                .is_some()
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "publication conflict, reopen repository",
                ));
            }
            load(&self.store, &self.owner, self.head)?;
            if !self.prepared {
                self.store
                    .confirm_existing(&commit_name(self.head.sequence))?;
                self.view.store.prepare()?;
                self.prepared = true;
            }
        }
        Ok(())
    }
    pub(crate) fn commit(&mut self, bytes: Vec<u8>) -> Result<Snapshot> {
        self.commit_with(bytes, vec![])
    }
    pub(crate) fn commit_with(&mut self, bytes: Vec<u8>, delivery: Vec<u8>) -> Result<Snapshot> {
        self.publish_root(
            bytes,
            delivery,
            if self.head.sequence == 0 {
                unlock::KEY
            } else {
                &[]
            },
        )
    }
    fn publish_root(
        &mut self,
        bytes: Vec<u8>,
        delivery: Vec<u8>,
        record: &[u8],
    ) -> Result<Snapshot> {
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
                record,
            ],
        );
        let payload = seal(
            &*self.owner.derive(b"ROOTKEY1")?,
            &aad,
            &Zeroizing::new(encode(14, &[&state, &delivery])),
        )?;
        let raw = self.authority.sign(&encode(3, &[&aad, &payload]))?;
        self.uncertain = true;
        if let Some(anchor) = &mut self.anchor {
            anchor.save(self.view.head, &raw)?;
        }
        self.finish(&raw)?;

        Ok(self.head)
    }
    fn finish(&mut self, raw: &[u8]) -> Result<()> {
        let sequence = self.head.next_sequence()?;
        let head = Snapshot::for_root(self.head.repository, sequence, raw)?;
        let root = private_root(&self.owner, head, raw)?;
        let name = commit_name(sequence);
        if let Some(anchor) = &mut self.anchor {
            // The optional anchor can resume an already installed pending root.
            if root.previous != self.view.head.digest {
                return Err(invalid("divergent publication"));
            }
            ensure(&self.view.store, &name, raw)?;
            anchor.save(head, &[])?;
            self.view.head = head;
            self.uncertain = false;
        } else {
            publication::install(
                &mut JournalSlot {
                    store: &self.view.store,
                    name: &name,
                },
                &mut self.uncertain,
                &mut self.view.head,
                head,
                root.previous,
                raw,
            )?;
        }
        self.view.state = root.indexes.search_state();
        self.view.delivery = root.delivery;
        Ok(())
    }
}
impl<S: ReadStore> Repository<S> {
    // Preserve the authenticated view when changing only its read adapter.
    pub(crate) fn on_store<T: ReadStore>(&self, store: T) -> Result<Repository<T>> {
        Ok(Repository {
            store,
            head: self.head,
            state: self.state.clone(),
            delivery: self.delivery.clone(),
            opening: self.opening.clone(),
            owner: ViewKey::from_secret(self.head.repository, self.owner.secret())?,
        })
    }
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
            let name = commit_name(current.sequence);
            let raw = required(&self.store, &name)?;
            let root = private_root(&self.owner, current, &raw).or_else(|e| {
                let raw = self.store.repair_object(crate::audit::Repair, &name, e)?;
                private_root(&self.owner, current, &raw)
            })?;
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
                    &[
                        &owner.identity()?,
                        &1u64.to_be_bytes(),
                        &[0; 32],
                        &[0; 32],
                        unlock::KEY,
                    ],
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
