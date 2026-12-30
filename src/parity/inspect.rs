//! Signed promises and present-day physical evidence have different lifetimes.
use super::*;
use crate::index::{CATALOG, Tree};

/// The strongest signed coverage found for a backup and the position it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtectionCoverage {
    pub backup: SnapshotId,
    pub requested: Parity,
    /// Highest signed rate observed at or after this backup on its own chain.
    pub confirmed: Parity,
    pub through: Option<Snapshot>,
}
impl ProtectionCoverage {
    /// Compare signed coverage to the requested rate in O(1). No physical inspection is
    /// performed.
    pub fn incomplete(&self) -> bool {
        self.confirmed < self.requested
    }
}

/// Zero-based group in the report's selected directory. One unit can hold many objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupMargin {
    pub index: usize,
    pub missing_units: usize,
    pub valid_checks: usize,
}
impl GroupMargin {
    /// Subtract missing data units from valid checks in O(1). A negative result indicates a
    /// deficit for this group.
    pub fn remaining(&self) -> i32 {
        self.valid_checks as i32 - self.missing_units as i32
    }
}

pub(super) fn group<'a>(
    store: &dyn ReadStore,
    g: &'a Group,
    index: usize,
    observer: &mut Observer<'_>,
) -> Result<Vec<&'a Object>> {
    let mut missing = Vec::new();
    let mut margin = GroupMargin {
        index,
        missing_units: 0,
        valid_checks: 0,
    };
    for unit in &g.units {
        let before = missing.len();
        for obj in unit {
            if read::available(&[store], obj, observer)?.is_none() {
                missing.push(obj);
            }
        }
        margin.missing_units += usize::from(before != missing.len());
    }
    for obj in g.check_shards() {
        margin.valid_checks += usize::from(read::available(&[store], &obj, observer)?.is_some());
    }
    observer.report.margins.push(margin);
    observer.report.checked_groups += 1;
    observer.send(IntegrityEvent::GroupChecked(observer.report.checked_groups))?;
    Ok(missing)
}

impl<S: ReadStore> Repository<S> {
    pub(super) fn coverage(
        &self,
        dirs: &dyn ReadStore,
        mut backups: Vec<SnapshotInfo>,
        only_gaps: bool,
    ) -> Result<Vec<ProtectionCoverage>> {
        let mut results = Vec::new();
        let mut best = Parity::Off;
        let mut through = None;
        let max = backups
            .iter()
            .map(|b| b.requested_parity)
            .max()
            .unwrap_or_default();
        if backups.is_empty() {
            return Ok(results);
        }
        self.history_from(self.head, |pin, _| {
            if (!only_gaps || best < max)
                && let Some(d) = Directory::at(dirs, &self.owner, pin.sequence)?
            {
                if d.head != pin {
                    return Err(invalid("unrelated protection history"));
                }
                if d.level > best {
                    best = d.level;
                    through = Some(pin);
                }
            }
            if let Some(b) = backups.last()
                && b.id.sequence() == pin.sequence
            {
                let item = ProtectionCoverage {
                    backup: b.id,
                    requested: b.requested_parity,
                    confirmed: best,
                    through,
                };
                if !only_gaps || item.incomplete() {
                    results.push(item);
                }
                backups.pop();
            }
            Ok(!backups.is_empty() && (!only_gaps || best < max))
        })?;
        results.reverse();
        Ok(results)
    }
    pub(crate) fn previous_coverage(&self) -> Result<Option<ProtectionCoverage>> {
        let key = crate::catalog::row(0, self.head.sequence);
        let last = match Tree::new(self, CATALOG)?.get(&self.store, &key)? {
            Some(value) => Some(SnapshotInfo::parse(key, &value, self.head.sequence)?),
            None => self.latest_raw()?,
        };
        let Some(info) = last.filter(|b| b.requested_parity != Parity::Off) else {
            return Ok(None);
        };
        Ok(self.coverage(&self.store, vec![info], false)?.pop())
    }
    /// Recompute outstanding requests without a saved token or local cache.
    /// This authenticates directory signatures, not continued shard availability.
    /// Merge headers and walk history backwards. O(publications + catalog scan) work and
    /// O(snapshots) retained headers and gaps.
    pub fn protection_gaps(&self) -> Result<Vec<ProtectionCoverage>> {
        self.coverage(&self.store, self.snapshots_raw()?, true)
    }
    /// Re-read all units of the groups touching the selected file versions.
    /// A group absent from the returned margins has no measured tolerance.
    /// Trace references before reading whole groups. O(bytes visited) plus ordered map lookups.
    /// Keep the protection map, selected pack names and measured margins.
    pub fn inspect_versions(
        &self,
        versions: &[Id],
        callback: IntegrityCallback<'_>,
    ) -> std::result::Result<IntegrityReport, IntegrityError> {
        let mut observer = Observer::new(self.head, CheckScope::Groups, callback);
        let result = (|| {
            if versions.is_empty() {
                return Err(invalid("empty inspection selection"));
            }
            observer.report.inspection =
                Some((self.store.location()?, std::time::SystemTime::now()));
            let c = Catalog::find(&self.store, &self.owner, self.head)?
                .ok_or_else(|| invalid("no protection directory"))?;
            if self.publication_at(c.dir.head.sequence)?.map(|x| x.0) != Some(c.dir.head) {
                return Err(invalid("unrelated protection history"));
            }
            observer.report.protected_through = Some(c.dir.head);
            observer.report.active = Some(c.dir.level);
            // Capture the exact pack names of the manifest, reference pages and blocks.
            let trace = Trace {
                source: &self.store,
                names: Mutex::default(),
            };
            for &version in versions {
                let cap = self.key_for(&version)?;
                let manifest =
                    file::Manifest::load(&trace, &self.owner.repository, version, &cap, None)?;
                pack::walk(
                    &trace,
                    &self.owner.repository,
                    manifest.depth,
                    manifest.refs(),
                    (0, manifest.info.size),
                    &mut |part, _| trace.note(&pack::name(&pack::Reference::parse(part)?.id)),
                )?;
            }
            let mut selected = BTreeSet::new();
            for name in trace
                .names
                .into_inner()
                .map_err(|_| invalid("inspection interrupted"))?
            {
                if let Some(i) = c.members.get(&name) {
                    selected.insert(*i);
                } else {
                    observer.report.protection = ProtectionStatus::Incomplete;
                }
            }
            for index in selected {
                group(&self.store, &c.groups[index], index, &mut observer)?;
            }
            Ok(())
        })();
        observer.finish(result).map(|(_, report)| report)
    }
}

struct Trace<'a> {
    source: &'a dyn ReadStore,
    names: Mutex<BTreeSet<String>>,
}
impl Trace<'_> {
    fn note(&self, name: &str) -> Result<()> {
        self.names
            .lock()
            .map_err(|_| invalid("inspection interrupted"))?
            .insert(name.to_owned());
        Ok(())
    }
}
impl ReadStore for Trace<'_> {
    fn location(&self) -> Result<Id> {
        self.source.location()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.note(name)?;
        self.source.get(name)
    }
    fn range(&self, name: &str, start: usize, len: usize) -> Result<Vec<u8>> {
        self.note(name)?;
        self.source.range(name, start, len)
    }
}
