# Restore a backup

On a fresh machine, start with the repository objects and the original owner password or key. You can list the available snapshots and restore a file without a local database, an old cache or another service.

![The repository and owner secret open a read-only view. Select one version and check the file length and digest.](scripts/manual/figures/restore.svg "Restoring a version on a fresh machine.")

Use a [dry run](PREVIEW.md) to review the paths, available space and possible conflicts first. Existing restore calls also work without a preview.

## Choose a recovery path

| What you have | Where to start |
| --- | --- |
| An intact copy and the owner's secret | [Open read-only](#open-read-only) and select a backup |
| Missing or damaged objects | [Check recovery coverage](#if-objects-are-damaged) before retiring any copy |
| A broken journal, damaged catalog or missing delivery | [Inventory and salvage individual versions](SALVAGE.md) |
| A reader secret and authenticated repository identity | [Open a restricted grant](READER.md#read-a-restricted-grant) |
| The objects and credentials, but no original program | [Implement a reader](READER.md) and check it against the [reference vectors](VECTORS.md) |

Use a compatible V3 reader. The examples use the Rust library. Keep the source unchanged and choose a new private destination outside the repository. For remote storage you also need permission to fetch and list the objects.

## Open read-only

Use the unlock method selected when the repository was created. Supply the original password bytes without adding a newline or applying Unicode normalization. For key mode, pass the original 32-byte owner seed with `Credentials::Key`. A password converted to 32 bytes is not a substitute.

```rust,no_run
use steady_backup::{Credentials, Disk, Repository, SnapshotId};
use std::io::Result;
use std::path::Path;

fn list(objects: &Path, password: &[u8]) -> Result<Vec<SnapshotId>> {
    let store = Disk::new(objects)?;
    let repo = Repository::open_read_only(store, Credentials::Password(password))?;
    Ok(repo.snapshots()?.into_iter().map(|s| s.id).collect())
}
```

The result is ordered by publication, oldest first. An empty list is valid for a new repository. The latest visible backup may be older than the last backup actually made. A consistent old copy can pass every content check.

## Select and restore

Use the complete snapshot ID, including its random suffix. Check `snapshot_info(id)`. Use `entries(id)` when you need the full inventory and its global manifest checks. Names and version IDs belong to this particular backup. Choose the tree or streams path according to its kind.

- **One tree file.** [Browse the snapshot](NAVIGATION.md) and call `view.restore_file("photos/a.jpg", "recovered.jpg")?`. Use an explicit new destination. If uniqueness is uncertain, inspect `view.lookup` and select a recoverable version explicitly.
- **Directory tree.** Call `restore_reported(id, destination, None)` with a new or empty private directory under an existing parent. Inspect the returned integrity report. A separate [local name report](NAMING.md) records automatically changed paths. After interruption keep completed files separate and retry in a fresh destination.
- **Named stream.** Call `restore_reported((id, name), writer, None)`. Use a private temporary output. Accept the data and returned metadata only on success. A stream name is an application identifier, never a trusted filesystem path.
- **Known version.** Call `restore_reported(version_id, writer, None)` for a single version. A version handle selects content but grants no access on its own.

A successful full restore verifies the bytes captured for the selected version. A partial read checks only the data it touches. See [what bitwise equality means](ARCHITECTURE.md#bitwise-restoration).

## If objects are damaged

Owner reads can reconstruct covered objects in memory. An operation can return the exact original bytes and report damaged storage at the same time. Inspect the incidents even after a successful restore. The reader automatically tries [historical protection](PARITY.md#search-older-protection) when current protection cannot supply the bytes.

If strict discovery fails, start a [read-only inventory](SALVAGE.md#build-the-inventory). You can do this with a global or restricted key. The following steps apply when the repository opens normally.

1. Preserve every available copy. Use `check()` to diagnose the source and inspect protection coverage. A failed or interrupted diagnostic is incomplete.
2. If sufficient data survives, call `repair(empty_store)` to build a separate copy. A scoped reader needs the owner's help. If the owner key or required bootstrap information is lost, parity alone cannot unlock the repository.
3. Reopen the destination independently. Use `verify_all(16, |_| Ok(()))` for a strict check and inspect protection separately. Restore the selected content before relying on the new copy. Keep another independent backup.

See [how reconstruction works](READER.md#reconstruct-a-missing-object) and [the limits of protection](GUARANTEES.md#optional-protection). The [compatibility policy](COMPATIBILITY.md) explains what to retain with a long-lived backup.
