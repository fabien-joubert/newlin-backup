//! A bounded stripe keeps the producer, worker jobs and publication in order.
use super::*;
use std::{
    sync::{Arc, mpsc},
    thread,
};

/// Run a bounded stripe, joining every started worker even on failure.
pub(crate) fn ordered<A: Send, R: Send>(
    mut jobs: impl ExactSizeIterator<Item = A>,
    task: impl Fn(A) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    if jobs.len() <= 1 {
        return jobs.map(task).collect();
    }
    thread::scope(|scope| {
        let mut work = Vec::with_capacity(jobs.len());
        let task = &task;
        for job in &mut jobs {
            work.push(thread::Builder::new().spawn_scoped(scope, move || task(job))?);
        }
        work.into_iter()
            .map(|j| j.join().map_err(|_| invalid("worker failed"))?)
            .collect()
    })
}

enum Prepared {
    Existing(Plain),
    New(Segment),
}
impl<S: WriteStore> Batch<'_, S> {
    /// Set a bound on worker count and queued *input bytes* per stripe. This
    /// excludes compressor workspaces, output, indices and the pack buffer.
    /// Cap slots at 32 and require a full block per slot. O(old slots + new slots) setup,
    /// O(slots) codec workspaces.
    pub fn set_parallelism(&mut self, workers: usize, queue_bytes: usize) -> Result<usize> {
        let slots = Parallelism {
            workers,
            queue_bytes,
        }
        .slots()?;
        self.compressors.truncate(slots);
        while self.compressors.len() < slots {
            self.compressors.push(self.compression.compressor()?)
        }
        Ok(slots)
    }

    pub(super) fn stripe(&mut self, inputs: &mut Vec<Plain>, parts: &mut Parts) -> Result<()> {
        let store = &self.repo.store;
        let repo = &self.repo.head.repository;
        if inputs.len() <= 1 {
            let Some(data) = inputs.pop() else {
                return Ok(());
            };
            let r = self.intern(&data)?;
            if let Some(p) = &mut self.progress {
                p.push(store, &mut self.pack, &r)?
            }
            return parts.push(store, &mut self.pack, repo, r, data.len() as u64);
        }
        let mut jobs: Vec<(Id, usize)> = Vec::new();
        let mut order = Vec::with_capacity(inputs.len());
        for (i, data) in inputs.iter().enumerate() {
            let id = hash(data, Some(self.dedup.as_ref()))?;
            if let Some(j) = jobs.iter().position(|(k, _)| *k == id) {
                if inputs[jobs[j].1] != *data {
                    return Err(invalid("conflicting duplicate"));
                }
                self.stats.reused_blocks += 1;
                order.push(j);
            } else {
                order.push(jobs.len());
                jobs.push((id, i));
            }
        }
        let prepared = ordered(jobs.iter().zip(&mut self.compressors), |((id, i), c)| {
            let data = &inputs[*i];
            if let Some(r) = find_block(self.repo, &self.blocks, &self.pack, id, data)? {
                Ok(Prepared::Existing(r))
            } else {
                Ok(Prepared::New(encode_block(repo, c, data)?))
            }
        })?;
        let mut refs = Vec::with_capacity(jobs.len());
        for ((id, _), item) in jobs.into_iter().zip(prepared) {
            refs.push(match item {
                Prepared::Existing(r) => {
                    self.stats.reused_blocks += 1;
                    r
                }
                Prepared::New(segment) => self.append_block(id, segment)?,
            });
        }
        for (data, j) in inputs.drain(..).zip(order) {
            let len = data.len() as u64;
            parts.push(store, &mut self.pack, repo, refs[j].clone(), len)?
        }
        Ok(())
    }
}

/// Queue budgets bound chunk slots. Codec state, encrypted copies and index
/// pages are additional. A single slot always uses the serial implementation.
#[derive(Clone, Copy)]
pub struct Parallelism {
    pub workers: usize,
    pub queue_bytes: usize,
}
impl Default for Parallelism {
    /// Choose four workers and a 16 MiB input budget. O(1) setup, no workers started.
    fn default() -> Self {
        Self {
            workers: 4,
            queue_bytes: 4 * codec::MAX,
        }
    }
}
impl Parallelism {
    pub(crate) fn slots(self) -> Result<usize> {
        let slots = self.workers.min(32).min(self.queue_bytes / codec::MAX);
        if slots == 0 {
            return Err(invalid("at least one full chunk slot is required"));
        }
        Ok(slots)
    }
}
/// One independently checked stream and its retry identity for parallel ingestion.
pub struct ParallelInput<'a> {
    pub operation: OperationId,
    pub input: &'a mut (dyn Read + Send),
    pub metadata: &'a [u8],
    /// Exact length. Each producer stops on the first excess byte.
    pub size: u64,
    pub digest: Digest,
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Prepare independent streams concurrently. Publish one at a time in input
    /// order. A failure leaves prior commits intact. Retry with the same IDs.
    /// Use bounded worker queues for O(bytes) chunking plus index work. Memory scales with worker
    /// slots, block size and O(inputs) result IDs.
    pub fn add_parallel(
        &mut self,
        inputs: &mut [ParallelInput<'_>],
        mode: Compression,
        limits: Parallelism,
    ) -> Result<Vec<Id>> {
        mode.validate()?;
        let slots = limits.slots()?;
        let seed = self.owner.chunk_seed()?;
        let dedup = self.owner.derive(b"DEDUP001")?;
        let repo = self.head.repository;
        let mut versions = Vec::with_capacity(inputs.len());
        for group in inputs.chunks_mut(slots) {
            thread::scope(|scope| -> Result<()> {
                let mut channels = Vec::new();
                for ParallelInput {
                    operation,
                    input,
                    size,
                    digest,
                    metadata,
                } in group
                {
                    if metadata.len() > MAX_METADATA {
                        return Err(invalid("metadata limit"));
                    }
                    let (tx, rx) = mpsc::sync_channel(0);
                    let key = dedup.as_ref();
                    let input = CheckedInput::new(input, *size);
                    let handle = thread::Builder::new().spawn_scoped(scope, move || {
                        codec::split(input, seed, |data| {
                            let id = hash(&data, Some(key))?;
                            tx.send((data, id))
                                .map_err(|_| invalid("coordinator stopped"))
                        })
                    })?;
                    channels.push((*operation, *size, *digest, *metadata, rx, handle));
                }
                for (id, size, digest, metadata, rx, handle) in channels {
                    let (op, prior) = self.begin_file(id, &digest.0, size, metadata, mode)?;
                    if let Some(v) = prior {
                        drop(rx);
                        let _ = handle.join().map_err(|_| invalid("worker failed"))?;
                        self.restore(v, io::sink())?;
                        versions.push(v);
                        continue;
                    }
                    let mut batch = Batch::new(self, mode)?;
                    let mut parts = Parts::default();
                    let mut state = State::new(None, 32).map_err(failure)?;
                    let mut total = 0u64;
                    for (data, id) in rx {
                        let len = data.len() as u64;
                        total = total
                            .checked_add(len)
                            .filter(|n| *n <= size)
                            .ok_or_else(|| invalid("source grew"))?;
                        state.update(&data);
                        let reference = batch.intern_hashed(&data, id)?;
                        parts.push(&self.store, &mut batch.pack, &repo, reference, len)?;
                    }
                    handle.join().map_err(|_| invalid("worker failed"))??;
                    if size != total || state.finalize().as_slice() != digest.0 {
                        return Err(invalid("source changed during backup"));
                    }
                    let version = batch.manifest(parts, size, &digest.0, metadata, &[])?;
                    self.commit_operation(batch.finish()?, &op, version, vec![])?;
                    versions.push(version);
                }
                Ok(())
            })?;
        }
        Ok(versions)
    }
}

type Decoder = Option<zstd_native::Decompressor>;
struct Job {
    reference: Plain,
    bytes: Arc<Vec<u8>>,
    start: usize,
}
impl Job {
    fn decode(self, repo: &Id, decoder: &mut Decoder) -> Result<Plain> {
        let part = pack::Reference::parse(&self.reference)?;
        let data = self
            .bytes
            .get(self.start..self.start + part.len)
            .ok_or_else(|| invalid("incomplete range"))?;
        let raw = part.unseal(repo, BLOCK, data)?;
        codec::decompress_with(&raw, decoder)
    }
}
pub(super) struct Worker(mpsc::SyncSender<Job>, mpsc::Receiver<Result<Plain>>);

/// One decoder per slot for the lifetime of a large stream. Dropping the
/// channels also releases workers blocked during early cancellation.
pub(super) fn with_decoders(
    repo: &Id,
    slots: usize,
    run: impl FnOnce(&[Worker]) -> Result<()>,
) -> Result<()> {
    if slots == 1 {
        return run(&[]);
    }
    thread::scope(|scope| {
        let mut workers = Vec::with_capacity(slots);
        let mut handles = Vec::with_capacity(slots);
        for _ in 0..slots {
            let (tx, rx) = mpsc::sync_channel::<Job>(0);
            let (out, results) = mpsc::sync_channel(0);
            handles.push(thread::Builder::new().spawn_scoped(scope, move || {
                let mut decoder = None;
                for job in rx {
                    if out.send(job.decode(repo, &mut decoder)).is_err() {
                        break;
                    }
                }
            })?);
            workers.push(Worker(tx, results));
        }
        let result = run(&workers);
        drop(workers);
        for handle in handles {
            handle.join().map_err(|_| invalid("decoder failed"))?;
        }
        result
    })
}
pub(super) fn decode_stripe(
    store: &impl ReadStore,
    repo: &Id,
    jobs: &[assembly::Extent<Plain>],
    workers: &[Worker],
    decoder: &mut Decoder,
) -> Result<Vec<Plain>> {
    if jobs.len() == 1 {
        let raw = pack::read(store, repo, BLOCK, &jobs[0].part, None)?;
        return Ok(vec![codec::decompress_with(&raw, decoder)?]);
    }
    let mut ranges: Vec<(Id, usize, usize)> = Vec::new();
    let mut offsets = Vec::new();
    for span in jobs {
        let part = pack::Reference::parse(&span.part)?;
        let (id, offset, len) = (part.id, part.offset, part.len);
        if let Some((prev, start, end)) = ranges.last_mut()
            && *prev == id
            && offset == *end
        {
            *end += len;
            let relative = offset - *start;
            offsets.push((ranges.len() - 1, relative));
        } else {
            offsets.push((ranges.len(), 0));
            ranges.push((id, offset, offset + len));
        }
    }
    let bytes = ordered(ranges.into_iter(), |(id, start, end)| {
        store
            .range(&pack::name(&id), start, end - start)
            .map(Arc::new)
    })?;
    let tasks = jobs.iter().zip(offsets).map(|(span, (idx, start))| Job {
        reference: span.part.clone(),
        bytes: bytes[idx].clone(),
        start,
    });
    // Nothing from this stripe has reached the output yet. Retry only the
    // failing extent and authenticate its replacement in the same position.
    let recover = |reference: &[u8], error: io::Error| {
        let part = pack::Reference::parse(reference)?;
        let bytes = store.repair_range(&pack::name(&part.id), part.offset, part.len, error)?;
        codec::decompress(&part.unseal(repo, BLOCK, &bytes)?)
    };
    if workers.is_empty() {
        return ordered(tasks.zip(jobs), |(job, span)| {
            job.decode(repo, &mut None)
                .or_else(|e| recover(&span.part, e))
        });
    }
    let active = &workers[..jobs.len()];
    for (worker, job) in active.iter().zip(tasks) {
        worker.0.send(job).map_err(|_| invalid("decoder stopped"))?;
    }
    active
        .iter()
        .zip(jobs)
        .map(|(w, span)| {
            w.1.recv()
                .map_err(|_| invalid("decoder stopped"))?
                .or_else(|e| recover(&span.part, e))
        })
        .collect()
}
