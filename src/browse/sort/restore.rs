//! Two traversals, one normal source scan. Validate every manifest and every
//! parent before exposing even the first row to the filesystem.
use super::*;

pub(crate) enum TreeRow {
    Child(SnapshotEntry),
    Enter(SnapshotEntry),
}

// Group siblings first, then descend in component order. A slash sorts
// before every legal component byte, including spaces and punctuation.
fn item(rank: u64, e: &SnapshotEntry, marker: bool) -> Result<Item> {
    let (parent, name) = if marker {
        (e.name.as_str(), "")
    } else {
        e.name.rsplit_once('/').unwrap_or(("", &e.name))
    };
    let mut k = key(parent, name);
    for c in &mut k[..parent.len()] {
        if *c == b'/' {
            *c = 1;
        }
    }
    Ok(Item::new(k, rank, &encode_entry(rank, e)?))
}

#[derive(Default)]
struct Check {
    parent: Vec<u8>,
    parent_rank: u64,
    last: Vec<u8>,
    count: u64,
}

impl Check {
    fn row(&mut self, id: SnapshotId, raw: &[u8]) -> Result<TreeRow> {
        let mut parts = raw.splitn(3, |c| *c == 0);
        let parent = parts.next().unwrap();
        let name = parts.next().ok_or_else(|| invalid("missing child name"))?;
        let data = parts
            .next()
            .and_then(|b| b.get(8..))
            .ok_or_else(|| invalid("missing tree record"))?;
        let row = decode_entry(id, data)?;
        let key = &raw[..parent.len() + 1 + name.len()];
        if key == self.last {
            return Err(invalid("duplicate snapshot entry"));
        }
        self.last.clear();
        self.last.extend_from_slice(key);
        if name.is_empty() {
            self.parent.clear();
            self.parent.extend_from_slice(parent);
            self.parent_rank = row.rank;
            return Ok(TreeRow::Enter(row.entry));
        }
        if !parent.is_empty() && (self.parent != parent || self.parent_rank >= row.rank) {
            return Err(invalid("missing or late parent directory"));
        }
        self.count += 1;
        Ok(TreeRow::Child(row.entry))
    }
}

pub(crate) struct Catalog<'a, S: ReadStore> {
    repo: &'a Repository<S>,
    info: SnapshotInfo,
    options: BrowseOptions,
    rows: Vec<Item>,
    runs: Vec<Run>,
    rescan: bool,
    truncated: bool,
    pub(crate) stats: SortStats,
}
impl<'a, S: ReadStore> Catalog<'a, S> {
    pub(crate) fn prepare(
        repo: &'a Repository<S>,
        id: SnapshotId,
        options: BrowseOptions,
        allow_rescan: bool,
    ) -> Result<Self> {
        options.check()?;
        let info = repo.snapshot_info_raw(id)?;
        if info.kind != SnapshotKind::Tree {
            return Err(invalid("expected a directory snapshot"));
        }
        let mut this = Self {
            repo,
            info,
            options,
            rows: Vec::new(),
            runs: Vec::new(),
            rescan: false,
            truncated: false,
            stats: SortStats::default(),
        };
        let mut scratch_failed = false;
        match this.load(None, &mut scratch_failed) {
            Ok(()) => (),
            Err(e)
                if allow_rescan
                    && scratch_failed
                    && options.temporary
                    && e.kind() != io::ErrorKind::InvalidData =>
            {
                this.options.temporary = false;
                this.load(None, &mut false)?;
            }
            Err(e) => return Err(e),
        }
        if this.rescan && !allow_rescan {
            return Err(io::Error::other(
                "tree metadata exceeds budget, enable temporary storage or explicitly allow rescans",
            ));
        }
        this.walk(|_| Ok(()))?;
        Ok(this)
    }

    fn load(&mut self, after: Option<Item>, scratch_failed: &mut bool) -> Result<()> {
        let mut sort = Sorter::new(self.options, self.repo.store.local_root());
        sort.after = after;
        self.stats.scans += 1;
        scan_owner(self.repo, self.info, self.options, &mut |rank, e| {
            for marker in [false, true] {
                if marker && e.kind != EntryKind::Directory {
                    continue;
                }
                let row = item(rank, e, marker)?;
                sort.push(row).inspect_err(|_| *scratch_failed = true)?;
            }
            Ok(())
        })?;
        sort.prepare().inspect_err(|_| *scratch_failed = true)?;
        self.stats.spill_bytes += sort.stats.spill_bytes;
        self.stats.peak_batch_bytes = self.stats.peak_batch_bytes.max(sort.stats.peak_batch_bytes);
        self.truncated = sort.truncated;
        self.rescan |= sort.truncated;
        self.runs = sort.runs;
        self.rows = sort.batch.into_sorted_vec();
        Ok(())
    }

    pub(crate) fn walk(&mut self, mut visit: impl FnMut(TreeRow) -> Result<()>) -> Result<()> {
        let mut check = Check::default();
        if !self.runs.is_empty() {
            for row in merge(&self.runs)? {
                visit(check.row(self.info.id, &row?.0)?)?;
            }
        } else {
            if self.rescan && self.rows.is_empty() {
                self.load(None, &mut false)?;
            }
            loop {
                for row in &self.rows {
                    visit(check.row(self.info.id, &row.0)?)?;
                }
                if !self.rescan {
                    break;
                }
                let last = self.rows.pop();
                self.rows.clear();
                if !self.truncated {
                    break;
                }
                self.load(
                    Some(last.ok_or_else(|| invalid("incomplete restore scan"))?),
                    &mut false,
                )?;
            }
        }
        if check.count != self.info.entries {
            return Err(invalid("incomplete restore catalog"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "exercise a single giant directory and a dispersed restore order"]
    fn two_million_names() -> Result<()> {
        crypto::init()?;
        let id = SnapshotId([1; 32]);
        let n = 2_000_000;
        for dirs in [0, 2000] {
            let options = BrowseOptions {
                sort_bytes: 4 << 20,
                ..Default::default()
            };
            let mut sort = Sorter::new(options, None);
            let mut entry = SnapshotEntry {
                snapshot: id,
                version: [0; 32],
                name: String::new(),
                kind: EntryKind::Directory,
                size: 0,
                modified: Some(std::time::UNIX_EPOCH),
            };
            for i in 0..dirs {
                entry.name = format!("parent-{i:04}");
                sort.push(item(i + 1, &entry, false)?)?;
                sort.push(item(i + 1, &entry, true)?)?;
            }
            entry.kind = EntryKind::File;
            for i in (dirs..n).rev() {
                entry.name = if dirs == 0 {
                    format!("photo-{i:08}")
                } else {
                    format!("parent-{:04}/photo-{i:08}", i % dirs)
                };
                sort.push(item(i + 1, &entry, false)?)?;
            }
            sort.prepare()?;
            for _ in 0..2 {
                let mut check = Check::default();
                let mut markers = 0;
                let mut current = String::new();
                for record in merge(&sort.runs)? {
                    match check.row(id, &record?.0)? {
                        TreeRow::Enter(e) => {
                            current = e.name;
                            markers += 1;
                        }
                        TreeRow::Child(e) => {
                            assert_eq!(e.name.rsplit_once('/').map_or("", |p| p.0), current)
                        }
                    }
                }
                assert_eq!(check.count, n);
                assert_eq!(markers, dirs);
            }
            assert!(sort.stats.peak_batch_bytes <= options.sort_bytes);
            println!("{n} restore names, {dirs} subdirectories, {:?}", sort.stats);
        }
        Ok(())
    }
}
