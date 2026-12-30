use super::catalog::Inventory;
use super::*;
use libsodium_rs::crypto_generichash::State;

/// One occurrence in the visible history. Position is zero-based in this view.
/// Scoped grants carry no backup creation time.
#[derive(Debug)]
pub struct HistoryItem {
    pub id: SnapshotId,
    pub position: usize,
    pub kind: SnapshotKind,
    pub entries: usize,
    pub created_unix_seconds: Option<u64>,
    /// False in fast mode or if this visible inventory could not be verified in full.
    pub verified: bool,
}

/// Visible occurrences of one logical content, in publication order on each side.
/// Groups include matches so callers can select any snapshot pair. Unequal counts
/// preserve duplicates without guessing which occurrence was retained.
#[derive(Debug)]
pub struct HistoryGroup {
    pub left: Vec<HistoryItem>,
    pub right: Vec<HistoryItem>,
    /// None for matching content counts. An unequal count is directional. An
    /// unreadable snapshot is Unverified and never used to assert absence.
    pub difference: Option<ChangeKind>,
    /// Relative order among equal-count groups differs.
    pub order_changed: bool,
    /// Compare dates and entry metadata separately where both sides have equal counts.
    pub metadata_changed: bool,
}

struct Occurrence {
    item: HistoryItem,
    metadata: Id,
    failed: bool,
}
type Occurrences = Vec<Occurrence>;

#[derive(Default)]
struct Group {
    left: Occurrences,
    right: Occurrences,
}

// Never merge two incomplete inventories, even if all surviving names match.
#[derive(PartialOrd, Ord, PartialEq, Eq)]
enum Key {
    Content(Id),
    Unknown(bool, usize),
}

fn state() -> Result<State> {
    State::new(None, 32).map_err(crypto::failure)
}
fn summarize(
    inv: Inventory,
    position: usize,
    right: bool,
    mode: DiffMode,
) -> Result<(Key, Occurrence)> {
    let mut content = state()?;
    let mut metadata = state()?;
    content.update(&[inv.kind as u8]);
    let mut failed = inv.gap;
    for (name, item) in &inv.entries {
        let (kind, size, digest) = item.content();
        content.update(&[kind]);
        content.update(&(name.len() as u64).to_be_bytes());
        content.update(name.as_bytes());
        content.update(&size.to_be_bytes());
        content.update(&digest);
        metadata.update(&item.metadata);
        if let Some(time) = item.entry.modified {
            let nanos = match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(elapsed) => elapsed.as_nanos() as i128,
                Err(e) => -(e.duration().as_nanos() as i128),
            };
            metadata.update(&nanos.to_be_bytes());
        }
        failed |= item.failed;
    }
    let key = if inv.gap {
        Key::Unknown(right, position)
    } else {
        Key::Content(record::array(&content.finalize())?)
    };
    let item = HistoryItem {
        id: inv.id,
        position,
        kind: inv.kind,
        entries: inv.entries.len(),
        created_unix_seconds: inv.created,
        verified: mode == DiffMode::Verify && !failed,
    };
    Ok((
        key,
        Occurrence {
            item,
            metadata: record::array(&metadata.finalize())?,
            failed,
        },
    ))
}

fn collect<S: ReadStore>(
    groups: &mut BTreeMap<Key, Group>,
    view: &DiffView<'_, S>,
    mode: DiffMode,
    right: bool,
) -> Result<DiffSide> {
    let mut position = 0;
    view.inventory(None, mode, |inv| {
        let (key, occurrence) = summarize(inv, position, right, mode)?;
        let group = groups.entry(key).or_default();
        if right {
            group.right.push(occurrence);
        } else {
            group.left.push(occurrence);
        }
        position += 1;
        Ok(())
    })
}

fn ranks(groups: &[Group], right: bool) -> BTreeMap<usize, usize> {
    let positions = groups
        .iter()
        .filter(|g| g.left.len() == g.right.len())
        .flat_map(|g| if right { &g.right } else { &g.left })
        .map(|x| x.item.position)
        .collect::<BTreeSet<_>>();
    positions
        .into_iter()
        .enumerate()
        .map(|(rank, p)| (p, rank))
        .collect()
}

fn missing(here: &DiffSide, other: &DiffSide, certain: ChangeKind) -> ChangeKind {
    if !other.issues.is_empty() {
        ChangeKind::Unverified
    } else if here.restricted || other.restricted {
        ChangeKind::OnlyVisible
    } else {
        certain
    }
}

/// Compare the complete visible backup histories, including repetitions, across independent
/// storage adapters and keys. Excludes technical publications. Group sorted entry descriptors
/// by an in-memory digest. O(H log(H+1)) additional work and O(H) group storage for H
/// snapshots, plus each snapshot inventory, selected grants and optional full reads.
/// Visit groups in first appearance order on the left, then right-only groups. Visitor errors
/// stop delivery. Compare individual pairs explicitly with diff_snapshots.
pub fn diff_repositories<A: ReadStore, B: ReadStore>(
    left: &DiffView<'_, A>,
    right: &DiffView<'_, B>,
    mode: DiffMode,
    mut visit: impl FnMut(HistoryGroup) -> Result<()>,
) -> Result<DiffReport> {
    let mut map = BTreeMap::new();
    let left = collect(&mut map, left, mode, false)?;
    let right = collect(&mut map, right, mode, true)?;
    let mut report = DiffReport {
        left,
        right,
        mode,
        changes: 0,
    };
    let mut groups = map.into_values().collect::<Vec<_>>();
    groups.sort_by_key(|g| {
        (
            g.left.first().map_or(usize::MAX, |x| x.item.position),
            g.right.first().map_or(usize::MAX, |x| x.item.position),
        )
    });
    let (a, b) = (ranks(&groups, false), ranks(&groups, true));
    for Group { left, right } in groups {
        let difference = if left.iter().chain(&right).any(|x| x.failed) {
            Some(ChangeKind::Unverified)
        } else if left.len() > right.len() {
            Some(missing(&report.left, &report.right, ChangeKind::Removed))
        } else if right.len() > left.len() {
            Some(missing(&report.right, &report.left, ChangeKind::Added))
        } else {
            None
        };
        let same_count = left.len() == right.len();
        let order_changed = same_count
            && left
                .iter()
                .zip(&right)
                .any(|(l, r)| a[&l.item.position] != b[&r.item.position]);
        let metadata_changed = same_count
            && left.iter().zip(&right).any(|(l, r)| {
                let dates = l.item.created_unix_seconds.zip(r.item.created_unix_seconds);
                l.metadata != r.metadata || dates.is_some_and(|(x, y)| x != y)
            });
        if difference.is_some() || order_changed || metadata_changed {
            report.changes += 1;
        }
        visit(HistoryGroup {
            left: left.into_iter().map(|x| x.item).collect(),
            right: right.into_iter().map(|x| x.item).collect(),
            difference,
            order_changed,
            metadata_changed,
        })?;
    }
    Ok(report)
}
