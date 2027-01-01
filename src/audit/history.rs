//! Historical runs include superseded checkpoints. A sorted join of the
//! latest signed change and current row detects omitted and introduced keys.
use super::*;
use crate::{browse::AuditSort, repository::required};
use std::{collections::BTreeSet, sync::Mutex};

fn shape(table: usize, key: Id, value: &[u8], head: u64) -> Result<()> {
    match table {
        VERSIONS => {
            pack::Reference::parse(value)?;
            if pack::version(value)? != key {
                return Err(invalid("wrong indexed version"));
            }
        }
        BLOCKS => {
            pack::Reference::parse(value)?;
        }
        access::RIGHTS => {
            if value != [1] && (value.len() != 8 || value == [0; 8]) {
                return Err(invalid("invalid permission record"));
            }
        }
        resume::OPS => {
            let [op, value] = decode(value, 30)?;
            let _: Id = array(op)?;
            let _: Id = array(value)?;
        }
        CATALOG => {
            if key == [0; 32] {
                catalog::policy(value, head)?;
            } else if key[..8] == [0; 8] {
                SnapshotInfo::parse(key, value, head)?;
            } else {
                let seq = u64::from_be_bytes(array(&key[..8])?);
                if seq < 2 || seq > head || key[8..16] == [0; 8] || key[16..] != [0; 16] {
                    return Err(invalid("bad catalog position"));
                }
                let _: Id = array(value)?;
            }
        }
        _ => return Err(invalid("unknown index")),
    }
    Ok(())
}
pub(super) fn metadata<S: ReadStore>(repo: &Repository<S>, r: &mut AuditReport) -> Result<()> {
    let tables = Tree::all(&repo.owner, Roots::parse(&repo.state)?)?;
    let mut proof =
        browse::CatalogProof::read(&repo.store, &tables[CATALOG], repo.head.sequence, || Ok(()))?;
    verify::ordered_versions(&repo.store, &tables[VERSIONS], |id, cap| {
        let m = Manifest::load(&repo.store, &repo.head.repository, id, cap, None)?;
        if let Some(e) = &m.info.entry {
            proof.manifest(e)?
        }
        version(&repo.store, &repo.head.repository, m, r)
    })?;
    r.snapshots = proof.finish(repo.store.local_root(), repo.head.sequence)?;
    if r.target == AuditTarget::Metadata && r.options.level != AuditLevel::Structure {
        check(repo, r)?;
    }
    Ok(())
}

fn proof(table: usize, key: Id, sequence: u64, delta: u64, value: &[u8]) -> Result<Vec<u8>> {
    let mut row = vec![table as u8];
    row.extend(key);
    row.extend(sequence.to_be_bytes());
    row.extend(delta.to_be_bytes());
    row.extend(hash(value, None)?);
    Ok(row)
}
fn compare(sort: AuditSort) -> Result<()> {
    let mut last = None;
    let mut unmatched = None;
    sort.finish(|row| {
        let key: [u8; 33] = array(&row[..33])?;
        let current = row[33..49] == [0; 16];
        let digest: Id = array(&row[49..])?;
        if last != Some(key) {
            if unmatched.is_some() || !current {
                return Err(invalid("missing index row or signed change"));
            }
            last = Some(key);
            unmatched = Some(digest);
        } else if current || unmatched.take().is_some_and(|expected| digest != expected) {
            return Err(invalid("index disagrees with signed changes"));
        }
        Ok(())
    })?;
    if unmatched.is_some() {
        return Err(invalid("unexplained index row"));
    }
    Ok(())
}
pub(super) fn check<S: ReadStore>(repo: &Repository<S>, r: &mut AuditReport) -> Result<()> {
    let deep = r.options.level != AuditLevel::Structure;
    let indexes = r.target != AuditTarget::Journal;
    let journal = r.target != AuditTarget::Indexes;
    let tables = Tree::all(&repo.owner, Roots::parse(&repo.state)?)?;
    let mut previous = BTreeSet::new();
    let mut join = (deep && indexes).then(|| AuditSort::new(repo.store.local_root()));
    repo.history_from(repo.head, |pin, root| {
        let mut current = BTreeSet::new();
        if deep && journal && !root.delivery.is_empty() {
            let [aad, _, _] = decode(&root.delivery, 23)?;
            let [repository, _, _, sequence] = decode(aad, 22)?;
            if repository != pin.repository || sequence != pin.sequence.to_be_bytes() {
                return Err(invalid("unrelated grant"));
            }
            let name = access::mailbox(&root.delivery)?;
            if required(&repo.store, &name)? != *root.delivery
                && repo.store.repair_object(
                    crate::audit::Repair,
                    &name,
                    invalid("damaged delivery"),
                )? != *root.delivery
            {
                return Err(invalid("unexpected delivery"));
            }
        }
        for (i, t) in root.indexes.0.into_iter().enumerate() {
            if indexes {
                for (_, id) in t.runs {
                    current.insert((i, id));
                    if !(previous.contains(&(i, id)) || deep && t.changes.contains(&id)) {
                        tables[i].visit_pages(&repo.store, id, &mut |k, v| {
                            shape(i, k, v, pin.sequence)
                        })?;
                    }
                }
            }
            if deep {
                for (j, id) in t.changes.into_iter().enumerate() {
                    tables[i].visit_pages(&repo.store, id, &mut |k, v| {
                        shape(i, k, v, pin.sequence)?;
                        if let Some(sort) = &mut join {
                            sort.push(proof(i, k, !pin.sequence, !(j as u64), v)?)?;
                        }
                        Ok(())
                    })?;
                }
            }
        }
        previous = current;
        if deep && journal {
            recovery::inventory(&repo.store, root.indexes.1, |_, _, _| Ok(()))?;
        }
        r.publications += 1;
        Ok(true)
    })?;
    if indexes {
        for (i, tree) in tables.iter().enumerate() {
            tree.scan(&repo.store, None, |k, v| {
                shape(i, k, v, repo.head.sequence)?;
                if let Some(sort) = &mut join {
                    sort.push(proof(i, k, 0, 0, v)?)?
                }
                r.index_rows += 1;
                Ok(true)
            })?;
        }
    }
    if let Some(sort) = join {
        compare(sort)?
    }
    Ok(())
}

/// Physical names compared with signed V5 references. Auxiliary names include
/// protection and navigation data. Unreferenced names are never deletion evidence.
#[derive(Debug, Default)]
pub struct InventoryReport {
    pub snapshot: Option<Snapshot>,
    pub location: Id,
    pub visible: u64,
    pub matched: u64,
    pub missing_from_listing: u64,
    pub unreferenced: u64,
    pub auxiliary: u64,
    pub unknown: u64,
    pub incomplete: Option<io::ErrorKind>,
}
struct Names<'a> {
    source: &'a dyn ReadStore,
    names: Mutex<AuditSort>,
}
impl Names<'_> {
    fn record(&self, name: &str, visible: bool) -> Result<()> {
        let mut row = hash(name.as_bytes(), None)?.to_vec();
        row.push(visible as u8);
        self.names
            .lock()
            .map_err(|_| invalid("inventory poisoned"))?
            .push(row)
    }
}
impl ReadStore for Names<'_> {
    fn location(&self) -> Result<Id> {
        self.source.location()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.record(name, false)?;
        self.source.get(name)
    }
}
impl<S: ReadStore> Repository<S> {
    /// Compare a physical listing with the signed history without downloading pack bodies.
    /// O(n log(n+1)) name sorting with encrypted spill, bounded batches and page cursors.
    /// Check incomplete before interpreting differences. No data is deleted.
    pub fn audit_inventory(&self) -> Result<InventoryReport> {
        let mut report = InventoryReport {
            snapshot: Some(self.head),
            location: self.store.location()?,
            ..Default::default()
        };
        let repo = self.on_store(Names {
            source: &self.store,
            names: Mutex::new(AuditSort::new(self.store.local_root())),
        })?;
        let tables = Tree::all(&repo.owner, Roots::default())?;
        let mut previous = BTreeSet::new();
        repo.history_from(repo.head, |_, root| {
            if !root.delivery.is_empty() {
                repo.store
                    .record(&access::mailbox(&root.delivery)?, false)?;
            }
            let mut current = BTreeSet::new();
            for (i, t) in root.indexes.0.into_iter().enumerate() {
                for id in t.runs.into_iter().map(|(_, id)| id).chain(t.changes) {
                    if current.insert((i, id)) && !previous.contains(&(i, id)) {
                        tables[i].visit_pages(&repo.store, id, &mut |_, _| Ok(()))?;
                    }
                }
            }
            previous = current;
            recovery::inventory(&repo.store, root.indexes.1, |id, _, _| {
                repo.store.record(&pack::name(&id), false)
            })?;
            Ok(true)
        })?;
        let names = &repo.store;
        if let Err(e) = self.store.visit_names(&mut |name| {
            report.visible += 1;
            match name.as_bytes().first() {
                Some(b'c' | b'g' | b'o' | b'p') if disk::check_name(name).is_ok() => {
                    names.record(name, true)?
                }
                Some(b'b' | b'q' | b'k' | b'y' | b'i' | b'j') => report.auxiliary += 1,
                _ => report.unknown += 1,
            }
            Ok(())
        }) {
            report.incomplete = Some(e.kind());
            return Ok(report);
        }
        let mut previous = None;
        let mut expected = false;
        repo.store
            .names
            .into_inner()
            .map_err(|_| invalid("inventory poisoned"))?
            .finish(|row| {
                let key: Id = array(&row[..32])?;
                if previous != Some(key) {
                    report.missing_from_listing += u64::from(expected);
                    previous = Some(key);
                    expected = false;
                }
                if row[32] == 0 {
                    expected = true
                } else if expected {
                    report.matched += 1;
                    expected = false
                } else {
                    report.unreferenced += 1
                }
                Ok(())
            })?;
        report.missing_from_listing += u64::from(expected);
        if self.store.location()? != report.location {
            return Err(invalid("changed inventory source"));
        }
        Ok(report)
    }
}
