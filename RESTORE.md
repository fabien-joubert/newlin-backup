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
- **Directory tree.** Call `restore_reported(id, destination, None)` with a new or empty private directory under an existing parent. Inspect the returned integrity report. A separate [local name report](NAMING.md) records automatically changed paths. After interruption, [resume the same tree](#resume-an-interrupted-tree).
- **Named stream.** Call `restore_reported((id, name), writer, None)`. Use a private temporary output. Accept the data and returned metadata only on success. A stream name is an application identifier, never a trusted filesystem path.
- **Known version.** Call `restore_reported(version_id, writer, None)` for a single version. A version handle selects content but grants no access on its own.

A successful full restore verifies the bytes captured for the selected version. A partial read checks only the data it touches. See [what bitwise equality means](ARCHITECTURE.md#bitwise-restoration).

## Resume an interrupted tree

Reopen the repository and supply the **same snapshot ID** and private destination. Stop other writers first. A normal tree restore still requires a new or empty folder. Only the explicit resume operation accepts existing contents.

```rust,no_run
use steady_backup::{store::ReadStore, Repository, SnapshotId};

fn resume<S: ReadStore>(repo: &Repository<S>, id: SnapshotId) -> std::io::Result<()> {
    let report = repo.resume_tree(id, "restored")?;
    println!("{} files verified locally, {} restored",
             report.reused_files, report.restored_files);
    if let Some(path) = report.tree.report_path {
        println!("New path changes in {path:?}");
    }
    Ok(())
}
```

The reader validates the complete tree catalog and the selected V3 manifests. It carries each authenticated 32-byte digest through the local sort. The repository needs no new object or checkpoint. You can resume an ordinary restore that began before this API existed.

| Destination state | Action |
| --- | --- |
| Missing file | Decode the full version, verify it and publish exclusively. An interrupted staging file is never accepted as a prefix. |
| Existing file of the expected length | Read to EOF and compare BLAKE2b-256 with the authenticated digest. An equal timestamp or length alone cannot establish equality. Matching files keep their local metadata. |
| Different length, digest or entry type | Keep the local entry. Try the normal [alternative names](NAMING.md), verifying an existing candidate before reusing it. If necessary, install a fresh copy under a free name. |
| Existing directory | Check its type and descend. Directory modification times are applied on exit. Unrelated files and abandoned temporary files remain in place. |
| Link, read error or failed authentication | A link on the selected path, a hard-linked file offered for reuse or an inconclusive read stops the pass. Keep completed files and resolve the problem before retrying. |

For example, a local edit to `notes.txt` survives. The selected bytes may appear in `notes (2).txt`. A further pass checks that copy too. Aliases on case-insensitive or Unicode-normalizing filesystems cannot make one physical file count twice among siblings. The resolver follows its own candidate order. It never trusts a previous JSON Lines report to choose a path. If names, volume rules or occupants change, it may choose a new path. It does not search arbitrary locations for moved files.

Use `resume_tree_with_options` for one `ResumeEvent` per completed entry, including previously renamed paths. Compare `event.entry.name` with `event.path` and inspect `event.action`. Callbacks run during the pass and can return an error to stop. Only a successful return covers the whole tree. Inspect the returned integrity report for repository damage and parity recoveries. A new rename report covers newly attempted name changes on this pass. Use a fresh custom report path each time.

Keep the tree and its ancestors private and stable throughout, including during callbacks. File identities must be stable and distinct on the destination filesystem. A second interruption can leave additional completed entries. Resume repeats local checks each time. It does not guarantee that the repository still holds readable payloads for files verified locally. Use an [integrity audit](INTEGRITY.md) for that question. See [resume costs](ALGORITHMS.md#resuming-a-tree).

## Verify a restored folder

Choose the exact tree snapshot. Keep the folder and its ancestors private and stable, including during callbacks. Verification reopens the directory and reads local files. It never writes to the destination or repairs the repository.

```rust,no_run
use steady_backup::{diff::DiffMode, store::ReadStore, Repository, restore::RestoreStatus, SnapshotId};

fn check<S: ReadStore>(repo: &Repository<S>, id: SnapshotId) -> std::io::Result<bool> {
    let report = repo.verify_restored_tree(id, "restored", DiffMode::Fast, |item| {
        if item.status != RestoreStatus::Identical {
            eprintln!("{:?} {:?}", item.path, item.status);
        }
        Ok(())
    })?;
    Ok(report.is_match())
}
```

**When the plan chooses names**, retain the result of `execute_tree`. This replaces the ordinary execution call for that restore. Reuse the handle for later checks in the same process.

```rust,no_run
use steady_backup::{diff::DiffMode, restore::ExecutionMode, store::ReadStore, restore::RestorePlan};

fn install_and_check<S: ReadStore>(plan: RestorePlan<'_, S>) -> std::io::Result<bool> {
    let installed = plan.execute_tree(ExecutionMode::Adaptive, |_| Ok(()))?;
    let report = installed.verify(DiffMode::Verify, |item| {
        let original = item.expected.as_ref().map(|e| e.name.as_str());
        eprintln!("{original:?} -> {:?} {:?}", item.path, item.status);
        Ok(())
    })?;
    Ok(report.is_match())
}
```

The handle keeps confirmed renames, including descendants, relocated entries and adaptive changes. Strict execution works too. Only the generated report's regular-file path and the recovery container itself are excluded. Its children are checked. The local JSON Lines file has no authority over the comparison. After restart or without a handle, `verify_restored_tree` checks literal snapshot names. An alias then appears as a missing original and an extra path. A local report also counts as extra.

| Status | Meaning |
| --- | --- |
| `Identical` | Exact destination name and type, with matching file content. Directory children have separate results. |
| `Missing` | The expected spelling is absent. A missing directory also leaves its expected descendants missing. |
| `Different` | Bytes or entry type differ. A link at an expected path is a type change. |
| `Extra` | A local name has no expected entry. Extra directories are traversed. Extra file contents are outside the comparison. |
| `Unreadable(kind)` | A required read failed or was unstable. An inaccessible subtree leaves expected descendants uncertain. Other checks continue. |

Both modes authenticate the full catalog before reporting paths. **Fast** hashes each paired local file through EOF and compares its length and BLAKE2b-256 digest with the authenticated manifest. This relies on collision resistance and makes no assertion about current payload availability. **Verify** uses [diff::files](DIFF.md#compare-a-file) on the saved version and the reopened file. A failed stream invalidates that comparison even after a difference was observed. Missing and type-changed entries do not trigger payload downloads. For a repository-wide check use [audit](INTEGRITY.md).

Use `is_match()` after successful completion. Counts include files and directories and exclude the root. A root, catalog, scratch or callback failure aborts the pass and leaves earlier events provisional. Inspect `report.source` for repository incidents and recoveries, separately from the installation's `installed.integrity`. No links are traversed. Timestamps, permissions, hard-link relationships and durability are outside the comparison. Concurrent modifications may escape detection. See [costs and memory limits](ALGORITHMS.md#checking-a-restored-tree).

## If objects are damaged

Owner reads can reconstruct covered objects in memory. An operation can return the exact original bytes and report damaged storage at the same time. Inspect the incidents even after a successful restore. The reader automatically tries [historical protection](PARITY.md#search-older-protection) when current protection cannot supply the bytes.

If strict discovery fails, start a [read-only inventory](SALVAGE.md#build-the-inventory). You can do this with a global or restricted key. The following steps apply when the repository opens normally.

1. Preserve every available copy. Use `check()` to diagnose the source and inspect protection coverage. A failed or interrupted diagnostic is incomplete.
2. If sufficient data survives, call `repair(empty_store)` to build a separate copy. A scoped reader needs the owner's help. If the owner key or required bootstrap information is lost, parity alone cannot unlock the repository.
3. Reopen the destination independently. Use `verify_all(16, |_| Ok(()))` for a strict check and inspect protection separately. Restore the selected content before relying on the new copy. Keep another independent backup.

See [how reconstruction works](READER.md#reconstruct-a-missing-object) and [the limits of protection](GUARANTEES.md#optional-protection). The [compatibility policy](COMPATIBILITY.md) explains what to retain with a long-lived backup.
