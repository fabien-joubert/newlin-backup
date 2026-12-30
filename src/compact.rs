//! Offline compaction always builds another namespace. Never delete or rewrite
//! the only copy of a backup. Only the final report constitutes acceptance.
use crate::*;
use std::collections::BTreeSet;

/// Object payload sizes, excluding filesystem allocation and provider versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreUsage {
    pub objects: u64,
    pub bytes: u64,
}
impl StoreUsage {
    pub(crate) fn add(&mut self, objects: u64, bytes: u64) -> Result<()> {
        self.objects = self
            .objects
            .checked_add(objects)
            .ok_or_else(|| invalid("too many objects"))?;
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .ok_or_else(|| invalid("storage size overflow"))?;
        Ok(())
    }
}
/// Which user snapshots to re-encrypt when creating a separate history.
#[derive(Clone, Debug)]
pub enum Retention {
    /// All user snapshots. Excludes low-level versions, grants and operation IDs.
    All,
    /// Keep a nonzero number of the newest snapshots, in journal order.
    Latest(usize),
    /// Reject duplicate or foreign IDs. Rebuild in original journal order.
    Only(Vec<SnapshotId>),
}

/// The verified destination, source incidents and mapping of retained snapshot IDs.
#[derive(Debug)]
pub struct CompactionReport {
    pub source: Snapshot,
    pub receipt: VerificationReceipt,
    pub integrity: IntegrityReport,
    pub protection: Option<ProtectionReceipt>,
    pub source_incidents: Vec<Incident>,
    /// Original and resulting IDs for each retained user snapshot.
    pub snapshots: Vec<(SnapshotId, SnapshotId)>,
    pub omitted_snapshots: usize,
}

fn finish<T: WriteStore>(
    mut writer: RepositoryWriter<T>,
    level: Parity,
    source: Snapshot,
    snapshots: Vec<(SnapshotId, SnapshotId)>,
    omitted_snapshots: usize,
    source_incidents: Vec<Incident>,
    callback: &mut IntegrityCallback<'_>,
) -> Result<(Repository<T>, CompactionReport)> {
    let protection = if level == Parity::Off {
        None
    } else {
        Some(writer.regroup(level, callback)?)
    };
    let receipt = writer.verify_with_progress(4096, |p| {
        if let Some(cb) = callback {
            cb(IntegrityEvent::Verification {
                phase: p.phase,
                publications: p.publications,
                versions: p.versions,
                logical_bytes: p.logical_bytes,
            })?;
        }
        Ok(())
    })?;
    let integrity = writer.check().map_err(|e| e.cause)?;
    if !integrity.healthy()
        || (level != Parity::Off && integrity.protected_through != Some(writer.snapshot()))
        || receipt.snapshots() != snapshots.len() as u64
        || !writer
            .snapshots()?
            .iter()
            .map(|s| s.id)
            .eq(snapshots.iter().map(|(_, to)| *to))
        || receipt.location() != writer.store.location()?
    {
        return Err(invalid("incomplete compacted repository"));
    }
    Ok((
        writer.view,
        CompactionReport {
            source,
            receipt,
            integrity,
            protection,
            source_incidents,
            snapshots,
            omitted_snapshots,
        },
    ))
}

impl<S: ReadStore> Repository<S> {
    /// Count all visible object payloads, including unreachable writes. O(names) local scan with
    /// constant extra space. S3 retains one page and token hashes.
    pub fn usage(&self) -> Result<StoreUsage> {
        self.store.usage()
    }
    pub(crate) fn distinct_target(&self, target: &impl ReadStore) -> Result<()> {
        let local = self
            .store
            .local_root()
            .zip(target.local_root())
            .is_some_and(|(a, b)| a.starts_with(b) || b.starts_with(a));
        let remote = self
            .store
            .remote_namespace()
            .zip(target.remote_namespace())
            .is_some_and(|((a, x), (b, y))| a == b && (x.starts_with(y) || y.starts_with(x)));
        if local || remote || self.store.location()? == target.location()? {
            return Err(invalid("source and destination overlap"));
        }
        Ok(())
    }
    /// Re-encrypt a selection with fresh credentials in an empty repository.
    /// Permissions and low-level versions are deliberately excluded.
    /// Stream selected snapshots in order and verify the result. O(bytes visited) plus selection,
    /// indexing and parity work. Keep snapshot mappings, per-tree names and verifier state.
    pub fn compact_snapshots<T: WriteStore>(
        &self,
        target: T,
        credentials: Credentials<'_>,
        retention: Retention,
        level: Parity,
    ) -> Result<(Repository<T>, CompactionReport)> {
        self.compact_snapshots_with_progress(target, credentials, retention, level, None)
    }
    /// Re-encrypt selected backups in a fresh store and verify before returning. O(bytes visited)
    /// plus selection, index and parity work. Keep mappings, active names and reports.
    pub fn compact_snapshots_with_progress<T: WriteStore>(
        &self,
        target: T,
        credentials: Credentials<'_>,
        retention: Retention,
        level: Parity,
        mut callback: IntegrityCallback<'_>,
    ) -> Result<(Repository<T>, CompactionReport)> {
        self.distinct_target(&target)?;
        if let Credentials::Key(k) = credentials
            && Owner::from_secret(k)?.identity()? == self.head.repository
        {
            return Err(invalid("snapshot retention requires a fresh key"));
        }
        let mut selected = self.snapshots()?;
        let count = selected.len();
        match retention {
            Retention::All => {}
            Retention::Latest(n) => {
                selected.drain(..count.saturating_sub(n));
            }
            Retention::Only(ids) => {
                let mut wanted = BTreeSet::new();
                for id in ids {
                    if !wanted.insert(id.0) {
                        return Err(invalid("duplicate retained snapshot"));
                    }
                }
                selected.retain(|info| wanted.remove(&info.id.0));
                if !wanted.is_empty() {
                    return Err(invalid("unknown retained snapshot"));
                }
            }
        }
        if selected.is_empty() {
            return Err(invalid("empty retention selection"));
        }
        let omitted = count - selected.len();
        let mut writer = Repository::init(target, credentials)?;
        writer.set_parity(level);
        let mut mapping = Vec::with_capacity(selected.len());
        let (_, read) = self
            .with_recovery(CheckScope::Repository, None, |source| {
                for info in selected {
                    let saved = writer.import_snapshot(source, info, &mut callback)?;
                    mapping.push((info.id, saved.id));
                    parity::progress(&mut callback, Phase::Compaction, mapping.len() as u64)?;
                }
                Ok(())
            })
            .map_err(|e| e.cause)?;
        finish(
            writer,
            level,
            self.head,
            mapping,
            omitted,
            read.incidents,
            &mut callback,
        )
    }
}

impl<S: WriteStore> RepositoryWriter<S> {
    /// Copy the entire signed history, discard unreachable objects and regenerate
    /// parity in larger groups. The destination alone receives a new checkpoint.
    /// Quiesce all writers before switching locations.
    /// Walk reachable history and verify the new copy. O(bytes visited) plus index and parity
    /// work. Keep a protection map, snapshot mapping and verifier state.
    pub fn compact<T: WriteStore>(&self, target: T) -> Result<(Repository<T>, CompactionReport)> {
        self.compact_with_progress(target, None)
    }
    /// Rebuild reachable history, regroup parity and verify the new copy. O(bytes visited) plus
    /// index and parity work. Retain mappings and reports. Cancellation can leave partial output.
    pub fn compact_with_progress<T: WriteStore>(
        &self,
        target: T,
        mut callback: IntegrityCallback<'_>,
    ) -> Result<(Repository<T>, CompactionReport)> {
        self.distinct_target(&target)?;
        let fresh = || -> Result<()> {
            if self.uncertain
                || self
                    .store
                    .get(&repository::commit_name(self.head.next_sequence()?))?
                    .is_some()
            {
                return Err(invalid("reopen the current publisher before compaction"));
            }
            Ok(())
        };
        fresh()?;
        let snapshots = self.snapshots()?;
        let level = snapshots.iter().map(|i| i.requested_parity).fold(
            self.committed_level()?.max(self.saved_parity()?),
            Parity::max,
        );
        let ids = snapshots.into_iter().map(|s| (s.id, s.id)).collect();
        parity::progress(&mut callback, Phase::Compaction, 0)?;
        let (view, copy) = self.copy_before_regroup(target, &mut callback)?;
        let mut writer =
            RepositoryWriter::from_copy(view, Owner::from_secret(self.authority.secret())?)?;
        // Never sign a different protection directory at the original position.
        let state = writer.state.to_vec();
        writer.commit(state)?;
        parity::progress(&mut callback, Phase::Compaction, 1)?;
        let result = finish(
            writer,
            level,
            self.head,
            ids,
            0,
            copy.incidents,
            &mut callback,
        )?;
        fresh()?;
        Ok(result)
    }
}
