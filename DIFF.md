# Compare backups

To see whether a saved file has changed, compare it directly with a local file or another saved version. To find out which files to inspect, start with a snapshot or the full backup history. All three comparisons are read-only and can span local and S3-compatible repositories.

![Four saved bytes aligned with five target bytes. The inserted X moves B, C and D one position to the right.](scripts/manual/figures/diff.svg "One addition at offset 1. The next three bytes still match.")

| Start with | Call | Output |
| --- | --- | --- |
| Two files | `diff::files` | Ordered edits with offsets and lengths, optionally including bytes |
| Two snapshots | `diff::snapshots` | Changed paths or stream names, with version IDs for a closer look |
| Two repositories | `diff::repositories` | Groups of matching and unmatched backups, with IDs in publication order |

Each call stands alone. A quick comparison of 1,000 files might find 12 changed names. Pass just one pair of version IDs to `diff::files` to examine that file.

For a complete local restore, [check the folder](RESTORE.md#verify-a-restored-folder) with `verify_restored_tree` or the completed plan handle. Use the reported snapshot version and local path with `diff::files` for offsets within a changed file.

## Compare a file

`DiffView::version` selects a saved version directly. Use `named` with the full snapshot ID and exact name when you only have a path. You can compare the same name on two dates, different names in one snapshot, or versions in different repositories.

```rust,no_run
use steady_backup::{diff::*, store::*, *};
use std::{io, path::Path};

fn compare<S: ReadStore>(repo: &Repository<S>, monday: SnapshotId,
                         tuesday: SnapshotId, local: &Path) -> io::Result<()> {
    let view = DiffView::Repository(repo);
    let old = view.named(monday, "report.pdf")?;
    let new = view.named(tuesday, "report.pdf")?;
    let edits = diff::files(old, new, DiffBytes::Positions, |change| {
        // Provisional until diff::files returns successfully.
        println!("{:?} at {}", change.kind, change.left.offset);
        Ok(())
    })?;
    println!("{} edits", edits.changes);

    let saved = view.named(tuesday, "report.pdf")?;
    let current = DiffFile::external(local);
    let report = diff::files(saved, current, DiffBytes::Include, |change| {
        if let Some((before, after)) = change.bytes {
            // The slices are borrowed only during this call.
            assert_eq!(before.len() as u64, change.left.length);
            assert_eq!(after.len() as u64, change.right.length);
        }
        Ok(())
    })?;
    println!("{} edits against the local file", report.changes);
    Ok(())
}
```

Positions start at zero on both sides. A zero left length means insertion, a zero right length means deletion, and two nonzero lengths mean replacement. Text encodings, line endings and zero bytes are significant.

**Wait for the final result.** A damaged last block can invalidate earlier events. On a read error, failed final check or visitor cancellation, discard the edits for this pair. Keep any staged output private. The library leaves raw fragments out of the report. An external file is opened once and checked for changes before and after the read. Use a stable file if you need a point-in-time comparison.

To reconstruct the target, copy the unchanged bytes before each left range, skip that range and append the supplied right bytes. Copy the remaining source suffix after the last edit. A successful comparison with `DiffBytes::Include` provides enough data to do this bit for bit.

## Choose a verification level

Snapshot and history comparisons take `DiffMode::Fast` by default through `DiffMode::default()`. This checks the recorded names, types, lengths and content digests from authenticated manifests. A lost block can leave those records intact.

Select `DiffMode::Verify` to read and authenticate every selected version, including one-sided files. Each side uses its own credentials and recovery options. Inspect `report.left` and `report.right` for incidents, reconstructions and unresolved issues. Successful reconstruction leaves the source unchanged. See [protection and inspection](PARITY.md) for whole-store checks.

## Find changed paths

```rust,no_run
use steady_backup::{diff::*, store::*, *};
use std::io;

fn changes<S: ReadStore>(repo: &Repository<S>, a: SnapshotId,
                         b: SnapshotId) -> io::Result<(DiffReport, Vec<(Id, Id)>)> {
    let view = DiffView::Repository(repo);
    let mut pairs = Vec::new();
    let report = diff::snapshots((&view, a), (&view, b), DiffMode::Fast, |change| {
        if let (Some(old), Some(new)) = (change.left, change.right) {
            if change.kind == ChangeKind::Modified {
                pairs.push((old.version, new.version));
            }
        }
        Ok(())
    })?;
    Ok((report, pairs))
}
```

Names match byte for byte, including case and accents. An opaque stream named `a/b` and the tree path `a/b` belong to separate namespaces. A directory replacing a file is a type change. Entry timestamps and application metadata are reported separately.

A removed file and an added file can receive a `possible_rename` hint when their content matches uniquely across both complete inventories. Both events remain. Copying a file and deleting the original has the same effect. Duplicate content or incomplete views prevent a unique match.

## Compare full histories

```rust,no_run
use steady_backup::{diff::*, store::*, *};
use std::io;

fn history<A: ReadStore, B: ReadStore>(a: &Repository<A>,
                                       b: &Repository<B>) -> io::Result<DiffReport> {
    diff::repositories(&DiffView::Repository(a), &DiffView::Repository(b),
                      DiffMode::Verify, |group| {
        println!("{} vs {} backups", group.left.len(), group.right.len());
        Ok(())
    })
}
```

Two backups have equivalent content when their types, full names, entry kinds and bytes match. A new repository key can change every ID while preserving that content. An in-memory digest over the sorted entries groups equivalent backups. Dates and application metadata are compared separately in publication order for equal counts.

If one side has two copies and the other has one, the group reports both counts. It cannot say which copy survived. Positions preserve the visible order. `order_changed` compares the relative ranks of groups present equally often on both sides. Technical publications, grants and standalone versions are outside backup history. A matching history cannot establish common ancestry or freshness.

## Understand partial results

Use `DiffView::Granted(&reader, &[1, 2])` to select the union of two deliveries. All three comparisons honor each side's grants. A restricted reader sees only authorized names and versions. Grant ordinals identify deliveries. Use the snapshot IDs in their authorized entries for comparisons.

Automatic parity recovery uses the owner's private repair catalog. A restricted reader can compare all readable granted versions. If a granted block is damaged, the owner can recover it separately without sharing an owner key.

- `OnlyVisible` means the visible entries differ and the comparison cannot prove absence beyond the selected view.
- `Unverified` marks a comparison affected by missing evidence or a failed check. Unrelated comparisons continue. A missing catalog entry may have no readable name.
- `report.complete()` means both selected checks finished without gaps. Always inspect `mode` and both `restricted` flags. Two matching partial views cannot certify two entire repositories.

## Cost and limits

A file comparison takes one logical pass. The bounded search can combine changes when a large insertion moves matching bytes outside its window. Such a fallback is marked `coarse`. The edit list need not be minimal. Index reads, network retries and parity repair may fetch an object more than once. A later request for byte detail starts a new comparison.

See [algorithms and memory bounds](ALGORITHMS.md#compare-backups) for the cost of each level.
