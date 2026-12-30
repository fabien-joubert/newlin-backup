//! An encrypted, ordered index of user snapshots. Journal entries for
//! permissions and maintenance never insert a catalog header.
use crate::{
    index::{CATALOG, Tree},
    record::{array, decode, encode},
    *,
};
use std::{
    collections::{BTreeMap, VecDeque},
    io::Write,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

/// The full identifier of a user backup, combining a sequence and a random suffix.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SnapshotId(pub Id);
impl SnapshotId {
    pub(crate) fn new(sequence: u64) -> Self {
        let mut bytes = crypto::random_id();
        bytes[..8].copy_from_slice(&sequence.to_be_bytes());
        Self(bytes)
    }
    /// Decode the big-endian journal sequence from the first eight bytes in O(1). Keep the full
    /// ID for selection.
    pub fn sequence(self) -> u64 {
        u64::from_be_bytes(self.0[..8].try_into().expect("fixed ID width"))
    }
}

/// How to restore a snapshot, as a directory tree or as named streams.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum SnapshotKind {
    Tree = 1,
    Streams = 2,
}

/// A user backup’s identity, type, requested parity, creation time and entry count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SnapshotInfo {
    pub id: SnapshotId,
    pub kind: SnapshotKind,
    /// Intent recorded before finalizing parity, not a protection receipt.
    pub requested_parity: Parity,
    pub created_unix_seconds: u64,
    pub entries: u64,
}

// Header rows (0, sequence) sort before all version rows (sequence, ordinal).
pub(crate) fn row(sequence: u64, ordinal: u64) -> Id {
    let mut key = [0; 32];
    key[..8].copy_from_slice(&sequence.to_be_bytes());
    key[8..16].copy_from_slice(&ordinal.to_be_bytes());
    key
}
impl SnapshotInfo {
    pub(crate) fn insert(self, tree: &mut Tree, store: &impl WriteStore) -> Result<()> {
        let flags = [self.kind as u8, self.requested_parity.percent()];
        tree.insert(
            store,
            row(0, self.id.sequence()),
            Zeroizing::new(encode(
                43,
                &[
                    &self.id.0,
                    &flags[..if self.requested_parity == Parity::Off {
                        1
                    } else {
                        2
                    }],
                    &self.created_unix_seconds.to_be_bytes(),
                    &self.entries.to_be_bytes(),
                ],
            )),
        )
    }
    pub(crate) fn parse(key: Id, value: &[u8], head: u64) -> Result<Self> {
        let [id, kind, created, entries] = decode(value, 43)?;
        let id = SnapshotId(array(id)?);
        if id.sequence() < 2 || id.sequence() > head || key != row(0, id.sequence()) {
            return Err(invalid("invalid snapshot header"));
        }
        let entries = u64::from_be_bytes(array(entries)?);
        let (kind, requested_parity) = match kind {
            [kind] => (*kind, Parity::Off),
            [kind, rate] => (*kind, Parity::active(*rate)?),
            _ => return Err(invalid("invalid snapshot flags")),
        };
        let kind = match kind {
            1 => SnapshotKind::Tree,
            2 if entries > 0 => SnapshotKind::Streams,
            _ => return Err(invalid("invalid snapshot kind")),
        };
        Ok(Self {
            id,
            kind,
            requested_parity,
            created_unix_seconds: u64::from_be_bytes(array(created)?),
            entries,
        })
    }
    fn resolve(
        &self,
        session: &ReadSession<'_, impl ReadStore>,
        names: &mut BTreeMap<String, EntryKind>,
        key: Id,
        value: &[u8],
    ) -> Result<SnapshotEntry> {
        if key != row(self.id.sequence(), names.len() as u64 + 1) {
            return Err(invalid("out of order snapshot entry"));
        }
        let file = session.open_file(array(value)?)?;
        let entry = file
            .metadata()
            .entry
            .as_ref()
            .ok_or_else(|| invalid("missing snapshot entry"))?;
        if entry.snapshot != self.id
            || (entry.kind == EntryKind::Stream) != (self.kind == SnapshotKind::Streams)
        {
            return Err(invalid("invalid snapshot membership"));
        }
        if self.kind == SnapshotKind::Tree
            && let Some((parent, _)) = entry.name.rsplit_once('/')
            && names.get(parent) != Some(&EntryKind::Directory)
        {
            return Err(invalid("missing snapshot parent"));
        }
        if names.insert(entry.name.clone(), entry.kind).is_some() {
            return Err(invalid("duplicate snapshot entry"));
        }
        Ok(entry.clone())
    }
}

/// The role of one entry in a snapshot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum EntryKind {
    Directory = 1,
    File = 2,
    Stream = 3,
}

/// Relative path or application stream identifier. The entry is encrypted
/// inside its own manifest, never shared by granting access to a sibling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub snapshot: SnapshotId,
    pub version: Id,
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub(crate) fn descriptor(
    kind: EntryKind,
    name: &str,
    modified: Option<SystemTime>,
) -> Result<Vec<u8>> {
    validate_name(kind, name)?;
    let timestamp = match modified {
        None => Vec::new(),
        Some(time) => {
            let nanos = match time.duration_since(UNIX_EPOCH) {
                Ok(d) => d.as_nanos() as i128,
                Err(e) => -(e.duration().as_nanos() as i128),
            };
            nanos.to_be_bytes().to_vec()
        }
    };
    Ok(encode(41, &[&[kind as u8], name.as_bytes(), &timestamp]))
}

fn validate_name(kind: EntryKind, name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 4096 || name.contains('\0') {
        return Err(invalid("invalid snapshot entry name"));
    }
    if kind != EntryKind::Stream {
        filesystem::validate_path(name)?;
    }
    Ok(())
}
impl SnapshotEntry {
    pub(crate) fn decode(context: &[u8], version: Id, size: u64) -> Result<Option<Self>> {
        if context.is_empty() {
            return Ok(None);
        }
        let [id, details] = decode(context, 40)?;
        let snapshot = SnapshotId(array(id)?);
        let [kind, name, stamp] = decode(details, 41)?;
        let kind = match kind {
            [1] if size == 0 => EntryKind::Directory,
            [2] => EntryKind::File,
            [3] => EntryKind::Stream,
            _ => return Err(invalid("invalid entry kind or size")),
        };
        let name = std::str::from_utf8(name).map_err(|_| invalid("invalid entry name encoding"))?;
        validate_name(kind, name)?;
        let modified = if kind == EntryKind::Stream && stamp.is_empty() {
            None
        } else {
            if kind == EntryKind::Stream {
                return Err(invalid("unexpected stream timestamp"));
            }
            let n = i128::from_be_bytes(array(stamp)?);
            let ns = n.unsigned_abs();
            let secs =
                u64::try_from(ns / 1_000_000_000).map_err(|_| invalid("timestamp overflow"))?;
            let d = Duration::new(secs, (ns % 1_000_000_000) as u32);
            Some(
                if n < 0 {
                    UNIX_EPOCH.checked_sub(d)
                } else {
                    UNIX_EPOCH.checked_add(d)
                }
                .ok_or_else(|| invalid("timestamp out of range"))?,
            )
        };
        Ok(Some(Self {
            snapshot,
            version,
            name: name.to_owned(),
            kind,
            size,
            modified,
        }))
    }
}

// A configuration publication doesn't create an empty user snapshot.
// The zero row is reserved for the latest explicit policy change.
fn policy(value: &[u8], head: u64) -> Result<(u64, Parity)> {
    let [seq, rate] = decode(value, 50)?;
    let seq = u64::from_be_bytes(array(seq)?);
    if seq < 2 || seq > head {
        return Err(invalid("invalid policy position"));
    }
    let [rate] = array(rate)?;
    Ok((
        seq,
        if rate == 0 {
            Parity::Off
        } else {
            Parity::active(rate)?
        },
    ))
}

impl<S: WriteStore> RepositoryWriter<S> {
    /// Persist a policy immediately, without a backup. The next backup creates
    /// protection. Use protect() as well to cover existing data immediately.
    /// Compare the saved setting, then append at most one policy row. O(1) new rows plus a
    /// possible header scan and index merges, using one cursor per run.
    pub fn configure_parity(&mut self, level: Parity) -> Result<()> {
        self.ready()?;
        if self.saved_parity()? != level {
            let seq = self.head.next_sequence()?;
            let mut roots = crate::index::Roots::parse(&self.state)?;
            let mut catalog = roots.take_tree(&self.owner, CATALOG)?;
            catalog.insert(
                &self.store,
                row(0, 0),
                Zeroizing::new(encode(50, &[&seq.to_be_bytes(), &[level.percent()]])),
            )?;
            catalog.flush(&self.store)?;
            roots.0[CATALOG] = catalog.root;
            self.commit(roots.bytes())?;
        }
        self.parity = level;
        Ok(())
    }
}

impl<S: ReadStore> Repository<S> {
    /// The last committed setting, including an interrupted protection attempt.
    /// Try two indexed keys before falling back to a header scan. O(rows + runs × snapshots)
    /// worst-case scan, one cursor per run.
    pub fn saved_parity(&self) -> Result<Parity> {
        self.read_recovering(|repo| repo.policy_raw())
    }
    pub(crate) fn policy_raw(&self) -> Result<Parity> {
        let catalog = Tree::new(self, CATALOG)?;
        let key = row(0, self.head.sequence);
        if let Some(value) = catalog.get(&self.store, &key)? {
            return Ok(SnapshotInfo::parse(key, &value, self.head.sequence)?.requested_parity);
        }
        let (seq, level) = catalog
            .get(&self.store, &row(0, 0))?
            .map(|v| policy(&v, self.head.sequence))
            .transpose()?
            .unwrap_or((0, Parity::Off));
        if seq == self.head.sequence {
            return Ok(level);
        }
        Ok(self
            .latest_raw()?
            .filter(|i| i.id.sequence() > seq)
            .map_or(level, |i| i.requested_parity))
    }
    fn headers(&self, mut visit: impl FnMut(SnapshotInfo)) -> Result<()> {
        Tree::new(self, CATALOG)?.scan(&self.store, Some(row(0, 0)), |key, value| {
            if key[..8] != [0; 8] {
                return Ok(false);
            }
            visit(SnapshotInfo::parse(key, value, self.head.sequence)?);
            Ok(true)
        })
    }

    /// Ordered by publication, oldest first, regardless of clock drift.
    /// Merge catalog headers in O(rows + runs × snapshots) work. Keep one cursor per run and
    /// O(snapshots) results.
    pub fn snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        self.read_recovering(|repo| repo.snapshots_raw())
    }
    pub(crate) fn snapshots_raw(&self) -> Result<Vec<SnapshotInfo>> {
        let mut found = Vec::new();
        self.headers(|info| found.push(info))?;
        Ok(found)
    }

    /// Return the last visible backup or None. Scan all headers in O(rows + runs × snapshots)
    /// work with one cursor per run and one retained header.
    pub fn latest(&self) -> Result<Option<SnapshotInfo>> {
        self.read_recovering(|repo| repo.latest_raw())
    }
    pub(crate) fn latest_raw(&self) -> Result<Option<SnapshotInfo>> {
        let mut latest = None;
        self.headers(|info| latest = Some(info))?;
        Ok(latest)
    }

    /// Look up the sequence and compare the entire ID, including its random suffix. O(runs × tree
    /// height) page probes and one descent path.
    pub fn snapshot_info(&self, id: SnapshotId) -> Result<SnapshotInfo> {
        self.read_recovering(|repo| repo.snapshot_info_raw(id))
    }
    pub(crate) fn snapshot_info_raw(&self, id: SnapshotId) -> Result<SnapshotInfo> {
        let key = row(0, id.sequence());
        let value = Tree::new(self, CATALOG)?
            .get(&self.store, &key)?
            .ok_or_else(|| invalid("unknown snapshot"))?;
        let info = SnapshotInfo::parse(key, &value, self.head.sequence)?;
        if info.id != id {
            return Err(invalid("different snapshot at this sequence"));
        }
        Ok(info)
    }

    /// Resolve only entries explicitly included in this backup.
    /// Merge rows and check manifests and names. For n entries, add n index lookups and O(n
    /// log(n+1)) name comparisons to the scan. Keep O(n + name bytes) entry data.
    pub fn entries(&self, id: SnapshotId) -> Result<Vec<SnapshotEntry>> {
        self.read_recovering(|repo| repo.entries_raw(id))
    }
    pub(crate) fn entries_raw(&self, id: SnapshotId) -> Result<Vec<SnapshotEntry>> {
        let info = self.snapshot_info_raw(id)?;
        let session = self.read_session(ReadOptions::default())?;
        let mut result = Vec::new();
        let mut names = BTreeMap::new();
        let seq = id.sequence();
        Tree::new(self, CATALOG)?.scan(&self.store, Some(row(seq, 0)), |key, value| {
            if key[..8] != seq.to_be_bytes() {
                return Ok(false);
            }
            result.push(info.resolve(&session, &mut names, key, value)?);
            Ok(true)
        })?;
        if info.entries != result.len() as u64 {
            return Err(invalid("incomplete snapshot catalog"));
        }
        Ok(result)
    }

    /// Resolve the name against every entry before verifying the selected bytes. O(n log(n+1))
    /// comparisons and n lookups for n entries, O(bytes) decoding. Keep names and block buffers.
    pub fn restore_stream(&self, id: SnapshotId, name: &str, out: impl Write) -> Result<FileInfo> {
        self.restore_stream_with_report(id, name, out, None)
            .map(|r| r.0)
            .map_err(|e| e.cause)
    }
    pub(crate) fn restore_stream_raw(
        &self,
        id: SnapshotId,
        name: &str,
        out: impl Write,
    ) -> Result<FileInfo> {
        let entry = self
            .entries_raw(id)?
            .into_iter()
            .find(|e| e.kind == EntryKind::Stream && e.name == name)
            .ok_or_else(|| invalid("unknown snapshot stream"))?;
        self.restore_raw(entry.version, out, Parallelism::default())
    }

    pub(crate) fn verify_catalog(
        &self,
        tree: &Tree,
        mut progress: impl FnMut() -> Result<()>,
    ) -> Result<(u64, u64)> {
        // Headers sort first. Consume the matching groups in the same scan,
        // retaining names for just the current snapshot.
        let session = self.read_session(ReadOptions::default())?;
        let mut pending = VecDeque::new();
        let mut names = BTreeMap::new();
        let (mut count, mut entries) = (0, 0);
        tree.scan(&self.store, None, |key, value| {
            if key == row(0, 0) {
                policy(value, self.head.sequence)?;
            } else if key[..8] == [0; 8] {
                let info = SnapshotInfo::parse(key, value, self.head.sequence)?;
                count += 1;
                if info.entries > 0 {
                    pending.push_back(info);
                }
            } else {
                let info = pending
                    .front()
                    .ok_or_else(|| invalid("unreferenced catalog entry"))?;
                info.resolve(&session, &mut names, key, value)?;
                entries += 1;
                if names.len() as u64 == info.entries {
                    pending.pop_front();
                    names.clear();
                }
            }
            progress()?;
            Ok(true)
        })?;
        if !pending.is_empty() {
            return Err(invalid("incomplete snapshot catalog"));
        }
        Ok((count, entries))
    }
}

impl<S: ReadStore> Reader<S> {
    /// Reconstruct the granted projection from capabilities alone, including
    /// on a host without any previous catalog. Unrelated names stay private.
    /// Resolve each granted manifest in a scoped session. O(g log(g+1)) map work plus g manifest
    /// reads for g capabilities. Retain capabilities and names.
    pub fn entries(&self, ordinal: u64) -> Result<Vec<SnapshotEntry>> {
        let session = self.read_session(ordinal, ReadOptions::default())?;
        let mut entries = Vec::new();
        session.versions(None, |version| {
            if let Some(entry) = &session.open_file(version)?.metadata().entry {
                entries.push(entry.clone());
            }
            Ok(true)
        })?;
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_paths_are_rejected_when_reading_a_manifest() {
        let context = |name: &str| {
            let descriptor = encode(41, &[&[2], name.as_bytes(), &[0; 16]]);
            encode(40, &[&[1; 32], &descriptor])
        };
        for path in [
            "",
            ".",
            "..",
            "a/../outside",
            "/absolute",
            "a//b",
            "C:/file",
            r"dir\file",
            "nul.txt",
            "a/COM1",
            "x:alt",
            "foo/.hidden.",
            "a/b ",
        ] {
            assert!(
                SnapshotEntry::decode(&context(path), [2; 32], 0).is_err(),
                "{path:?}"
            );
        }
        assert!(SnapshotEntry::decode(&context("safe/.hidden"), [2; 32], 0).is_ok());
    }
}
