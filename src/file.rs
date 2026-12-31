use crate::{
    crypto::*,
    record::{array, decode, encode},
    repository::{publish, required},
    *,
};
use libsodium_rs::{crypto_generichash::State, utils::bin2hex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    io::{Read, Write},
    path::Path,
};
use zeroize::Zeroizing;
#[path = "file_parallel.rs"]
pub(crate) mod parallel;
pub use parallel::{ParallelInput, Parallelism};

pub(crate) const MAX_METADATA: usize = 32 * 1024;
pub(crate) fn object(id: &Id) -> String {
    format!("o{}", bin2hex(id))
}
pub(crate) fn put(store: &impl WriteStore, bytes: &[u8]) -> Result<Id> {
    let id = hash(bytes, None)?;
    publish(store, &object(&id), bytes)?;
    Ok(id)
}
pub(crate) fn fetch(store: &impl ReadStore, id: &Id) -> Result<Vec<u8>> {
    let bytes = required(store, &object(id))?;
    if hash(&bytes, None)? != *id {
        return Err(invalid("object digest mismatch"));
    }
    Ok(bytes)
}
/// Authenticated metadata for one version, with a snapshot entry when available.
pub struct FileInfo {
    pub version: Id,
    pub size: u64,
    pub metadata: Vec<u8>,
    /// Only this version's name is disclosed to a scoped recipient.
    pub entry: Option<SnapshotEntry>,
}

use crate::{
    index::*,
    pack::{self, BLOCK, MANIFEST, Pack, Parts, Segment},
};

/// Keep the authenticated manifest alive while borrowing its extent table.
pub(crate) struct Manifest {
    pub info: FileInfo,
    pub digest: Digest,
    pub depth: u8,
    raw: std::sync::Arc<Plain>,
    offset: usize,
}
impl Manifest {
    pub fn load(
        store: &impl ReadStore,
        repo: &Id,
        version: Id,
        cap: &[u8],
        cache: Option<&session::Cache>,
    ) -> Result<Self> {
        if pack::version(cap)? != version {
            return Err(invalid("wrong manifest"));
        }
        let raw = session::cached(cache, MANIFEST, cap, || {
            pack::read(store, repo, MANIFEST, cap, None)
        })?;
        let [metadata, context, size, digest, depth, refs] = decode(&raw, 9)?;
        let [depth] = array(depth)?;
        let size = u64::from_be_bytes(array(size)?);
        if metadata.len() > MAX_METADATA {
            return Err(invalid("invalid metadata size"));
        }
        pack::entries(refs, depth, (0, size))?;
        Ok(Self {
            info: FileInfo {
                version,
                size,
                metadata: metadata.to_vec(),
                entry: SnapshotEntry::decode(context, version, size)?,
            },
            digest: Digest(array(digest)?),
            depth,
            offset: raw.len() - refs.len(),
            raw,
        })
    }
    pub fn refs(&self) -> &[u8] {
        &self.raw[self.offset..]
    }
}
pub(crate) fn chunk(
    store: &impl ReadStore,
    repo: &Id,
    part: &[u8],
    pending: Option<&Pack>,
) -> Result<Plain> {
    codec::decompress(&pack::read(store, repo, BLOCK, part, pending)?)
}
pub(crate) fn restore(
    store: &impl ReadStore,
    repo: &Id,
    version: Id,
    r: &[u8],
    out: impl Write,
    limits: Parallelism,
    observe: impl FnMut(&[u8], &[u8]) -> Result<()>,
) -> Result<FileInfo> {
    let manifest = Manifest::load(store, repo, version, r, None)?;
    restore_manifest(store, repo, manifest, out, limits, observe)
}

impl assembly::Block for Plain {
    fn bytes(&self) -> &[u8] {
        self.as_slice()
    }
}

// One consumer sees every stripe, including the final short one. The observer,
// file digest and destination all receive the same borrowed plaintext.
struct Output<W, F> {
    writer: W,
    observe: F,
    state: State,
}

impl<W: Write, F: FnMut(&[u8], &[u8]) -> Result<()>> assembly::Sink for Output<W, F> {
    type Error = io::Error;

    fn invalid(&self, reason: &'static str) -> io::Error {
        invalid(reason)
    }

    fn emit(&mut self, part: &[u8], bytes: &[u8]) -> Result<()> {
        (self.observe)(part, bytes)?;
        self.state.update(bytes);
        self.writer.write_all(bytes)
    }

    fn flush(&mut self) -> Result<()> {
        self.writer.flush()
    }
}

pub(crate) fn restore_manifest(
    store: &impl ReadStore,
    repo: &Id,
    manifest: Manifest,
    out: impl Write,
    limits: Parallelism,
    observe: impl FnMut(&[u8], &[u8]) -> Result<()>,
) -> Result<FileInfo> {
    let mut total = 0u64;
    let mut output = Output {
        writer: out,
        observe,
        state: State::new(None, 32).map_err(failure)?,
    };
    let slots = limits.slots()?;
    type Stripe = (Vec<assembly::Extent<Plain>>, Vec<Plain>);
    let length = manifest.info.size;
    let decode = |send: &mut dyn FnMut(Stripe) -> Result<()>| -> Result<()> {
        let mut pending = Vec::with_capacity(slots);
        parallel::with_decoders(
            repo,
            if length > codec::MAX as u64 { slots } else { 1 },
            |workers| {
                let mut decoder = None;
                let mut drain = |pending: &mut Vec<assembly::Extent<Plain>>| -> Result<()> {
                    if pending.is_empty() {
                        return Ok(());
                    }
                    let data =
                        parallel::decode_stripe(store, repo, pending, workers, &mut decoder)?;
                    send((std::mem::take(pending), data))
                };
                pack::walk_extents(
                    store,
                    repo,
                    manifest.depth,
                    manifest.refs(),
                    (0, length),
                    0,
                    &mut |part, start, end| {
                        pending.push(assembly::Extent {
                            part: Zeroizing::new(part.to_vec()),
                            start,
                            end,
                        });
                        if pending.len() == slots {
                            drain(&mut pending)?
                        }
                        Ok(())
                    },
                )?;
                drain(&mut pending)
            },
        )
    };
    let mut consume = |(refs, data): Stripe| -> Result<()> {
        total = assembly::consume(&mut output, total, length, &refs, &data)?;
        Ok(())
    };
    if slots > 1 && length > codec::MAX as u64 {
        // A rendezvous holds at most the stripe in use and one being prepared.
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                decode(&mut |jobs| tx.send(jobs).map_err(|_| invalid("reader stopped")))
            })?;
            for jobs in rx {
                consume(jobs)?
            }
            worker.join().map_err(|_| invalid("read worker failed"))?
        })?;
    } else {
        decode(&mut consume)?;
    }
    let digest = output.state.finalize();
    assembly::finish(&mut output, total, length, &manifest.digest.0, &digest)?;
    Ok(manifest.info)
}

/// New and reused blocks observed so far in a batch.
#[derive(Default, Debug, Clone, Copy)]
pub struct Stats {
    pub new_blocks: u64,
    pub reused_blocks: u64,
}
fn encode_block(
    repo: &Id,
    c: &mut Option<zstd_native::Compressor>,
    data: &[u8],
) -> Result<Segment> {
    Segment::new(repo, BLOCK, &codec::compress(c, data)?)
}
fn find_block(
    repo: &Repository<impl ReadStore>,
    blocks: &Tree,
    pack: &Pack,
    id: &Id,
    data: &[u8],
) -> Result<Option<Plain>> {
    let candidate = blocks.get(&repo.store, id)?;
    if let Some(r) = &candidate
        && chunk(&repo.store, &repo.head.repository, r, Some(pack))?.as_slice() != data
    {
        return Err(invalid("deduplication candidate mismatch"));
    }
    Ok(candidate)
}
/// One publication for many streams. A failed operation poisons the batch.
pub struct Batch<'a, S> {
    pub(crate) repo: &'a Repository<S>,
    roots: Roots,
    versions: Tree,
    blocks: Tree,
    pack: Pack,
    stats: Stats,
    seed: u64,
    dedup: Key,
    failed: bool,
    pub(crate) progress: Option<resume::Progress>,
    expected: Option<(u64, Digest)>,
    compression: Compression,
    compressors: Vec<Option<zstd_native::Compressor>>,
}
impl<'a, S: WriteStore> Batch<'a, S> {
    pub(crate) fn new(repo: &'a Repository<S>, compression: Compression) -> Result<Self> {
        let mut roots = Roots::parse(&repo.state)?;
        Ok(Self {
            repo,
            versions: roots.take_tree(&repo.owner, VERSIONS)?,
            blocks: roots.take_tree(&repo.owner, BLOCKS)?,
            roots,
            pack: Pack::new(),
            stats: Stats::default(),
            seed: repo.owner.chunk_seed()?,
            dedup: repo.owner.derive(b"DEDUP001")?,
            failed: false,
            progress: None,
            expected: None,
            compression,
            compressors: vec![compression.compressor()?],
        })
    }
    /// Copy the batch’s current counters in O(1). They do not imply publication.
    pub fn stats(&self) -> Stats {
        self.stats
    }
    fn intern(&mut self, data: &[u8]) -> Result<Plain> {
        self.intern_hashed(data, hash(data, Some(self.dedup.as_ref()))?)
    }
    fn intern_hashed(&mut self, data: &[u8], id: Id) -> Result<Plain> {
        let store = &self.repo.store;
        let repo = &self.repo.head.repository;
        if let Some(r) = find_block(self.repo, &self.blocks, &self.pack, &id, data)? {
            self.stats.reused_blocks += 1;
            return Ok(r);
        }
        if let Some(progress) = &self.progress
            && let Some(r) = progress.candidate()?
        {
            if chunk(store, repo, &r, None)?.as_slice() != data {
                return Err(invalid("progress mismatch"));
            }
            self.pack.adopt(store, &r)?;
            self.blocks.insert(store, id, r.clone())?;
            self.stats.reused_blocks += 1;
            return Ok(r);
        }
        let segment = encode_block(repo, &mut self.compressors[0], data)?;
        self.append_block(id, segment)
    }
    fn append_block(&mut self, id: Id, segment: Segment) -> Result<Plain> {
        let r = self.pack.append(&self.repo.store, segment)?;
        self.blocks.insert(&self.repo.store, id, r.clone())?;
        self.stats.new_blocks += 1;
        Ok(r)
    }
    /// Stage one stream with FastCDC and byte-checked reuse. O(bytes) scanning plus index work
    /// with bounded blocks. The ID becomes durable only when the batch commits.
    pub fn add(&mut self, input: impl Read, metadata: &[u8]) -> Result<Id> {
        self.add_cancellable(input, metadata, &AtomicBool::new(false))
    }
    /// Compare final length and digest to caller-supplied values. A mismatch aborts the batch.
    /// O(bytes) hashing plus chunk and index work with bounded buffers.
    pub fn add_checked(
        &mut self,
        input: impl Read,
        metadata: &[u8],
        size: u64,
        digest: Digest,
    ) -> Result<Id> {
        self.expected = Some((size, digest));
        self.add(input, metadata)
    }
    /// Cooperatively cancel at chunk boundaries. Always aborts the whole batch on error.
    /// Check the flag during the O(bytes) FastCDC pass. Add index work and bounded block buffers.
    pub fn add_cancellable(
        &mut self,
        input: impl Read,
        metadata: &[u8],
        cancel: &AtomicBool,
    ) -> Result<Id> {
        self.ingest(input, metadata, cancel, &[]).map(|row| row.0)
    }
    pub(crate) fn ingest(
        &mut self,
        input: impl Read,
        metadata: &[u8],
        cancel: &AtomicBool,
        context: &[u8],
    ) -> Result<(Id, u64, Id)> {
        if self.failed || metadata.len() > MAX_METADATA {
            self.failed = true;
            return Err(invalid("batch aborted or invalid metadata"));
        }
        self.failed = true;
        let mut state = State::new(None, 32).map_err(failure)?;
        let mut size = 0u64;
        let mut parts = Parts::default();
        let mut inputs = Vec::with_capacity(self.compressors.len());
        let check = || {
            if cancel.load(Ordering::Relaxed) {
                Err(io::Error::other("cancelled"))
            } else {
                Ok(())
            }
        };
        check()?;
        codec::split(input, self.seed, |data| {
            check()?;
            state.update(&data);
            size = size
                .checked_add(data.len() as u64)
                .ok_or_else(|| invalid("size overflow"))?;
            inputs.push(data);
            if inputs.len() == self.compressors.len() {
                self.stripe(&mut inputs, &mut parts)?
            }
            Ok(())
        })?;
        self.stripe(&mut inputs, &mut parts)?;
        check()?;
        let store = &self.repo.store;
        let digest = state.finalize();
        if self
            .expected
            .take()
            .is_some_and(|(len, expected)| size != len || digest.as_slice() != expected.0)
        {
            return Err(invalid("source changed during backup"));
        }
        if let Some(p) = &mut self.progress {
            p.finish(store, &mut self.pack)?;
        }
        let version = self.manifest(parts, size, &digest, metadata, context)?;
        Ok((version, size, array(&digest)?))
    }
    fn manifest(
        &mut self,
        parts: Parts,
        size: u64,
        digest: &[u8],
        metadata: &[u8],
        context: &[u8],
    ) -> Result<Id> {
        let repo = self.repo.head.repository;
        let store = &self.repo.store;
        let (depth, refs) = parts.finish(store, &mut self.pack, &repo)?;
        let manifest = Zeroizing::new(encode(
            9,
            &[
                metadata,
                context,
                &size.to_be_bytes(),
                digest,
                &[depth],
                &refs,
            ],
        ));
        let r = self
            .pack
            .append(store, Segment::new(&repo, MANIFEST, &manifest)?)?;
        let id = pack::version(&r)?;
        self.versions.insert(store, id, r)?;
        self.failed = false;
        Ok(id)
    }
    pub(crate) fn finish(mut self) -> Result<Roots> {
        if self.failed {
            return Err(invalid("batch aborted"));
        }
        let store = &self.repo.store;
        self.pack.flush(store)?;
        self.roots.1 = self.pack.inventory();
        self.versions.flush(store)?;
        self.blocks.flush(store)?;
        self.roots.0[VERSIONS] = self.versions.root;
        self.roots.0[BLOCKS] = self.blocks.root;
        Ok(self.roots)
    }
}

impl<S: WriteStore> RepositoryWriter<S> {
    /// Stage versions and publish one root on success. O(bytes) chunking plus callback and index
    /// work. Use up to four input slots and a pack buffer. Failed batches may leave unreachable
    /// objects.
    pub fn batch<T>(
        &mut self,
        compression: Compression,
        write: impl FnOnce(&mut Batch<'_, S>) -> Result<T>,
    ) -> Result<T> {
        compression.validate()?;
        self.ready()?;
        let mut batch = Batch::new(self, compression)?;
        batch.set_parallelism(4, 4 * codec::MAX)?;
        let result = write(&mut batch)?;
        let roots = batch.finish()?;
        self.commit(roots.bytes())?;
        Ok(result)
    }
    /// Store a low-level version with default compression and one commit. O(bytes) FastCDC pass
    /// plus index work. Bounded block and pack buffers. No user snapshot is created.
    pub fn add(&mut self, input: impl Read, metadata: &[u8]) -> Result<Id> {
        self.add_with(input, metadata, Compression::default())
    }
    /// Publish a version with explicit compression, reusing byte-checked blocks. O(bytes)
    /// scanning plus index work with bounded block and pack buffers.
    pub fn add_with(
        &mut self,
        input: impl Read,
        metadata: &[u8],
        compression: Compression,
    ) -> Result<Id> {
        self.batch(compression, |b| b.add(input, metadata))
    }
}
/// A tree snapshot restores to a path. A named stream or version restores
/// to a writer. Only a successful return authenticates the complete output.
pub trait Restore<D> {
    type Output;
    /// Dispatch to the reporting method and keep the result or cause. O(1) wrapper overhead plus
    /// the selected restore. Only success authenticates the complete built-in output.
    fn restore_from(self, repo: &Repository<impl ReadStore>, destination: D) -> Result<Self::Output>
    where
        Self: Sized,
    {
        self.restore_reported(repo, destination, None)
            .map(|p| p.0)
            .map_err(|e| e.cause)
    }
    /// Restore a tree to a path or a stream or version to a writer, retaining incidents.
    /// Built-ins use O(bytes) decoding with bounded blocks plus catalog work for snapshots.
    /// Discard failed stream output.
    fn restore_reported(
        self,
        repo: &Repository<impl ReadStore>,
        destination: D,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<Self::Output>;
}
impl<D: AsRef<Path>> Restore<D> for SnapshotId {
    type Output = ();
    fn restore_reported(
        self,
        repo: &Repository<impl ReadStore>,
        dest: D,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<()> {
        repo.restore_tree_with_report(self, dest, callback)
    }
}
impl<W: Write> Restore<W> for (SnapshotId, &str) {
    type Output = FileInfo;
    fn restore_reported(
        self,
        repo: &Repository<impl ReadStore>,
        out: W,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        repo.restore_stream_with_report(self.0, self.1, out, callback)
    }
}
impl<W: Write> Restore<W> for Id {
    type Output = FileInfo;
    fn restore_reported(
        self,
        repo: &Repository<impl ReadStore>,
        out: W,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<FileInfo> {
        repo.restore_with_report(self, out, callback)
    }
}
impl<S: ReadStore> Repository<S> {
    pub(crate) fn key_for(&self, version: &Id) -> Result<Plain> {
        Tree::new(self, VERSIONS)?
            .get(&self.store, version)?
            .ok_or_else(|| invalid("unknown version"))
    }
    /// Only a successful return authenticates the complete stream.
    /// Dispatch a tree ID to a path, or a version or named stream to a writer. O(bytes) streaming
    /// with bounded block buffers plus entry resolution for snapshots. Discard failed stream
    /// output.
    pub fn restore<D, R: Restore<D>>(&self, source: R, destination: D) -> Result<R::Output> {
        source.restore_from(self, destination)
    }
    /// Restore and report any reconstruction. Check length and digest before accepting a file.
    /// O(bytes) decoding with bounded blocks plus snapshot lookup work, retained names and
    /// incidents.
    pub fn restore_reported<D, R: Restore<D>>(
        &self,
        source: R,
        destination: D,
        callback: IntegrityCallback<'_>,
    ) -> IntegrityResult<R::Output> {
        source.restore_reported(self, destination, callback)
    }
    /// Decode one version in ordered stripes with explicit worker limits. Accept only on success.
    /// O(bytes) decoding, O(slots × maximum block size) buffers plus codec state.
    pub fn restore_with(
        &self,
        version: Id,
        out: impl Write,
        limits: Parallelism,
    ) -> Result<FileInfo> {
        self.restore_recovering(version, out, limits)
    }
    pub(crate) fn restore_raw(
        &self,
        version: Id,
        out: impl Write,
        limits: Parallelism,
    ) -> Result<FileInfo> {
        restore(
            &self.store,
            &self.head.repository,
            version,
            &self.key_for(&version)?,
            out,
            limits,
            |_, _| Ok(()),
        )
    }
    /// Verify a version in a temporary file before exclusive installation. O(bytes) streaming
    /// with bounded RAM and O(bytes) output space. Existing names are preserved.
    pub fn restore_file(&self, version: Id, path: impl AsRef<Path>) -> Result<FileInfo> {
        self.restore_file_with_report(version, path, None)
            .map(|p| p.0)
            .map_err(|e| e.cause)
    }
    /// Visit versions in ascending order, resuming after an optional identifier.
    /// Use the same snapshot between calls. Return false to stop.
    /// The sorted run merge takes O(rows + runs × emitted IDs) work and one cursor per run.
    pub fn versions(
        &self,
        after: Option<Id>,
        mut visit: impl FnMut(Id) -> Result<bool>,
    ) -> Result<()> {
        Tree::new(self, VERSIONS)?.scan(&self.store, after, |id, _| visit(id))
    }
    /// Strictly verify this view with a progress interval of 4,096 and return the version count.
    /// O(bytes visited) plus index probes and O(n log(n+1)) comparisons for n version
    /// and catalog rows. Bounded sort batches can spill to encrypted temporary files.
    pub fn verify(&self) -> Result<u64> {
        self.verify_batches(4096, |_| Ok(()))
    }
    /// Verify this snapshot without changing it. The callback receives the
    /// cumulative version count. Only the return value means completion.
    /// Scan history and decode every version. O(bytes visited) plus index probes and
    /// O(n log(n+1)) comparisons for n version and catalog rows. Use bounded caches
    /// and encrypted temporary runs for large sorts.
    pub fn verify_batches(&self, limit: u64, report: impl FnMut(u64) -> Result<()>) -> Result<u64> {
        Ok(self.verify_all(limit, report)?.versions())
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Rebuild the private accelerator from authenticated manifests.
    /// Rehash every decoded block before publishing. O(logical bytes) plus index insertions and
    /// merges. Keep bounded block buffers and pending index rows.
    pub fn rebuild_block_index(&mut self) -> Result<Snapshot> {
        self.ready()?;
        let mut tree = Tree::with_root(&self.owner, BLOCKS, Table::default())?;
        let key = self.owner.derive(b"DEDUP001")?;
        Tree::new(self, VERSIONS)?.scan(&self.store, None, |id, r| {
            restore(
                &self.store,
                &self.head.repository,
                id,
                r,
                io::sink(),
                Parallelism::default(),
                |part, data| {
                    let k = hash(data, Some(key.as_ref()))?;
                    if let Some(old) = tree.get(&self.store, &k)?
                        && old.as_slice() != part
                    {
                        return Err(invalid("conflicting block references"));
                    }
                    tree.insert(&self.store, k, Zeroizing::new(part.to_vec()))
                },
            )?;
            Ok(true)
        })?;
        tree.flush(&self.store)?;
        let mut roots = Roots::parse(&self.state)?;
        roots.0[BLOCKS] = tree.root;
        self.commit(roots.bytes())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrong_candidate_is_fatal() -> Result<()> {
        struct Empty;
        impl WriteStore for Empty {
            fn is_empty(&self) -> Result<bool> {
                Ok(true)
            }
            fn create(&self, _: &str, _: &[u8]) -> Result<()> {
                unreachable!()
            }
        }
        impl ReadStore for Empty {
            fn location(&self) -> Result<Id> {
                Ok([1; 32])
            }

            fn get(&self, _: &str) -> Result<Option<Vec<u8>>> {
                unreachable!()
            }
        }
        let owner = Owner::generate()?;
        let r = Repository {
            opening: Vec::new(),
            head: Snapshot {
                repository: owner.identity()?,
                sequence: 1,
                digest: [0; 32],
            },
            state: Zeroizing::new(vec![]),
            delivery: Zeroizing::new(vec![]),
            owner: owner.view_key()?,
            store: Empty,
        };
        let mut tx = Batch::new(&r, Compression::Raw)?;
        let wrong = tx.intern(b"wrong")?;
        let target = hash(b"right", Some(tx.dedup.as_ref()))?;
        tx.blocks.insert(&r.store, target, wrong)?;
        assert!(tx.add(&b"right"[..], b"").is_err());
        assert!(tx.finish().is_err());
        Ok(())
    }
}
