//! Repository owner keys, read-only views, reader grants and revocation.
//!
//! ## Access and reads
//!
//! Authenticate each public `Recipient` outside the store. A normal grant allows reading up to 1,024 selected versions. Only the publisher can make a grant delegable. The delegate signs a request against the exact current snapshot. The publisher checks the signature and active rights for every version. A delegated grant only conveys reading.
//!
//! The publisher must deliver each committed grant even after revocation. Check `GrantReceipt::delivery` separately. If a recipient's first delivery fails, further decisions can commit, but delivery waits for the preceding authenticated envelope. Other recipients can continue. Call `deliver_pending` after an outage or restart. It scans the signed journal and retries affected windows oldest first. Reuse an operation ID only for the same intent.
//!
//! Use `Reader::entries(ordinal)` to obtain the names from just the granted manifests. A reader needs its own high-entropy secret, the authenticated repository identity and a copy containing its grants. Grants are numbered from one. Use `require_through` with an independently retained ordinal to detect a missing prefix. Absence of the next grant cannot prove freshness.
pub use crate::crypto::{Owner, ViewKey};
use crate::{
    crypto::*,
    index::{Roots, Tree},
    record::{array, decode, encode},
    repository::{commit_name, ensure, required, signed_root},
    *,
};
use libsodium_rs::{crypto_kem::xwing as kem, utils::bin2hex};
use std::{collections::BTreeSet, io::Write, path::Path};
use zeroize::Zeroizing;
pub(crate) const RIGHTS: usize = 2;
const LIMIT: usize = 1024;

/// Generate and back up independently from the publisher. The public repository
/// identity must come from a trusted source, never from an untrusted store.
pub struct ReaderKey {
    pub(crate) repo: Id,
    seed: Secret,
}
impl ReaderKey {
    /// Generate an independent random reader seed for a trusted repository ID. O(1) fixed-size
    /// work. Access still needs a grant.
    pub fn generate(repository: Id) -> Result<Self> {
        Ok(Self {
            repo: repository,
            seed: Secret::generate()?,
        })
    }
    /// Recreate the scoped key from a seed and trusted repository ID. O(1) fixed-size copy. No
    /// grants are fetched.
    pub fn from_secret(repository: Id, seed: &Id) -> Result<Self> {
        Ok(Self {
            repo: repository,
            seed: Secret::new(seed)?,
        })
    }
    /// Borrow the private reader seed directly in O(1). Protect all copies of it.
    pub fn secret(&self) -> &Id {
        self.seed.expose()
    }
    fn kem(&self) -> Result<kem::KeyPair> {
        kem::KeyPair::from_seed(self.seed.derive(b"READER01")?.as_ref()).map_err(failure)
    }
    fn signer(&self) -> Result<Owner> {
        Owner::from_secret(&*self.seed.derive(b"DELEGSIG")?)
    }
    /// Derive the public encryption and request-signing keys without exposing either seed. O(1)
    /// fixed-size key work.
    pub fn recipient(&self) -> Result<Recipient> {
        Ok(Recipient {
            repo: self.repo,
            public: self.kem()?.public_key,
            signer: self.signer()?.identity()?,
        })
    }
}
/// Authenticate this public descriptor before granting access.
pub struct Recipient {
    repo: Id,
    public: kem::PublicKey,
    signer: Id,
}
impl Recipient {
    /// Serialize the public keys and repository binding as fixed-size CBOR in O(1). No private
    /// seed is included.
    pub fn to_bytes(&self) -> Vec<u8> {
        encode(20, &[&self.repo, self.public.as_bytes(), &self.signer])
    }
    /// Validate canonical CBOR and key encodings in O(1) for this fixed record. Authenticate the
    /// recipient separately.
    pub fn from_bytes(raw: &[u8]) -> Result<Self> {
        init()?;
        let [repo, k, s] = decode(raw, 20)?;
        Ok(Self {
            repo: array(repo)?,
            public: kem::PublicKey::from_bytes(k).map_err(failure)?,
            signer: array(s)?,
        })
    }
    /// Hash the canonical descriptor to a 32-byte mailbox identity. O(1) fixed-size work, no
    /// storage lookup.
    pub fn identity(&self) -> Result<Id> {
        hash(&self.to_bytes(), None)
    }
}
fn name(id: &Id, n: u64) -> Result<String> {
    Ok(format!(
        "g{}",
        bin2hex(&hash(&encode(21, &[id, &n.to_be_bytes()]), None)?)
    ))
}
pub(crate) fn mailbox(delivery: &[u8]) -> Result<String> {
    let [aad, _, _] = decode(delivery, 23)?;
    let [_, id, n, _] = decode(aad, 22)?;
    name(&array(id)?, u64::from_be_bytes(array(n)?))
}

/// A confirmed journal decision and the outcome of delivering it to the reader.
/// A delivery error does not roll back the decision. Retry delivery with
/// `deliver_pending` instead of issuing a new grant.
#[must_use = "the grant is committed, check receipt.delivery separately"]
#[derive(Debug)]
pub struct GrantReceipt {
    /// One-based position in this recipient's mailbox.
    pub ordinal: u64,
    /// Signed journal position that committed the decision.
    pub snapshot: Snapshot,
    /// Whether delivery was confirmed. A failed confirmation can be retried.
    pub delivery: Result<()>,
}
fn outcome(sequence: u64, n: u64) -> Id {
    let mut row = [0; 32];
    row[..8].copy_from_slice(&sequence.to_be_bytes());
    row[8..16].copy_from_slice(&n.to_be_bytes());
    row
}
fn checked_delivery<'a>(
    store: &impl ReadStore,
    repository: Id,
    rid: Id,
    n: u64,
    bytes: &'a [u8],
) -> Result<([&'a [u8]; 3], Snapshot)> {
    let [aad, ct, cipher] = decode(bytes, 23)?;
    let [repo, id, ordinal, seq] = decode(aad, 22)?;
    if repo != repository || id != rid || ordinal != n.to_be_bytes() {
        return Err(invalid("wrong recipient"));
    }
    let sequence = u64::from_be_bytes(array(seq)?);
    let root = required(store, &commit_name(sequence))?;
    let head = Snapshot::for_root(repository, sequence, &root)?;
    if signed_root(head, &root)?.decision != hash(bytes, None)? {
        return Err(invalid("uncommitted grant"));
    }
    Ok(([aad, ct, cipher], head))
}

impl<S: WriteStore> RepositoryWriter<S> {
    fn deliver(&self, bytes: &[u8]) -> Result<()> {
        let [aad, _, _] = decode(bytes, 23)?;
        let [_, rid, n, _] = decode(aad, 22)?;
        let rid = array(rid)?;
        let n = u64::from_be_bytes(array(n)?);
        if n > 1 {
            let previous = name(&rid, n - 1)?;
            let raw = self.store.get(&previous)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::WouldBlock, "earlier grant pending")
            })?;
            checked_delivery(&self.store, self.head.repository, rid, n - 1, &raw)?;
            self.store.confirm_existing(&previous)?;
        }
        ensure(&self.store, &name(&rid, n)?, bytes)
    }
    /// Remember only authenticated starting pins of affected journal windows.
    /// Replay each window oldest first, including decisions since revoked.
    /// O(publications + delivery bytes) replay work, with one saved pin per affected window of
    /// 128 publications.
    pub fn deliver_pending(&mut self) -> Result<()> {
        self.ready()?;
        const WINDOW: u64 = 128;
        let window = |head: Snapshot| (head.sequence - 1) / WINDOW;
        let mut jobs = Vec::new();
        self.history_from(self.head, |head, root| {
            let bytes = root.delivery.as_slice();
            if !bytes.is_empty() {
                let key = mailbox(bytes)?;
                let confirmed = matches!(self.store.get(&key), Ok(Some(raw)) if raw == bytes)
                    && self.store.confirm_existing(&key).is_ok();
                if !confirmed && jobs.last().is_none_or(|pin| window(*pin) != window(head)) {
                    jobs.push(head);
                }
            }
            Ok(true)
        })?;
        let mut failure = None;
        for start in jobs.into_iter().rev() {
            let mut queue = Vec::new();
            self.history_from(start, |head, root| {
                if !root.delivery.is_empty() {
                    queue.push(root.delivery);
                }
                Ok((head.sequence - 1) % WINDOW != 0)
            })?;
            for bytes in queue.into_iter().rev() {
                if let Err(e) = self.deliver(&bytes) {
                    failure.get_or_insert(e);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
    fn decision(&self, row: Id) -> Result<(Snapshot, Plain, u64)> {
        let seq = u64::from_be_bytes(array(&row[..8])?);
        let ordinal = u64::from_be_bytes(array(&row[8..16])?);
        let (head, bytes) = self
            .publication_at(seq)?
            .ok_or_else(|| invalid("missing decision"))?;
        Ok((head, bytes, ordinal))
    }
    fn retry_grant(&self, row: Id) -> Result<GrantReceipt> {
        let (snapshot, bytes, ordinal) = self.decision(row)?;
        Ok(GrantReceipt {
            snapshot,
            ordinal,
            delivery: self.deliver(&bytes),
        })
    }
    /// Check g distinct versions and publish read access. An Ok receipt confirms the decision
    /// even if delivery failed. Check receipt.delivery separately. Use grant_once with a saved
    /// operation ID for retryable publication. O(g log(g+1) + bytes verified) plus index work,
    /// O(g) capabilities and bounded buffers.
    pub fn grant(&mut self, recipient: &Recipient, versions: &[Id]) -> Result<GrantReceipt> {
        self.grant_once(OperationId::generate()?, recipient, versions)
    }
    /// Bind a read grant to an operation ID and report delivery separately. O(g log(g+1) + bytes
    /// verified) for g versions plus index work, O(g) capabilities. A replay reuses the decision.
    pub fn grant_once(
        &mut self,
        id: OperationId,
        recipient: &Recipient,
        versions: &[Id],
    ) -> Result<GrantReceipt> {
        self.direct(id, recipient, versions, false)
    }
    /// Bind g delegation mandates to an operation ID. O(g log(g+1) + bytes verified) plus index
    /// work and O(g) capabilities. Check the returned delivery result.
    pub fn grant_delegable_once(
        &mut self,
        id: OperationId,
        recipient: &Recipient,
        versions: &[Id],
    ) -> Result<GrantReceipt> {
        self.direct(id, recipient, versions, true)
    }
    fn direct(
        &mut self,
        id: OperationId,
        to: &Recipient,
        versions: &[Id],
        delegable: bool,
    ) -> Result<GrantReceipt> {
        if versions.is_empty() || versions.len() > LIMIT {
            return Err(invalid("invalid grant size"));
        }
        let (op, prior) = self.inspect(
            id,
            3,
            &encode(
                35,
                &[&to.to_bytes(), versions.as_flattened(), &[delegable as u8]],
            ),
        )?;
        if let Some(row) = prior {
            return self.retry_grant(row);
        }
        self.authorize(to, versions, delegable, op)
    }
    fn authorize(
        &mut self,
        recipient: &Recipient,
        versions: &[Id],
        delegable: bool,
        op: resume::Intent,
    ) -> Result<GrantReceipt> {
        if recipient.repo != self.head.repository || versions.is_empty() || versions.len() > LIMIT {
            return Err(invalid("invalid grant"));
        }
        let rid = recipient.identity()?;
        let mut roots = Roots::parse(&self.state)?;
        let mut rights = roots.take_tree(&self.owner, RIGHTS)?;
        self.check_active(&rights, recipient)?;
        let n = match rights.get(&self.store, &rid)? {
            None => 1,
            Some(v) => u64::from_be_bytes(array(&v)?)
                .checked_add(1)
                .ok_or_else(|| invalid("mailbox exhausted"))?,
        };
        let mut selected = BTreeSet::new();
        let mut keys = Zeroizing::new(Vec::new());
        for v in versions {
            if !selected.insert(*v) {
                return Err(invalid("duplicate selection"));
            }
            let cap = self.key_for(v)?;
            file::restore(
                &self.store,
                &self.head.repository,
                *v,
                &cap,
                io::sink(),
                Parallelism::default(),
                |_, _| Ok(()),
            )?;
            if delegable {
                rights.insert(&self.store, mandate(&rid, v)?, Zeroizing::new(vec![1]))?;
            }
            keys.extend_from_slice(&cap);
        }
        let seq = self.head.next_sequence()?;
        let aad = encode(
            22,
            &[
                &self.head.repository,
                &rid,
                &n.to_be_bytes(),
                &seq.to_be_bytes(),
            ],
        );
        let (enc, secret) = kem::encapsulate(&recipient.public).map_err(failure)?;
        let payload = seal(
            secret.as_bytes(),
            &encode(24, &[&aad, enc.as_bytes()]),
            &keys,
        )?;
        let decision = encode(23, &[&aad, enc.as_bytes(), &payload]);
        self.reserve(&op)?;
        rights.insert(&self.store, rid, Zeroizing::new(n.to_be_bytes().to_vec()))?;
        rights.flush(&self.store)?;
        roots.0[RIGHTS] = rights.root;
        // The only copy before commitment is encrypted to the publisher inside
        // the signed root. Release the reader ciphertext after durable readback.
        let snapshot = self.commit_operation(roots, &op, outcome(seq, n), decision)?;
        Ok(GrantReceipt {
            snapshot,
            ordinal: n,
            delivery: self.deliver(&self.delivery),
        })
    }
}

/// Read-only access. No private repository index or publishing key is required.
pub struct Reader<S> {
    pub(crate) store: S,
    pub(crate) key: ReaderKey,
    rid: Id,
}
impl<S: ReadStore> Reader<S> {
    /// Check genesis against the trusted reader identity and derive the mailbox ID. O(1)
    /// fixed-size key work and one bounded read. No grants are fetched yet.
    pub fn open(store: S, key: ReaderKey) -> Result<Self> {
        if crate::repository::probe(&store)? != Some(key.repo) {
            return Err(invalid("foreign repository"));
        }
        Self::for_salvage(store, key)
    }
    pub(crate) fn for_salvage(store: S, key: ReaderKey) -> Result<Self> {
        let rid = key.recipient()?.identity()?;
        Ok(Self { store, key, rid })
    }
    pub(crate) fn envelope(&self, n: u64) -> Result<Option<Plain>> {
        Ok(self.signed_envelope(n)?.map(|(caps, _)| caps))
    }
    pub(crate) fn signed_envelope(&self, n: u64) -> Result<Option<(Plain, Snapshot)>> {
        self.envelope_from(&self.store, n)
    }
    pub(crate) fn envelope_from(
        &self,
        store: &impl ReadStore,
        n: u64,
    ) -> Result<Option<(Plain, Snapshot)>> {
        let Some(bytes) = store.get(&name(&self.rid, n)?)? else {
            return Ok(None);
        };
        let ([aad, ct, cipher], head) =
            checked_delivery(store, self.key.repo, self.rid, n, &bytes)?;
        let ct = kem::Ciphertext::from_bytes(ct).map_err(failure)?;
        let secret = kem::decapsulate(&ct, &self.key.kem()?.secret_key).map_err(failure)?;
        let capabilities = open(
            secret.as_bytes(),
            &encode(24, &[aad, ct.as_bytes()]),
            cipher,
        )?;
        if capabilities.is_empty()
            || !capabilities.len().is_multiple_of(pack::WIDTH)
            || capabilities.len() > LIMIT * pack::WIDTH
        {
            return Err(invalid("invalid grant length"));
        }
        Ok(Some((capabilities, head)))
    }
    /// Check the authenticated prefix promised by an independently saved ordinal.
    /// No listing can prove the absence of a withheld suffix.
    /// Authenticate deliveries in order. O(ordinals + capability bytes) work and one bounded
    /// envelope at a time.
    pub fn require_through(&self, expected: u64) -> Result<()> {
        for ordinal in 1..=expected {
            self.envelope(ordinal)?
                .ok_or_else(|| invalid("missing promised grant"))?;
        }
        Ok(())
    }
    /// Enumerate a single grant. Start at one and stop at the first missing ordinal.
    /// Authenticate and decrypt the envelope before returning IDs. O(g) work and space for g
    /// capabilities. A missing envelope yields None.
    pub fn versions(&self, ordinal: u64) -> Result<Option<Vec<Id>>> {
        self.envelope(ordinal)?
            .map(|v| v.chunks_exact(pack::WIDTH).map(pack::version).collect())
            .transpose()
    }
    pub(crate) fn key_for(&self, ordinal: u64, version: Id) -> Result<Plain> {
        let grant = self
            .envelope(ordinal)?
            .ok_or_else(|| invalid("missing grant"))?;
        for r in grant.chunks_exact(pack::WIDTH) {
            if pack::version(r)? == version {
                return Ok(Zeroizing::new(r.to_vec()));
            }
        }
        Err(invalid("not granted"))
    }
    /// Find the granted capability and verify the full stream on success. O(g + bytes) work for g
    /// capabilities, O(g) space plus block buffers. Discard output on error.
    pub fn restore(&self, ordinal: u64, version: Id, out: impl Write) -> Result<FileInfo> {
        self.restore_granted(version, &self.key_for(ordinal, version)?, out)
    }
    pub(crate) fn restore_granted(
        &self,
        version: Id,
        capability: &[u8],
        out: impl Write,
    ) -> Result<FileInfo> {
        file::restore(
            &self.store,
            &self.key.repo,
            version,
            capability,
            out,
            Parallelism::default(),
            |_, _| Ok(()),
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::NotFound => {
                io::Error::new(
                    error.kind(),
                    "damaged granted data, ask the owner to recover the repository",
                )
            }
            _ => error,
        })
    }
    /// Stage a granted version outside the repository and install exclusively after verification.
    /// O(g + bytes) work for g capabilities, O(g) memory plus block buffers and one staged file.
    pub fn restore_file(
        &self,
        ordinal: u64,
        version: Id,
        path: impl AsRef<Path>,
    ) -> Result<FileInfo> {
        disk::restore_file(&self.store, path.as_ref(), |f| {
            self.restore(ordinal, version, f)
        })
    }
}
fn revocation(to: &Recipient) -> Result<Id> {
    hash(&encode(25, &[&to.repo, to.public.as_bytes()]), None)
}
fn mandate(who: &Id, version: &Id) -> Result<Id> {
    hash(&encode(26, &[who, version]), None)
}
impl ReaderKey {
    /// Sign a one-use, read-only request for submission to the publisher.
    /// Send via a private channel because requests identify versions.
    /// Bind the head, recipient and selection in O(versions) time and space. The publisher must
    /// still verify the mandate.
    pub fn request(&self, head: Snapshot, to: &Recipient, versions: &[Id]) -> Result<Vec<u8>> {
        if self.repo != head.repository
            || to.repo != self.repo
            || versions.is_empty()
            || versions.len() > LIMIT
        {
            return Err(invalid("invalid delegation request"));
        }
        let body = encode(
            27,
            &[
                &head.to_bytes(),
                &self.recipient()?.to_bytes(),
                &to.to_bytes(),
                versions.as_flattened(),
            ],
        );
        self.signer()?.sign(&body)
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    fn check_active(&self, rights: &Tree, to: &Recipient) -> Result<()> {
        if to.repo != self.head.repository || rights.get(&self.store, &revocation(to)?)?.is_some() {
            return Err(invalid("foreign or revoked key"));
        }
        Ok(())
    }
    /// Permanently refuse new grants to or from this encryption key in this repository.
    /// Append a revocation marker. O(1) new records plus index work and merge buffers. Previously
    /// committed access survives.
    pub fn revoke(&mut self, recipient: &Recipient) -> Result<Snapshot> {
        self.revoke_once(OperationId::generate()?, recipient)
    }
    /// Bind a revocation to one operation ID. O(1) new records plus rights and operation index
    /// work with bounded merge buffers. Existing deliveries remain usable.
    pub fn revoke_once(&mut self, id: OperationId, recipient: &Recipient) -> Result<Snapshot> {
        let (op, prior) = self.inspect(id, 4, &recipient.to_bytes())?;
        if let Some(row) = prior {
            return Ok(self.decision(row)?.0);
        }
        let mut roots = Roots::parse(&self.state)?;
        let mut rights = roots.take_tree(&self.owner, RIGHTS)?;
        self.check_active(&rights, recipient)?;
        self.reserve(&op)?;
        rights.insert(&self.store, revocation(recipient)?, Zeroizing::new(vec![1]))?;
        rights.flush(&self.store)?;
        roots.0[RIGHTS] = rights.root;
        let seq = self.head.next_sequence()?;
        self.commit_operation(roots, &op, outcome(seq, 0), vec![])
    }
    /// Explicit opt-in. The recipient can request read access for others only.
    /// An Ok receipt confirms the mandate even if delivery failed. Check receipt.delivery
    /// separately. Use grant_delegable_once with a saved operation ID for retries.
    /// Record mandates alongside g verified versions. O(g log(g+1) + bytes verified) plus index
    /// work and O(g) capabilities. Delegation still requires publisher approval.
    pub fn grant_delegable(&mut self, to: &Recipient, versions: &[Id]) -> Result<GrantReceipt> {
        self.grant_delegable_once(OperationId::generate()?, to, versions)
    }
    /// Authorize exactly one signed request against the current checkpoint.
    /// An Ok receipt confirms the decision even if delivery failed. Check receipt.delivery
    /// separately. Use accept_once with a saved operation ID for retries.
    /// Check each mandate and issue read access only. O(g log(g+1) + bytes verified) for g
    /// versions plus index work, O(g) capabilities.
    pub fn accept(&mut self, request: &[u8]) -> Result<GrantReceipt> {
        self.accept_once(OperationId::generate()?, request)
    }
    /// Bind the signed request to one decision. On retry, return that outcome even if the head
    /// moved. O(g log(g+1) + bytes verified) for g new selections plus index work and O(g)
    /// capabilities.
    pub fn accept_once(&mut self, id: OperationId, request: &[u8]) -> Result<GrantReceipt> {
        if request.len() > 65536 {
            return Err(invalid("oversized request"));
        }
        let (op, prior) = self.inspect(id, 5, request)?;
        if let Some(row) = prior {
            return self.retry_grant(row);
        }
        let [body, sig] = decode(request, 2)?;
        let [pin, sender, target, ids] = decode(body, 27)?;
        if Snapshot::from_bytes(pin)? != self.head
            || ids.is_empty()
            || !ids.len().is_multiple_of(32)
            || ids.len() > LIMIT * 32
        {
            return Err(invalid("invalid or stale request"));
        }
        let actor = Recipient::from_bytes(sender)?;
        verify(&actor.signer, body, sig)?;
        let to = Recipient::from_bytes(target)?;
        if revocation(&actor)? == revocation(&to)? {
            return Err(invalid("self grant"));
        }
        let rights = Tree::new(self, RIGHTS)?;
        self.check_active(&rights, &actor)?;
        let sender = actor.identity()?;
        let mut selected = Vec::new();
        for v in ids.chunks_exact(32) {
            let version = array(v)?;
            if rights
                .get(&self.store, &mandate(&sender, &version)?)?
                .is_none()
            {
                return Err(invalid("missing delegation right"));
            }
            selected.push(version);
        }
        self.authorize(&to, &selected, false, op)
    }
}
