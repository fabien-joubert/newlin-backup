//! Both adapters feed one batch. The journal root publishes the versions,
//! their catalog and the optional retry result together.
use crate::{
    crypto::failure,
    index::{CATALOG, Tree},
    record::{array, encode},
    *,
};
use libsodium_rs::crypto_generichash::State;
use std::{
    collections::BTreeSet,
    io::Read,
    path::Path,
    sync::atomic::AtomicBool,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

/// An application stream need not implement Seek. Supply independent bounds
/// when an early EOF must be distinguished from a valid shorter stream.
pub struct Stream<'a> {
    pub name: &'a str,
    pub input: &'a mut dyn Read,
    pub metadata: &'a [u8],
    pub size: Option<u64>,
    pub digest: Option<Digest>,
}
impl<'a> Stream<'a> {
    pub fn new(name: &'a str, input: &'a mut dyn Read) -> Self {
        Self {
            name,
            input,
            metadata: &[],
            size: None,
            digest: None,
        }
    }
}
pub enum BackupSource<'a, 'b> {
    Directory(&'a Path),
    Streams(&'a mut [Stream<'b>]),
}

pub(crate) struct Transaction<'a, S> {
    batch: Option<Batch<'a, S>>,
    catalog: Tree,
    info: SnapshotInfo,
    fingerprint: State,
}

impl<S: WriteStore> Transaction<'_, S> {
    pub(crate) fn add(
        &mut self,
        kind: EntryKind,
        modified: Option<SystemTime>,
        source: Stream<'_>,
    ) -> Result<()> {
        let Stream {
            name,
            input,
            metadata,
            size,
            digest,
        } = source;
        if metadata.len() > file::MAX_METADATA {
            return Err(invalid("metadata limit"));
        }
        let details = Zeroizing::new(catalog::descriptor(kind, name, modified)?);
        self.info.entries = self
            .info
            .entries
            .checked_add(1)
            .ok_or_else(|| invalid("too many entries"))?;
        let (actual, len) = if let Some(batch) = &mut self.batch {
            let context = Zeroizing::new(encode(40, &[&self.info.id.0, &details]));
            let (version, len, actual) =
                batch.ingest(input, metadata, &AtomicBool::new(false), &context)?;
            let key = catalog::row(self.info.id.sequence(), self.info.entries);
            self.catalog
                .insert(&batch.repo.store, key, Zeroizing::new(version.to_vec()))?;
            (actual, len)
        } else {
            // Validate an identified replay without creating even orphan packs.
            resume::fingerprint_stream(input)?
        };
        if size.is_some_and(|s| len != s) || digest.is_some_and(|d| d.0 != actual) {
            return Err(invalid("backup source length or digest mismatch"));
        }
        self.fingerprint.update(&Zeroizing::new(encode(
            42,
            &[&details, metadata, &len.to_be_bytes(), &actual],
        )));
        Ok(())
    }
}

impl<S: WriteStore> RepositoryWriter<S> {
    pub fn backup(&mut self, source: BackupSource<'_, '_>) -> Result<SnapshotInfo> {
        self.backup_with(source, Compression::default(), None)
    }
    pub fn backup_tree(&mut self, path: impl AsRef<Path>) -> Result<SnapshotInfo> {
        self.backup(BackupSource::Directory(path.as_ref()))
    }
    pub fn backup_streams(&mut self, streams: &mut [Stream<'_>]) -> Result<SnapshotInfo> {
        self.backup(BackupSource::Streams(streams))
    }
    /// Retry this exact ordered set of inputs. New backups need no saved ID.
    pub fn backup_once(
        &mut self,
        operation: OperationId,
        source: BackupSource<'_, '_>,
    ) -> Result<SnapshotInfo> {
        self.backup_with(source, Compression::default(), Some(operation))
    }
    pub fn backup_with(
        &mut self,
        source: BackupSource<'_, '_>,
        compression: Compression,
        operation: Option<OperationId>,
    ) -> Result<SnapshotInfo> {
        compression.validate()?;
        let kind = match &source {
            BackupSource::Directory(root) => {
                filesystem::check_source(root, self.storage().local_root())?;
                SnapshotKind::Tree
            }
            BackupSource::Streams(sources) => {
                if sources.is_empty() {
                    return Err(invalid("empty stream set"));
                }
                let mut names = BTreeSet::new();
                for s in sources.iter() {
                    if s.metadata.len() > file::MAX_METADATA || !names.insert(s.name) {
                        return Err(invalid("duplicate stream or oversized metadata"));
                    }
                    catalog::descriptor(EntryKind::Stream, s.name, None)?;
                }
                SnapshotKind::Streams
            }
        };
        self.ready()?;
        let replay = if let Some(op) = operation {
            self.lookup(&op.0)?.is_some()
        } else {
            false
        };
        let batch = if replay {
            None
        } else {
            let mut b = Batch::new(self, compression)?;
            b.set_parallelism(4, 4 * codec::MAX)?;
            Some(b)
        };
        let mut fingerprint = State::new(None, 32).map_err(failure)?;
        fingerprint.update(&[kind as u8]);
        fingerprint.update(&compression.level().to_be_bytes());
        let info = SnapshotInfo {
            requested_parity: self.parity,
            id: SnapshotId::new(self.head.next_sequence()?),
            created_unix_seconds: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_secs(),
            entries: 0,
            kind,
        };
        let mut tx = Transaction {
            batch,
            catalog: Tree::new(self, CATALOG)?,
            info,
            fingerprint,
        };
        match source {
            BackupSource::Directory(root) => filesystem::walk(root, "", &mut tx)?,
            BackupSource::Streams(streams) => {
                for s in streams {
                    tx.add(
                        EntryKind::Stream,
                        None,
                        Stream {
                            name: s.name,
                            input: &mut *s.input,
                            metadata: s.metadata,
                            size: s.size,
                            digest: s.digest,
                        },
                    )?;
                }
            }
        }
        let Transaction {
            batch,
            mut catalog,
            info,
            mut fingerprint,
        } = tx;
        let params: Id = array(&fingerprint.finalize())?;
        let Some(batch) = batch else {
            let op = operation.ok_or_else(|| invalid("missing replay operation"))?;
            let (_, value) = self.inspect(op, 6, &params)?;
            let id = SnapshotId(value.ok_or_else(|| invalid("missing replay outcome"))?);
            let session = self.read_session(ReadOptions::default())?;
            for entry in self.entries(id)? {
                session.open_file(entry.version)?.verify_all()?;
            }
            let info = self.snapshot_info(id)?;
            self.protect_backup(info)?;
            return Ok(info);
        };
        let mut roots = batch.finish()?;
        info.insert(&mut catalog, &self.store)?;
        catalog.flush(&self.store)?;
        roots.0[CATALOG] = catalog.root;
        if let Some(op) = operation {
            // A non-seekable source can be bound only once its final digest is known.
            let (intent, prior) = self.begin(op, 6, &params)?;
            if prior.is_some() {
                return Err(invalid("unexpected replay"));
            }
            self.commit_operation(roots, &intent, info.id.0, vec![])?;
        } else {
            self.commit(roots.bytes())?;
        }
        self.protect_backup(info)?;
        Ok(info)
    }
}
