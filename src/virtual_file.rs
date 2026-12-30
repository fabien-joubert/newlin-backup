//! Authenticated byte ranges. A successful range never certifies unread bytes.
use crate::{crypto::Plain, file::Manifest, *};
use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
};
use zeroize::Zeroizing;

/// A seekable version. A successful range read authenticates only the content it touches.
pub struct VirtualFile<'a, S> {
    store: &'a S,
    repo: Id,
    cap: Arc<Plain>,
    manifest: Manifest,
    pos: u64,
    cache: Option<&'a session::Cache>,
}
impl<S: ReadStore> Repository<S> {
    /// Look up a version and authenticate its manifest. O(1) manifests plus one index search, one
    /// manifest in memory. Payload verification is deferred.
    pub fn open_file(&self, version: Id) -> Result<VirtualFile<'_, S>> {
        VirtualFile::open(
            &self.store,
            self.head.repository,
            version,
            Arc::new(self.key_for(&version)?),
            None,
        )
    }
}
impl<S: ReadStore> Reader<S> {
    /// Search one authenticated grant and load only the matching manifest. O(g) work and space
    /// for g capabilities. No owner-wide parity access.
    pub fn open_file(&self, ordinal: u64, version: Id) -> Result<VirtualFile<'_, S>> {
        VirtualFile::open(
            &self.store,
            self.key.repo,
            version,
            Arc::new(self.key_for(ordinal, version)?),
            None,
        )
    }
}
impl<'a, S: ReadStore> VirtualFile<'a, S> {
    pub(crate) fn into_manifest(self) -> Manifest {
        self.manifest
    }
    pub(crate) fn open(
        store: &'a S,
        repo: Id,
        version: Id,
        cap: Arc<Plain>,
        cache: Option<&'a session::Cache>,
    ) -> Result<Self> {
        let manifest = Manifest::load(store, &repo, version, &cap, cache)?;
        Ok(Self {
            store,
            repo,
            cap,
            manifest,
            pos: 0,
            cache,
        })
    }
    /// Borrow authenticated manifest metadata in O(1). Payloads can still be unread.
    pub fn metadata(&self) -> &FileInfo {
        &self.manifest.info
    }
    pub(crate) fn expected_digest(&self) -> Digest {
        self.manifest.digest
    }
    /// Read the manifest’s logical byte count in O(1) without fetching content.
    pub fn len(&self) -> u64 {
        self.manifest.info.size
    }
    /// Compare the authenticated length to zero in O(1), without reading blocks.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Decode into a sink and compare full length and digest. O(bytes) streaming plus reference
    /// pages, bounded block buffers. Leave the cursor unchanged.
    pub fn verify_all(&self) -> Result<FileInfo> {
        file::restore(
            self.store,
            &self.repo,
            self.manifest.info.version,
            &self.cap,
            io::sink(),
            Parallelism::default(),
            |_, _| Ok(()),
        )
    }
    fn locate(&self, offset: u64) -> Result<(u64, Arc<Plain>)> {
        let (mut start, mut limit) = (0, self.len());
        let mut page: Option<Arc<Plain>> = None;
        for depth in (0..=self.manifest.depth).rev() {
            let rows = match &page {
                Some(p) => pack::entries(p, depth, (start, limit))?,
                // The immutable root was fully validated when we opened it.
                None => self.manifest.refs().as_chunks::<{ pack::ENTRY }>().0,
            };
            let i = rows.partition_point(|r| pack::end(r) <= offset);
            let row = rows
                .get(i)
                .ok_or_else(|| invalid("missing logical extent"))?;
            if i > 0 {
                start = pack::end(&rows[i - 1])
            }
            limit = pack::end(row);
            if depth == 0 {
                let reference = &row[8..];
                let data = session::cached(self.cache, pack::BLOCK, reference, || {
                    file::chunk(self.store, &self.repo, reference, None)
                })?;
                if data.len() as u64 != limit - start {
                    return Err(invalid("wrong extent size"));
                }
                return Ok((start, data));
            }
            page = Some(session::cached(self.cache, pack::PAGE, &row[8..], || {
                pack::read(self.store, &self.repo, pack::PAGE, &row[8..], None)
            })?);
        }
        Err(invalid("invalid manifest"))
    }
    /// Binary-search extents without moving the cursor. O(touched blocks × depth + decoded bytes)
    /// at fixed page size. Keep a page and block plus cache. Unread bytes remain unchecked.
    pub fn read_at(&self, mut offset: u64, out: &mut [u8]) -> Result<usize> {
        let mut done = 0;
        while offset < self.len() && done < out.len() {
            let (start, data) = self.locate(offset)?;
            let i = (offset - start) as usize;
            let n = (out.len() - done).min(data.len() - i);
            out[done..done + n].copy_from_slice(&data[i..i + n]);
            done += n;
            offset += n as u64;
        }
        Ok(done)
    }
}
impl<S: ReadStore> Read for VirtualFile<'_, S> {
    /// Read authenticated ranges at the cursor and advance by the returned length. O(touched
    /// blocks × depth + decoded bytes), bounded buffers plus cache.
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let n = self.read_at(self.pos, out)?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl<S: ReadStore> Seek for VirtualFile<'_, S> {
    /// Move the cursor with checked offset arithmetic. Invalid offsets fail before assignment.
    /// O(1), no I/O.
    fn seek(&mut self, from: SeekFrom) -> Result<u64> {
        self.pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len().checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid seek"))?;
        Ok(self.pos)
    }
}
impl<S: WriteStore> RepositoryWriter<S> {
    /// Explicit re-encryption into another repository. Grants are never imported.
    /// Rewind and verify the source digest through an identified batch. O(bytes) transfer plus
    /// source lookups and destination indexing, bounded block buffers.
    pub fn reimport<T: ReadStore>(
        &mut self,
        id: OperationId,
        mut source: VirtualFile<'_, T>,
        mode: Compression,
    ) -> Result<Id> {
        if source.repo == self.snapshot().repository {
            return Err(invalid("expected distinct repository"));
        }
        source.rewind()?;
        let size = source.len();
        let digest = source.manifest.digest;
        let metadata = Zeroizing::new(source.manifest.info.metadata.clone());
        let versions = self.batch_once(
            id,
            &mut [Source {
                input: &mut source,
                size,
                digest,
                metadata: &metadata,
            }],
            mode,
        )?;
        Ok(versions[0])
    }
}
