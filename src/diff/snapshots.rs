use super::catalog::{Inventory, Item};
use super::*;

/// One change between two named entries. Pass the version IDs to DiffView::version
/// to inspect a selected pair. No plaintext payload is included.
#[derive(Debug)]
pub struct EntryChange {
    pub kind: ChangeKind,
    pub left: Option<SnapshotEntry>,
    pub right: Option<SnapshotEntry>,
    /// Entry modification time or application metadata differs between two entries.
    pub metadata_changed: bool,
    /// Other name for a unique exact-content candidate. Both original events remain.
    pub possible_rename: Option<String>,
}

type Content = (u8, u64, Id);

fn unique(inv: &Inventory) -> BTreeMap<Content, Option<&str>> {
    let mut names = BTreeMap::new();
    for item in inv.entries.values() {
        if item.entry.kind != EntryKind::Directory {
            names
                .entry(item.content())
                .and_modify(|v| *v = None)
                .or_insert(Some(item.entry.name.as_str()));
        }
    }
    names
}

fn unpaired(other: &DiffSide, gap: bool, certain: ChangeKind) -> ChangeKind {
    if gap {
        ChangeKind::Unverified
    } else if other.restricted {
        ChangeKind::OnlyVisible
    } else {
        certain
    }
}

fn candidate(
    item: &Item,
    here: &Inventory,
    there: &Inventory,
    names: &BTreeMap<Content, Option<&str>>,
    others: &BTreeMap<Content, Option<&str>>,
) -> Option<String> {
    let key = item.content();
    let _ = names.get(&key)?.as_ref()?;
    let name = (*others.get(&key)?)?;
    (!here.entries.contains_key(name) && !there.entries[name].failed).then(|| name.to_owned())
}

/// Compare exact paths or opaque stream names. Visit differences in name order.
/// Fast mode uses authenticated manifests. Verify reads each selected version, including
/// one-sided entries. Check the returned scopes and issues before interpreting absences.
/// For N entries and S name bytes, O(N log(N+1)) key comparisons and O(N+S) storage,
/// plus lookups, grant processing, diagnostics and optional O(payload bytes) decoding.
/// Return an error from the visitor to stop. No recursive byte diff is performed.
pub fn diff_snapshots<A: ReadStore, B: ReadStore>(
    left: (&DiffView<'_, A>, SnapshotId),
    right: (&DiffView<'_, B>, SnapshotId),
    mode: DiffMode,
    mut visit: impl FnMut(EntryChange) -> Result<()>,
) -> Result<DiffReport> {
    let (a, left) = left.0.one(left.1, mode)?;
    let (b, right) = right.0.one(right.1, mode)?;
    let mut report = DiffReport {
        left,
        right,
        mode,
        changes: 0,
    };
    let names = if a.kind == b.kind
        && !a.gap
        && !b.gap
        && !report.left.restricted
        && !report.right.restricted
    {
        Some((unique(&a), unique(&b)))
    } else {
        None
    };
    // Stream names are opaque, even when they happen to look like paths.
    let keys = |inv: &Inventory| inv.kind as u8;
    let paths: BTreeSet<_> = a
        .entries
        .keys()
        .map(|n| (keys(&a), n))
        .chain(b.entries.keys().map(|n| (keys(&b), n)))
        .collect();
    for (namespace, name) in paths {
        let l = a.entries.get(name).filter(|_| namespace == keys(&a));
        let r = b.entries.get(name).filter(|_| namespace == keys(&b));
        let metadata_changed = l
            .zip(r)
            .is_some_and(|(x, y)| x.metadata != y.metadata || x.entry.modified != y.entry.modified);
        let mut possible_rename = None;
        let kind = match (l, r) {
            _ if l.is_some_and(|x| x.failed) || r.is_some_and(|y| y.failed) => {
                ChangeKind::Unverified
            }
            (Some(x), Some(y)) => {
                if x.entry.kind != y.entry.kind {
                    ChangeKind::TypeChanged
                } else if x.content() != y.content() {
                    ChangeKind::Modified
                } else if metadata_changed {
                    ChangeKind::Metadata
                } else {
                    continue;
                }
            }
            (Some(x), None) => {
                if let Some((u, v)) = &names {
                    possible_rename = candidate(x, &a, &b, u, v);
                }
                unpaired(&report.right, b.gap, ChangeKind::Removed)
            }
            (None, Some(y)) => {
                if let Some((u, v)) = &names {
                    possible_rename = candidate(y, &b, &a, v, u);
                }
                unpaired(&report.left, a.gap, ChangeKind::Added)
            }
            (None, None) => unreachable!(),
        };
        visit(EntryChange {
            kind,
            left: l.map(|x| x.entry.clone()),
            right: r.map(|y| y.entry.clone()),
            possible_rename,
            metadata_changed,
        })?;
        report.changes += 1;
    }
    Ok(report)
}
