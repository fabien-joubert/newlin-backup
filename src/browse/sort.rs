//! Order a catalog with a byte budget. A directory contributes an extra marker
//! just before its direct children. This lets one merge check parent ranks even
//! when the parent entry and child are in different runs.
use super::*;
use std::{
    collections::BinaryHeap,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::PathBuf,
};
use zeroize::Zeroizing;

const FAN_IN: usize = 8;
const MAX_ITEM: usize = 9 * 1024;

// parent 0 basename 0 ordinal || encoded row. Empty basename = parent marker.
// The ordinal breaks ties so repeated scans never skip a duplicate name.
#[derive(Eq, PartialEq)]
struct Item(Zeroizing<Vec<u8>>);
impl Ord for Item {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.as_slice().cmp(&other.0)
    }
}
impl PartialOrd for Item {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Item {
    fn new(mut key: Vec<u8>, rank: u64, row: &[u8]) -> Self {
        key.push(0);
        key.extend(rank.to_be_bytes());
        key.extend(row);
        Self(Zeroizing::new(key.into_boxed_slice().into_vec()))
    }
    fn cost(&self) -> usize {
        self.0.capacity() + 2 * size_of::<Self>()
    }
}

struct Run {
    path: PathBuf,
    key: crypto::Key,
    count: u64,
    level: u32,
    bytes: u64,
}
impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl Run {
    fn write(
        dir: &Path,
        level: u32,
        mut items: impl Iterator<Item = Result<Item>>,
    ) -> Result<Self> {
        let path = dir.join(format!(
            "steady-{}.run",
            libsodium_rs::utils::bin2hex(&crypto::random_id())
        ));
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.write(true).create_new(true).open(&path)?;
        let mut run = Self {
            path,
            key: Zeroizing::new(crypto::random_id()),
            count: 0,
            bytes: 0,
            level,
        };
        let mut out = BufWriter::new(file);
        for item in &mut items {
            let item = item?;
            let cipher = crypto::seal(&run.key, &run.count.to_be_bytes(), &item.0)?;
            out.write_all(&(cipher.len() as u32).to_be_bytes())?;
            out.write_all(&cipher)?;
            run.count += 1;
            run.bytes += cipher.len() as u64 + 4;
        }
        out.flush()?;
        Ok(run)
    }
}
struct Input<'a> {
    run: &'a Run,
    file: BufReader<File>,
    position: u64,
    head: Option<Item>,
}
impl Input<'_> {
    fn advance(&mut self) -> Result<()> {
        self.head = None;
        if self.position < self.run.count {
            let mut size = [0; 4];
            self.file.read_exact(&mut size)?;
            let n = u32::from_be_bytes(size) as usize;
            if n > MAX_ITEM + 40 {
                return Err(invalid("oversized temporary record"));
            }
            let mut cipher = vec![0; n];
            self.file.read_exact(&mut cipher)?;
            self.head = Some(Item(crypto::open(
                &self.run.key,
                &self.position.to_be_bytes(),
                &cipher,
            )?));
            self.position += 1;
        }
        Ok(())
    }
}

fn merge(runs: &[Run]) -> Result<impl Iterator<Item = Result<Item>> + '_> {
    let mut inputs = Vec::new();
    for run in runs {
        let mut input = Input {
            run,
            file: BufReader::new(File::open(&run.path)?),
            position: 0,
            head: None,
        };
        input.advance()?;
        inputs.push(input);
    }
    Ok(std::iter::from_fn(move || {
        let input = inputs
            .iter_mut()
            .filter(|i| i.head.is_some())
            .min_by(|a, b| a.head.cmp(&b.head))?;
        let item = input.head.take()?;
        Some(input.advance().map(|()| item))
    }))
}

pub(super) struct Sorter {
    options: BrowseOptions,
    root: Option<PathBuf>,
    runs: Vec<Run>,
    batch: BinaryHeap<Item>,
    bytes: usize,
    after: Option<Item>,
    truncated: bool,
    pub(super) stats: SortStats,
    peak: u64,
    live: u64,
}
impl Sorter {
    pub(super) fn new(options: BrowseOptions, root: Option<&Path>) -> Self {
        Self {
            options,
            root: root.map(Path::to_owned),
            runs: Vec::new(),
            batch: BinaryHeap::new(),
            bytes: 0,
            after: None,
            truncated: false,
            stats: SortStats::default(),
            peak: 0,
            live: 0,
        }
    }
    fn dir(&self) -> Result<PathBuf> {
        let dir = std::env::temp_dir().canonicalize()?;
        if self.root.as_ref().is_some_and(|r| dir.starts_with(r)) {
            return Err(io::Error::other("temporary storage inside repository"));
        }
        Ok(dir)
    }
    fn reduce(&mut self, n: usize) -> Result<()> {
        let start = self.runs.len() - n;
        let level = self.runs[start].level + 1;
        let run = Run::write(&self.dir()?, level, merge(&self.runs[start..])?)?;
        self.stats.spill_bytes += run.bytes;
        self.live += run.bytes;
        self.peak = self.peak.max(self.live);
        self.live -= self.runs[start..].iter().map(|r| r.bytes).sum::<u64>();
        self.runs.truncate(start);
        self.runs.push(run);
        Ok(())
    }
    fn spill(&mut self) -> Result<()> {
        let items = std::mem::take(&mut self.batch).into_sorted_vec();
        let run = Run::write(&self.dir()?, 0, items.into_iter().map(Ok))?;
        self.stats.spill_bytes += run.bytes;
        self.live += run.bytes;
        self.peak = self.peak.max(self.live);
        self.runs.push(run);
        self.bytes = 0;
        // Logarithmically many closed runs. Only FAN_IN readers open at once.
        while self.runs.len() >= FAN_IN
            && self.runs[self.runs.len() - FAN_IN].level == self.runs.last().unwrap().level
        {
            self.reduce(FAN_IN)?;
        }
        Ok(())
    }
    fn push(&mut self, item: Item) -> Result<()> {
        if self.after.as_ref().is_some_and(|a| item <= *a) {
            return Ok(());
        }
        // Once a suffix was evicted, never fill spare bytes with later
        // small records past an omitted key of variable length.
        if self.truncated && self.batch.peek().is_some_and(|last| item > *last) {
            return Ok(());
        }
        if item.0.len() > MAX_ITEM || item.cost() > self.options.sort_bytes {
            return Err(invalid("sort budget too small for one record"));
        }
        if self.options.temporary && self.bytes + item.cost() > self.options.sort_bytes {
            self.spill()?;
        }
        self.bytes += item.cost();
        self.batch.push(item);
        // Keep a prefix, never a sample. If a smaller item arrives later it
        // displaces the largest retained one. A new scan supplies the suffix.
        while self.bytes > self.options.sort_bytes {
            self.bytes -= self.batch.pop().unwrap().cost();
            self.truncated = true;
        }
        self.stats.peak_batch_bytes = self.stats.peak_batch_bytes.max(self.bytes);
        Ok(())
    }
    pub(super) fn add(&mut self, rank: u64, e: &SnapshotEntry) -> Result<()> {
        if e.kind == EntryKind::Directory {
            self.push(Item::new(key(&e.name, ""), rank, &[]))?;
        }
        self.push(Item::new(entry_key(e), rank, &encode_entry(rank, e)?))
    }
    fn prepare(&mut self) -> Result<()> {
        if !self.runs.is_empty() {
            if !self.batch.is_empty() {
                self.spill()?;
            }
            while self.runs.len() > FAN_IN {
                self.reduce(FAN_IN)?;
            }
        }
        Ok(())
    }
    fn drain(&mut self, mut emit: impl FnMut(&[u8]) -> Result<bool>) -> Result<bool> {
        if self.runs.is_empty() {
            let items = std::mem::take(&mut self.batch).into_sorted_vec();
            self.bytes = 0;
            let n = items.len();
            for (i, item) in items.into_iter().enumerate() {
                if !emit(&item.0)? {
                    return Ok(false);
                }
                if i + 1 == n {
                    self.after = Some(item);
                }
            }
        } else {
            for item in merge(&self.runs)? {
                if !emit(&item?.0)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

// A failed run aborts an audit before it can return a complete verdict.
pub(crate) struct AuditSort(Sorter);
impl AuditSort {
    pub(crate) fn new(root: Option<&Path>) -> Self {
        Self(Sorter::new(BrowseOptions::default(), root))
    }
    pub(crate) fn push(&mut self, row: Vec<u8>) -> Result<()> {
        self.0.push(Item(Zeroizing::new(row)))
    }
    pub(crate) fn finish(mut self, mut see: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        self.0.prepare()?;
        self.0.drain(|row| {
            see(row)?;
            Ok(true)
        })?;
        Ok(())
    }
}
// Input errors are never confused with a scratch failure or an application
// callback. Only scratch allocation / I/O can trigger a restart before emission.
pub(super) fn ordered(
    mut sort: Sorter,
    captured: bool,
    id: SnapshotId,
    restricted: bool,
    mut scan: impl FnMut(&mut dyn FnMut(u64, &SnapshotEntry) -> Result<()>) -> Result<()>,
    mut visit: impl FnMut(Row) -> Result<bool>,
) -> Result<SortStats> {
    let mut parent = Vec::new();
    let mut parent_rank = 0;
    let mut last = Vec::new();
    let mut last_version = None;
    let mut first = captured;
    loop {
        let mut scratch_error = None;
        if !first {
            sort.stats.scans += 1;
            let r = scan(&mut |rank, e| {
                sort.add(rank, e)
                    .inspect_err(|err| scratch_error = Some(err.kind()))
            });
            if scratch_error.is_none() {
                r?;
            }
        }
        first = false;
        if scratch_error.is_none() {
            scratch_error = sort.prepare().err().map(|e| e.kind());
        }
        if let Some(kind) = scratch_error {
            if !sort.options.temporary || kind == io::ErrorKind::InvalidData {
                return Err(io::Error::new(kind, "temporary sort failed"));
            }
            let opts = BrowseOptions {
                temporary: false,
                ..sort.options
            };
            sort = Sorter::new(opts, None);
            continue;
        }
        let finished = sort.drain(|raw| {
            let split = |s: &'_ [u8]| {
                s.iter()
                    .position(|c| *c == 0)
                    .ok_or_else(|| invalid("invalid sort key"))
            };
            let p = split(raw)?;
            let end = p + 1 + split(&raw[p + 1..])?;
            let rank = u64::from_be_bytes(array(&raw[end + 1..end + 9])?);
            if end == p + 1 {
                parent.clear();
                parent.extend_from_slice(&raw[..p]);
                parent_rank = rank;
                return Ok(true);
            }
            if !restricted && p > 0 && (parent != raw[..p] || parent_rank >= rank) {
                return Err(invalid("missing or late parent directory"));
            }
            let row = decode_entry(id, &raw[end + 9..])?;
            if last == raw[..end] {
                if restricted && last_version == Some(row.entry.version) {
                    return Ok(true);
                }
                return Err(invalid("duplicate snapshot entry"));
            }
            last.clear();
            last.extend_from_slice(&raw[..end]);
            last_version = Some(row.entry.version);
            visit(row)
        })?;
        if !finished || !sort.truncated {
            return Ok(sort.stats);
        }
        sort.truncated = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: SnapshotId = SnapshotId([42; 32]);
    fn entry(name: &str, kind: EntryKind) -> SnapshotEntry {
        SnapshotEntry {
            snapshot: ID,
            version: [0; 32],
            name: name.into(),
            kind,
            size: 0,
            modified: Some(std::time::UNIX_EPOCH),
        }
    }
    fn check(rows: &[SnapshotEntry], root: Option<&Path>) -> Result<SortStats> {
        let options = BrowseOptions {
            sort_bytes: 16384,
            ..Default::default()
        };
        let mut count = 0;
        let stats = ordered(
            Sorter::new(options, root),
            false,
            ID,
            false,
            |add| {
                for (i, row) in rows.iter().enumerate() {
                    add(i as u64 + 1, row)?;
                }
                Ok(())
            },
            |_| {
                count += 1;
                Ok(true)
            },
        )?;
        assert_eq!(count, rows.len());
        Ok(stats)
    }
    #[test]
    fn global_name_and_parent_checks_across_runs() -> Result<()> {
        crypto::init()?;
        let mut rows = vec![entry("dir", EntryKind::Directory)];
        rows.extend((0..400).map(|i| entry(&format!("dir/{i}"), EntryKind::File)));
        assert!(check(&rows, None)?.spill_bytes > 0);
        // Deliberately make all temporary locations ineligible.
        let root = std::env::temp_dir().canonicalize()?;
        assert!(check(&rows, Some(&root))?.scans > 1);
        rows.push(rows[1].clone());
        assert!(check(&rows, None).is_err());
        assert!(check(&rows, Some(&root)).is_err());
        rows.pop();
        rows.reverse();
        assert!(check(&rows, None).is_err());
        rows.pop();
        assert!(check(&rows, None).is_err());
        Ok(())
    }
    #[test]
    fn scratch_rejects_replaced_records_and_cleans_up() -> Result<()> {
        crypto::init()?;
        let secret = b"confidential-photo";
        let run = Run::write(
            &std::env::temp_dir(),
            0,
            (0..2).map(|_| Ok(Item(Zeroizing::new(secret.to_vec())))),
        )?;
        let path = run.path.clone();
        let mut raw = fs::read(&path)?;
        assert!(!raw.windows(secret.len()).any(|s| s == secret));
        let half = raw.len() / 2;
        raw.rotate_left(half);
        fs::write(&path, raw)?;
        assert!(merge(std::slice::from_ref(&run)).is_err());
        drop(run);
        assert!(!path.exists());
        Ok(())
    }
}

pub(crate) mod restore;
