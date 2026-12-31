//! Idempotent publication for a rewindable source. Checkpoints never grant access.
use crate::{
    crypto::*,
    index::Tree,
    pack::{Pack, WIDTH},
    record::{array, decode, encode},
    repository::publish,
    *,
};
use libsodium_rs::{crypto_generichash::State, utils::bin2hex};
use std::io::{Read, Seek};
use zeroize::Zeroizing;
pub(crate) const OPS: usize = 3;
const GROUP: usize = 16;
pub(crate) struct Progress {
    identity: Id,
    key: Key,
    locator: Key,
    group: u64,
    prior: Option<Plain>,
    refs: Plain,
    attempt: u64,
}
impl Progress {
    fn start<S: WriteStore>(repo: &Repository<S>, attempt: u64, identity: Id) -> Result<Self> {
        let mut p = Self {
            identity,
            key: repo.owner.derive(b"PROGRESS")?,
            locator: repo.owner.derive(b"OPNAMES1")?,
            group: 0,
            prior: None,
            refs: Zeroizing::new(Vec::new()),
            attempt,
        };
        p.load(&repo.store)?;
        Ok(p)
    }
    fn name(&self, aad: &[u8]) -> Result<String> {
        Ok(format!(
            "r{}",
            bin2hex(&hash(aad, Some(self.locator.as_ref()))?)
        ))
    }
    fn aad(&self) -> Vec<u8> {
        encode(
            29,
            &[
                &self.identity,
                &self.attempt.to_be_bytes(),
                &self.group.to_be_bytes(),
            ],
        )
    }
    fn load(&mut self, store: &impl WriteStore) -> Result<()> {
        let aad = self.aad();
        self.prior = store
            .get(&self.name(&aad)?)?
            .map(|b| open(&self.key, &aad, &b))
            .transpose()?;
        if self.prior.as_ref().is_some_and(|p| {
            p.is_empty() || p.len() > GROUP * WIDTH || !p.len().is_multiple_of(WIDTH)
        }) {
            return Err(invalid("invalid progress record"));
        }
        Ok(())
    }
    pub fn candidate(&self) -> Result<Option<Plain>> {
        let off = self.refs.len();
        self.prior
            .as_ref()
            .map(|p| {
                p.get(off..off + WIDTH)
                    .map(|v| Zeroizing::new(v.to_vec()))
                    .ok_or_else(|| invalid("source grew"))
            })
            .transpose()
    }
    pub fn push(&mut self, store: &impl WriteStore, pack: &mut Pack, r: &[u8]) -> Result<()> {
        self.refs.extend_from_slice(r);
        if self.refs.len() == GROUP * WIDTH {
            self.finish(store, pack)?;
            self.group = self
                .group
                .checked_add(1)
                .ok_or_else(|| invalid("progress overflow"))?;
            self.refs = Zeroizing::new(Vec::new());
            self.load(store)?;
        }
        Ok(())
    }
    pub fn finish(&mut self, store: &impl WriteStore, pack: &mut Pack) -> Result<()> {
        if let Some(prior) = &self.prior {
            if self.refs.len() != prior.len() {
                return Err(invalid("source shrank"));
            }
        } else if !self.refs.is_empty() {
            pack.flush(store)?;
            let aad = self.aad();
            publish(
                store,
                &self.name(&aad)?,
                &seal(&self.key, &aad, &self.refs)?,
            )?;
        }
        Ok(())
    }
}
fn fingerprint(input: &mut (impl Read + Seek)) -> Result<(Id, u64)> {
    input.rewind()?;
    let result = fingerprint_stream(input)?;
    input.rewind()?;
    Ok(result)
}
pub(crate) fn fingerprint_stream(input: &mut dyn Read) -> Result<(Id, u64)> {
    fingerprint_buffered(input, &mut Zeroizing::new(vec![0; 65536]))
}

pub(crate) fn fingerprint_buffered(input: &mut dyn Read, data: &mut [u8]) -> Result<(Id, u64)> {
    if data.is_empty() {
        return Err(invalid("empty fingerprint buffer"));
    }
    let mut state = State::new(None, 32).map_err(failure)?;
    let mut len = 0u64;
    loop {
        let n = input.read(data)?;
        if n == 0 {
            break;
        }
        len = len
            .checked_add(n as u64)
            .ok_or_else(|| invalid("source too large"))?;
        state.update(&data[..n]);
    }
    Ok((array(&state.finalize())?, len))
}
impl<S: WriteStore> RepositoryWriter<S> {
    pub(crate) fn lookup(&self, id: &Id) -> Result<Option<(Id, Id)>> {
        let Some(row) = Tree::new(self, OPS)?.get(&self.store, id)? else {
            return Ok(None);
        };
        let [identity, v] = decode(&row, 30)?;
        Ok(Some((array(identity)?, array(v)?)))
    }
    /// Check a completed operation at this snapshot without needing its source.
    /// Look up a single-file outcome and fully verify any hit into a sink. O(bytes) decoding on a
    /// hit plus index lookups, bounded block buffers.
    pub fn completed(&self, id: Id) -> Result<Option<Id>> {
        if let Some((_, v)) = self.lookup(&id)? {
            self.restore(v, io::sink())?;
            return Ok(Some(v));
        }
        Ok(None)
    }
}
/// Persist before starting a retryable mutation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OperationId(pub Id);
impl OperationId {
    /// Draw a fresh 32-byte retry ID in O(1). Store it before submitting the operation.
    pub fn generate() -> Result<Self> {
        init()?;
        Ok(Self(random_id()))
    }
}
impl From<Id> for OperationId {
    /// Wrap the supplied bytes unchanged in O(1). Uniqueness is the caller’s responsibility.
    fn from(id: Id) -> Self {
        Self(id)
    }
}
/// A stream with a trusted length, digest and metadata for a retryable batch.
pub struct Source<'a> {
    pub input: &'a mut dyn Read,
    pub size: u64,
    pub digest: Digest,
    pub metadata: &'a [u8],
}
pub(crate) struct Intent {
    pub id: Id,
    pub identity: Id,
}
impl Intent {
    fn outcome(&self, value: &Id) -> Plain {
        Zeroizing::new(encode(30, &[&self.identity, value]))
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    pub(crate) fn begin_file(
        &mut self,
        id: OperationId,
        digest: &Id,
        len: u64,
        metadata: &[u8],
        mode: Compression,
    ) -> Result<(Intent, Option<Id>)> {
        let params = Zeroizing::new(encode(
            34,
            &[
                digest,
                &len.to_be_bytes(),
                metadata,
                &mode.level().to_be_bytes(),
            ],
        ));
        self.begin(id, 1, &params)
    }
    pub(crate) fn begin(
        &mut self,
        operation: OperationId,
        domain: u8,
        params: &[u8],
    ) -> Result<(Intent, Option<Id>)> {
        let (op, prior) = self.inspect(operation, domain, params)?;
        if prior.is_none() {
            self.reserve(&op)?;
        }
        Ok((op, prior))
    }
    /// Read-only replay lookup must precede checks that can expire after commitment.
    pub(crate) fn inspect(
        &mut self,
        operation: OperationId,
        domain: u8,
        params: &[u8],
    ) -> Result<(Intent, Option<Id>)> {
        self.ready()?;
        let id = operation.0;
        let identity = hash(
            &Zeroizing::new(encode(31, &[&self.head.repository, &id, &[domain], params])),
            Some(self.owner.derive(b"IDENTITY")?.as_ref()),
        )?;
        let intent = Intent { id, identity };
        use crate::publication::{Replay, classify};
        match classify(self.lookup(&id)?, identity) {
            Replay::New => Ok((intent, None)),
            Replay::Existing(value) => Ok((intent, Some(value))),
            Replay::Conflict => Err(invalid("operation id reused")),
        }
    }
    pub(crate) fn reserve(&self, op: &Intent) -> Result<()> {
        let identity = op.identity;
        let aad = encode(28, &[&self.head.repository, &op.id]);
        let name = format!(
            "r{}",
            bin2hex(&hash(&aad, Some(self.owner.derive(b"OPNAMES1")?.as_ref()))?)
        );
        let key = self.owner.derive(b"PROGRESS")?;
        if let Some(record) = self.store.get(&name)? {
            if open(&key, &aad, &record)?.as_slice() != identity {
                return Err(invalid("operation id reused"));
            }
        } else {
            publish(&self.store, &name, &seal(&key, &aad, &identity)?)?;
        }
        Ok(())
    }
    pub(crate) fn commit_operation(
        &mut self,
        mut roots: crate::index::Roots,
        op: &Intent,
        value: Id,
        delivery: Vec<u8>,
    ) -> Result<Snapshot> {
        let mut ops = roots.take_tree(&self.owner, OPS)?;
        ops.insert(&self.store, op.id, op.outcome(&value))?;
        ops.flush(&self.store)?;
        roots.0[OPS] = ops.root;
        self.commit_with(roots.bytes(), delivery)
    }
    /// One atomic group. Each source has independently supplied bounds and a digest.
    /// Use the same intent and input order after a lost response.
    /// Hash the intent and verify stored versions on replay. O(bytes) plus index work, bounded
    /// block buffers and O(inputs) result IDs.
    pub fn batch_once(
        &mut self,
        operation: OperationId,
        inputs: &mut [Source<'_>],
        mode: Compression,
    ) -> Result<Vec<Id>> {
        mode.validate()?;
        if inputs.is_empty() {
            return Err(invalid("empty operation"));
        }
        let mut state = State::new(None, 32).map_err(failure)?;
        state.update(&mode.level().to_be_bytes());
        for item in inputs.iter() {
            if item.metadata.len() > file::MAX_METADATA {
                return Err(invalid("metadata limit"));
            }
            state.update(&Zeroizing::new(encode(
                33,
                &[&item.size.to_be_bytes(), &item.digest.0, item.metadata],
            )));
        }
        let (op, prior) = self.begin(operation, 2, &state.finalize())?;
        let item_key = |n: usize| hash(&(n as u64).to_be_bytes(), Some(&op.identity));
        if let Some(count) = prior {
            if count != hash(&(inputs.len() as u64).to_be_bytes(), None)? {
                return Err(invalid("wrong result count"));
            }
            return (0..inputs.len())
                .map(|n| {
                    let (intent, v) = self
                        .lookup(&item_key(n)?)?
                        .ok_or_else(|| invalid("missing result"))?;
                    if intent != op.identity {
                        return Err(invalid("foreign result"));
                    }
                    self.restore(v, io::sink())?;
                    Ok(v)
                })
                .collect();
        }
        let mut batch = Batch::new(self, mode)?;
        let mut versions = Vec::with_capacity(inputs.len());
        let mut ops = Tree::new(self, OPS)?;
        for (n, item) in inputs.iter_mut().enumerate() {
            let v = batch.add_checked(&mut *item.input, item.metadata, item.size, item.digest)?;
            versions.push(v);
            ops.insert(&self.store, item_key(n)?, op.outcome(&v))?;
        }
        let mut roots = batch.finish()?;
        let count = hash(&(inputs.len() as u64).to_be_bytes(), None)?;
        ops.insert(&self.store, op.id, op.outcome(&count))?;
        ops.flush(&self.store)?;
        roots.0[OPS] = ops.root;
        self.commit(roots.bytes())?;
        Ok(versions)
    }
    /// Fingerprint a seekable input and reuse checked staging from attempt zero. O(bytes) passes
    /// plus index work with bounded buffers. A changed intent fails.
    pub fn resume(
        &mut self,
        id: impl Into<OperationId>,
        input: impl Read + Seek,
        metadata: &[u8],
        compression: Compression,
    ) -> Result<Id> {
        self.resume_attempt(id.into(), 0, input, metadata, compression)
    }
    /// A fresh attempt ignores prior staging while retaining the same operation binding.
    /// Fingerprint before reusing verified blocks. O(bytes) passes plus index work, bounded block
    /// and staging buffers.
    pub fn resume_attempt(
        &mut self,
        id: OperationId,
        attempt: u64,
        mut input: impl Read + Seek,
        metadata: &[u8],
        compression: Compression,
    ) -> Result<Id> {
        compression.validate()?;
        if metadata.len() > file::MAX_METADATA {
            return Err(invalid("metadata limit"));
        }
        let (digest, len) = fingerprint(&mut input)?;
        let (op, prior) = self.begin_file(id, &digest, len, metadata, compression)?;
        if let Some(v) = prior {
            self.restore(v, io::sink())?;
            return Ok(v);
        }
        let mut batch = Batch::new(self, compression)?;
        batch.progress = Some(Progress::start(self, attempt, op.identity)?);
        let v = batch.add_checked(input, metadata, len, Digest(digest))?;
        self.commit_operation(batch.finish()?, &op, v, vec![])?;
        Ok(v)
    }
}
