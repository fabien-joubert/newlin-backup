use super::*;
use libsodium_rs::utils::bin2hex;

pub(super) fn absolute(path: &Path) -> Result<PathBuf> {
    let p = std::path::absolute(path)?;
    let parent = p.parent().ok_or_else(|| invalid("missing output parent"))?;
    let name = p
        .file_name()
        .ok_or_else(|| invalid("missing output name"))?;
    Ok(parent.canonicalize()?.join(name))
}

// Journal::new runs after the root is created. A custom report directly
// beneath a new root therefore has the same volume as that root.
pub(super) fn inside_new_root(root: &Path, report: &Path) -> bool {
    report.file_name().is_some()
        && report.parent().and_then(|p| absolute(p).ok()).as_deref() == Some(root)
        && fs::symlink_metadata(root).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

pub(crate) fn check_scratch(
    store: &impl ReadStore,
    dest: Option<&Path>,
    dir: &Path,
    exclusive: bool,
) -> Result<()> {
    disk::dir(dir)?;
    let overlaps = |p: &Path| dir.starts_with(p) || (exclusive && p.starts_with(dir));
    if store.local_root().is_some_and(overlaps) {
        return Err(invalid("scratch overlaps repository"));
    }
    if let Some(path) = dest {
        let real = match fs::symlink_metadata(path) {
            Ok(_) => path.canonicalize()?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => absolute(path)?,
            Err(e) => return Err(e),
        };
        if overlaps(&real) || overlaps(path) {
            return Err(invalid("scratch overlaps destination"));
        }
    }
    Ok(())
}

pub(crate) struct PrivateDir(pub(crate) PathBuf);
impl PrivateDir {
    pub(crate) fn new(parent: &Path) -> Result<Self> {
        let dir = parent.join(format!(".steady-preview-{}", bin2hex(&crypto::random_id())));
        filesystem::make_dir(&dir)?;
        Ok(Self(dir))
    }
    pub(super) fn clean(mut self) -> Result<()> {
        fs::remove_dir_all(&self.0)?;
        self.0.clear();
        Ok(())
    }
}
impl Drop for PrivateDir {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

// The passive plan proposes original spellings. Trial names are bound to
// every source path, including unchanged paths, so a deleted record fails closed.
#[derive(Default)]
pub(crate) struct Names {
    pub(crate) digest: Id,
    trial: bool,
    memory: BTreeMap<String, String>,
    remaining: usize,
    dir: Option<PathBuf>,
    spill: Option<(PrivateDir, Disk, Key)>,
}
impl Names {
    pub(crate) fn accumulate(before: Id, e: &SnapshotEntry) -> Result<Id> {
        hash(
            &encode(1209, &[&before, &browse::restore_encode(0, e)?]),
            None,
        )
    }
    pub(super) fn trial(limit: usize, dir: Option<PathBuf>) -> Self {
        Self {
            trial: true,
            remaining: limit,
            dir,
            ..Default::default()
        }
    }
    fn key(from: &str, k: &Id) -> Result<String> {
        Ok(format!("n{}", bin2hex(&hash(from.as_bytes(), Some(k))?)))
    }
    pub(crate) fn save(&mut self, from: &str, to: &str) -> Result<()> {
        let cost = from.len() + to.len() + 160;
        if cost <= self.remaining {
            self.remaining -= cost;
            self.memory.insert(from.into(), to.into());
            return Ok(());
        }
        if self.spill.is_none() {
            let tmp = PrivateDir::new(
                self.dir
                    .as_deref()
                    .ok_or_else(|| io::Error::other("trial name budget exhausted"))?,
            )?;
            let disk = Disk::new(&tmp.0)?;
            self.spill = Some((tmp, disk, Zeroizing::new(crypto::random_id())));
        }
        let (_, disk, k) = self.spill.as_ref().unwrap();
        disk.create(
            &Self::key(from, k)?,
            &crypto::seal(k, from.as_bytes(), to.as_bytes())?,
        )
    }
    pub(crate) fn path(&self, from: &str) -> Result<String> {
        if !self.trial {
            return Ok(from.into());
        }
        if let Some(name) = self.memory.get(from) {
            return Ok(name.clone());
        }
        let (_, disk, k) = self
            .spill
            .as_ref()
            .ok_or_else(|| invalid("missing trial path"))?;
        let data = disk
            .get(&Self::key(from, k)?)?
            .ok_or_else(|| invalid("missing trial mapping"))?;
        String::from_utf8(crypto::open(k, from.as_bytes(), &data)?.to_vec())
            .map_err(|_| invalid("invalid trial path"))
    }
}

/// A per-filesystem estimate. Capacity and inode availability are observations.
/// None means unknown. Directory overhead, quota policies and compression vary.
#[derive(Default, Debug)]
pub struct VolumeEstimate {
    pub path: PathBuf,
    pub allocation_unit: Option<u64>,
    pub available_bytes: Option<u128>,
    pub available_entries: Option<u64>,
    pub logical_bytes: u128,
    pub allocated_bytes: Option<u128>,
    pub entries: u64,
    pub report_bytes: u128,
    /// Maximum simultaneous encrypted run lengths during the sort.
    pub temporary_bytes: u128,
    /// Sorted runs still present while installing files.
    pub live_sort_bytes: u128,
    pub peak_bytes: Option<u128>,
    volume: Option<u64>,
}
impl VolumeEstimate {
    fn observe(dir: &Path) -> Self {
        let mut v = Self {
            path: dir.into(),
            ..Default::default()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            v.volume = fs::metadata(dir).ok().map(|m| m.dev());
            if let Ok(stat) = rustix::fs::statvfs(dir) {
                let unit = if stat.f_frsize == 0 {
                    stat.f_bsize
                } else {
                    stat.f_frsize
                };
                if unit > 0 {
                    v.allocation_unit = Some(unit);
                    v.available_bytes = Some(u128::from(unit) * u128::from(stat.f_bavail));
                }
                if stat.f_files > 0 && stat.f_favail <= stat.f_files {
                    v.available_entries = Some(stat.f_favail);
                }
            }
        }
        #[cfg(windows)]
        {
            if let Ok((id, available, unit)) = disk::capacity(dir) {
                v.volume = Some(id);
                v.available_bytes = Some(available.into());
                v.allocation_unit = unit;
            }
        }
        v.allocated_bytes = v.allocation_unit.map(|_| 0);
        v
    }
    pub(super) fn add(&mut self, size: Option<u64>) -> Result<()> {
        self.entries = self
            .entries
            .checked_add(1)
            .ok_or_else(|| invalid("entry count overflow"))?;
        if let Some(n) = size {
            self.logical_bytes = self
                .logical_bytes
                .checked_add(u128::from(n))
                .ok_or_else(|| invalid("logical size overflow"))?;
            if let (Some(a), Some(unit)) = (&mut self.allocated_bytes, self.allocation_unit) {
                let unit = u128::from(unit);
                *a = a
                    .checked_add(u128::from(n).div_ceil(unit) * unit)
                    .ok_or_else(|| invalid("allocation overflow"))?;
            }
        } else {
            self.allocated_bytes = None;
        }
        Ok(())
    }
}
impl DryRunReport {
    pub(super) fn volume(&mut self, path: &Path) -> usize {
        let v = VolumeEstimate::observe(path);
        if let Some(i) = self
            .volumes
            .iter()
            .position(|old| old.path == path || (old.volume.is_some() && old.volume == v.volume))
        {
            return i;
        }
        self.volumes.push(v);
        self.volumes.len() - 1
    }
    pub(super) fn capacity(&mut self, emit: &mut Emit<'_>) -> Result<()> {
        for v in &mut self.volumes {
            let report = match v.allocation_unit {
                Some(u) => v
                    .report_bytes
                    .div_ceil(u.into())
                    .checked_mul(u.into())
                    .ok_or_else(|| invalid("report allocation overflow"))?,
                None => v.report_bytes,
            };
            v.peak_bytes = v
                .allocated_bytes
                .and_then(|n| n.checked_add(report)?.checked_add(v.live_sort_bytes))
                .map(|n| n.max(v.temporary_bytes));
            if let (Some(peak), Some(free)) = (v.peak_bytes, v.available_bytes) {
                if peak > free {
                    emit(DryRunEvent::Issue(PlanIssue::InsufficientSpace(
                        v.path.clone(),
                    )))?;
                }
            } else {
                emit(DryRunEvent::Issue(PlanIssue::UnknownCapacity(
                    v.path.clone(),
                )))?;
            }
            if v.available_entries.is_some_and(|n| n < v.entries) {
                emit(DryRunEvent::Issue(PlanIssue::InsufficientEntries(
                    v.path.clone(),
                )))?;
            }
        }
        Ok(())
    }
}

pub(super) fn inspect(
    store: &impl ReadStore,
    path: &Path,
    empty: bool,
) -> Result<Option<PlanIssue>> {
    let parent = path.parent().ok_or_else(|| invalid("missing parent"))?;
    let parent = parent.canonicalize()?;
    disk::dir(&parent)?;
    if store
        .local_root()
        .is_some_and(|root| parent.starts_with(root))
    {
        return Ok(Some(PlanIssue::Unsafe(path.into())));
    }
    let dir = match fs::symlink_metadata(path) {
        Ok(m) if disk::linked(&m) => return Ok(Some(PlanIssue::Unsafe(path.into()))),
        Ok(m) if empty && m.is_dir() && fs::read_dir(path)?.next().transpose()?.is_none() => {
            if store
                .local_root()
                .is_some_and(|p| path.canonicalize().is_ok_and(|r| r.starts_with(p)))
            {
                return Ok(Some(PlanIssue::Unsafe(path.into())));
            }
            path
        }
        Ok(_) => return Ok(Some(PlanIssue::Occupied(path.into()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => parent.as_path(),
        Err(e) => return Err(e),
    };
    if fs::metadata(dir)?.permissions().readonly() {
        return Ok(Some(PlanIssue::ReadOnly(dir.into())));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allocation_and_unknowns() -> Result<()> {
        let mut v = VolumeEstimate {
            allocation_unit: Some(4096),
            allocated_bytes: Some(0),
            ..Default::default()
        };
        for _ in 0..1_000_000 {
            v.add(Some(1))?;
        }
        assert_eq!(v.logical_bytes, 1_000_000);
        assert_eq!(v.allocated_bytes, Some(4_096_000_000));
        v.add(Some(0))?;
        assert_eq!(v.allocated_bytes, Some(4_096_000_000));
        v.add(None)?;
        assert!(v.allocated_bytes.is_none());
        v.logical_bytes = u128::MAX;
        assert!(v.add(Some(1)).is_err());
        v.entries = u64::MAX;
        assert!(v.add(Some(0)).is_err());
        Ok(())
    }

    #[test]
    fn separate_volume_peaks_and_capacity_warnings() -> Result<()> {
        let mut report = DryRunReport::default();
        for (sort, live) in [(12288, 1024), (4096, 2048)] {
            report.volumes.push(VolumeEstimate {
                allocation_unit: Some(4096),
                allocated_bytes: Some(4096),
                available_bytes: Some(11000),
                available_entries: Some(0),
                entries: 2,
                report_bytes: 32,
                temporary_bytes: sort,
                live_sort_bytes: live,
                ..Default::default()
            });
        }
        let mut issues = Vec::new();
        report.capacity(&mut |event| {
            if let DryRunEvent::Issue(i) = event {
                issues.push(i);
            }
            Ok(())
        })?;
        assert_eq!(issues.len(), 3);
        assert_eq!(report.volumes[0].peak_bytes, Some(12288));
        assert_eq!(report.volumes[1].peak_bytes, Some(10240));
        Ok(())
    }
}
