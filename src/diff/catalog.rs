//! Inventory each side independently. Surviving authenticated rows remain useful after
//! an isolated read failure. Never infer absence or uniqueness from a damaged inventory.
use super::*;
use crate::{
    catalog::row,
    index::{CATALOG, Tree},
    record::array,
};
use std::collections::btree_map::Entry;

pub(super) struct Item {
    pub entry: SnapshotEntry,
    pub digest: Id,
    pub metadata: Id,
    pub failed: bool,
}
impl Item {
    fn load<S: ReadStore>(
        file: &VirtualFile<'_, S>,
        entry: &SnapshotEntry,
        mode: DiffMode,
        side: &mut DiffSide,
    ) -> Result<Self> {
        let failed = if mode == DiffMode::Verify
            && let Err(e) = file.verify_all()
        {
            side.issue(Some(entry.snapshot), Some(entry.version), e);
            true
        } else {
            false
        };
        Ok(Self {
            entry: entry.clone(),
            digest: file.expected_digest().0,
            metadata: Digest::of(&file.metadata().metadata)?.0,
            failed,
        })
    }
    pub fn content(&self) -> (u8, u64, Id) {
        (self.entry.kind as u8, self.entry.size, self.digest)
    }
}

pub(super) struct Inventory {
    pub id: SnapshotId,
    pub kind: SnapshotKind,
    pub created: Option<u64>,
    pub entries: BTreeMap<String, Item>,
    pub gap: bool,
    ambiguous: BTreeSet<String>,
}
impl Inventory {
    fn new(id: SnapshotId, kind: SnapshotKind, created: Option<u64>) -> Self {
        Self {
            id,
            kind,
            created,
            entries: BTreeMap::new(),
            gap: false,
            ambiguous: BTreeSet::new(),
        }
    }
    fn add<S: ReadStore>(
        &mut self,
        file: &VirtualFile<'_, S>,
        entry: &SnapshotEntry,
        mode: DiffMode,
        side: &mut DiffSide,
    ) -> Result<()> {
        if entry.snapshot != self.id
            || (entry.kind == EntryKind::Stream) != (self.kind == SnapshotKind::Streams)
        {
            return Err(invalid("wrong snapshot membership"));
        }
        if self.created.is_some()
            && self.kind == SnapshotKind::Tree
            && let Some((parent, _)) = entry.name.rsplit_once('/')
            && self.entries.get(parent).map(|i| i.entry.kind) != Some(EntryKind::Directory)
        {
            // A damaged parent does not invalidate this separately authenticated
            // member. It does rule out a complete tree and any rename inference.
            self.gap = true;
            side.issue(
                Some(self.id),
                Some(entry.version),
                invalid("missing snapshot parent"),
            );
        }
        if self.ambiguous.contains(&entry.name) {
            return Err(invalid("ambiguous name"));
        }
        match self.entries.entry(entry.name.clone()) {
            Entry::Vacant(slot) => {
                slot.insert(Item::load(file, entry, mode, side)?);
            }
            Entry::Occupied(slot) => {
                self.ambiguous.insert(slot.remove_entry().0);
                return Err(invalid("duplicate snapshot entry"));
            }
        }
        Ok(())
    }
}

// Catalog header and member keys are immutable in V3. In a damaged scan walk the
// surviving signed index branches and reject conflicting values for the same key.
fn rows<S: ReadStore>(
    tree: &Tree,
    repo: &Repository<S>,
    sequence: u64,
    side: &mut DiffSide,
    snapshot: Option<SnapshotId>,
) -> BTreeMap<Id, crypto::Plain> {
    let start = row(sequence, 0);
    let prefix = sequence.to_be_bytes();
    let mut found = BTreeMap::new();
    let result = tree.scan(&repo.store, Some(start), |k, v| {
        if k[..8] != prefix {
            return Ok(false);
        }
        found.insert(k, zeroize::Zeroizing::new(v.to_vec()));
        Ok(true)
    });
    if let Err(e) = result {
        side.issue(snapshot, None, e);
        let mut seen = BTreeSet::new();
        let mut conflicts = BTreeSet::new();
        for &(_, run) in &tree.root.runs {
            tree.salvage(&repo.store, run, &mut seen, |result| {
                if let Ok((k, v)) = result
                    && k > start
                    && k[..8] == prefix
                    && !conflicts.contains(&k)
                {
                    if found.get(&k).is_some_and(|prev| prev != &v) {
                        conflicts.insert(k);
                        found.remove(&k);
                    } else {
                        found.insert(k, v);
                    }
                }
            });
        }
    }
    found
}

fn full<S: ReadStore>(
    repo: &Repository<S>,
    select: Option<SnapshotId>,
    mode: DiffMode,
    side: &mut DiffSide,
    mut emit: impl FnMut(Inventory) -> Result<()>,
) -> Result<()> {
    let tree = Tree::new(repo, CATALOG)?;
    let session = repo.read_session(ReadOptions::default())?;
    let headers = match select {
        Some(id) => vec![repo.snapshot_info_raw(id)?],
        None => rows(&tree, repo, 0, side, None)
            .into_iter()
            .filter_map(
                |(key, value)| match SnapshotInfo::parse(key, &value, repo.head.sequence) {
                    Ok(info) => Some(info),
                    Err(e) => {
                        side.issue(None, None, e);
                        None
                    }
                },
            )
            .collect(),
    };
    for info in headers {
        if select.is_some() {
            side.selected = Some(info);
        }
        let id = info.id;
        let seq = id.sequence();
        let mut inv = Inventory::new(id, info.kind, Some(info.created_unix_seconds));
        let before = side.issues.len();
        let entries = rows(&tree, repo, seq, side, Some(id));
        if entries.len() as u64 != info.entries {
            side.issue(Some(id), None, invalid("incomplete snapshot catalog"));
        }
        inv.gap = side.issues.len() != before;
        for (key, value) in entries {
            let ordinal = u64::from_be_bytes(array(&key[8..16])?);
            let version = array::<32>(&value);
            let version = match version {
                Ok(v) if ordinal != 0 && ordinal <= info.entries && key == row(seq, ordinal) => v,
                _ => {
                    inv.gap = true;
                    side.issue(Some(id), None, invalid("invalid snapshot row"));
                    continue;
                }
            };
            let result = session.open_file(version).and_then(|file| {
                let entry = file
                    .metadata()
                    .entry
                    .as_ref()
                    .ok_or_else(|| invalid("missing snapshot membership"))?;
                inv.add(&file, entry, mode, side)
            });
            if let Err(e) = result {
                inv.gap = true;
                side.issue(Some(id), Some(version), e);
            }
        }
        emit(inv)?;
    }
    Ok(())
}

fn scoped<S: ReadStore>(
    reader: &Reader<S>,
    grants: &[u64],
    select: Option<SnapshotId>,
    mode: DiffMode,
    side: &mut DiffSide,
    mut emit: impl FnMut(Inventory) -> Result<()>,
) -> Result<()> {
    side.restricted = true;
    let mut books = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut gap = false;
    for &grant in grants {
        let result = reader
            .read_session(grant, ReadOptions::default())
            .and_then(|session| {
                session.versions(None, |version| {
                    if seen.contains(&version) {
                        return Ok(true);
                    }
                    let result = session.open_file(version).and_then(|file| {
                        let Some(entry) = &file.metadata().entry else {
                            return Ok(());
                        };
                        let id = entry.snapshot;
                        if select.is_some_and(|wanted| wanted != id) {
                            return Ok(());
                        }
                        let kind = if entry.kind == EntryKind::Stream {
                            SnapshotKind::Streams
                        } else {
                            SnapshotKind::Tree
                        };
                        books
                            .entry(id.0)
                            .or_insert_with(|| Inventory::new(id, kind, None))
                            .add(&file, entry, mode, side)
                    });
                    match result {
                        Ok(()) => {
                            seen.insert(version);
                        }
                        Err(cause) => {
                            gap = true;
                            side.issues.push(DiffIssue {
                                snapshot: None,
                                version: Some(version),
                                grant: Some(grant),
                                cause,
                            });
                        }
                    }
                    Ok(true)
                })
            });
        if let Err(cause) = result {
            gap = true;
            side.issues.push(DiffIssue {
                snapshot: None,
                version: None,
                grant: Some(grant),
                cause,
            });
        }
    }
    for mut inv in books.into_values() {
        inv.gap = gap;
        emit(inv)?;
    }
    Ok(())
}

impl<S: ReadStore> DiffView<'_, S> {
    pub(super) fn inventory(
        &self,
        select: Option<SnapshotId>,
        mode: DiffMode,
        emit: impl FnMut(Inventory) -> Result<()>,
    ) -> Result<DiffSide> {
        let mut side = DiffSide::default();
        match self {
            Self::Repository(repo) => {
                let (_, report) = repo
                    .with_recovery(CheckScope::Tree, None, |view| {
                        full(view, select, mode, &mut side, emit)
                    })
                    .map_err(|e| e.cause)?;
                side.integrity(report);
            }
            Self::Granted(reader, grants) => scoped(reader, grants, select, mode, &mut side, emit)?,
        }
        Ok(side)
    }
    pub(super) fn one(&self, id: SnapshotId, mode: DiffMode) -> Result<(Inventory, DiffSide)> {
        let mut book = None;
        let side = self.inventory(Some(id), mode, |inv| {
            book = Some(inv);
            Ok(())
        })?;
        // A delivery need not expose even one member of a requested snapshot.
        let inv = book.unwrap_or_else(|| {
            let mut inv = Inventory::new(id, SnapshotKind::Tree, None);
            inv.gap = !side.issues.is_empty();
            inv
        });
        Ok((inv, side))
    }
}
