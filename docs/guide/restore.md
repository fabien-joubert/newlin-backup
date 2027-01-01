# Restore a folder

Use the `objects` folder and key from [your backup](backup.md). Pick a new destination called `restored` beside it. Leave your original documents untouched.

![A repository and its key open a read-only view. The selected files are checked for length and content.](../figures/restore.svg "You can do this on another machine with the same repository and key.")

> [!WARNING]
> Keep the restore folder private. Its contents are no longer encrypted by Newlin.

## Choose a snapshot

Use the ID returned by `backup`. If you lost it, open the repository as shown below and call `repo.snapshots()?`. The list runs from oldest to newest. Pick a directory snapshot and use its full `id`. A new repository may have no snapshots yet.

```rust,no_run
use newlin::{Owner, Disk, Repository, SnapshotId};

fn restore(owner: &Owner, id: SnapshotId) -> std::io::Result<()> {
    let store = Disk::new("objects")?;
    let repo = Repository::open_read_only(store, owner)?;
    repo.restore(id, "restored")
}
```

## See what would be restored

Call `repo.dry_run_tree(id, "restored", Default::default())?` and then `advance` on the returned session. Review each proposed path, warnings and the estimated space per disk. The default preview leaves the destination untouched. Choose `Full` to check the file bytes too.

The [dry run example](../reference/PREVIEW.md) shows how to list files, resume a pause and decide whether to restore.

## Continue after a power cut

Reopen the backup, choose the same snapshot and keep the restore folder private. Call `repo.resume_tree(id, "restored")?`. Newlin checks each existing file against the snapshot and restores missing files. If you edited a file, your edit stays in place. Look for the saved version under a free name.

Check `reused_files`, `restored_files` and `tree.report_path` in the [resume report](../reference/RESTORE.md#resume-an-interrupted-tree).

## When two names collide

If your disk treats `Photo.jpg` and `photo.jpg` as one name, Newlin keeps both files. One receives a free name such as `photo (2).jpg`. Look for `.steady-renames.jsonl` or a numbered variant in the restored folder. It lists changed paths in cleartext. Protect it like the files. If nothing changes, no report is created.

For exact names, restore the snapshot on a compatible disk. See [the report and examples](../reference/NAMING.md).

## Check the restored folder

Call `repo.verify_restored_tree(id, "restored", DiffMode::Fast, visitor)?` to check the original names and read every matching file from disk. The visitor receives identical, missing, different, extra and unreadable entries. Use `report.is_match()` for the final answer.

If a plan renames files, use `plan.execute_tree` and call `verify` on its result. Choose `DiffMode::Verify` to compare bytes directly with the backup. See [both examples](../reference/RESTORE.md#verify-a-restored-folder).

## Restore just one file

For one file, use `repo.browse(id, Default::default())?.restore_file("photos/a.jpg", "recovered.jpg")?`. Choose a new destination. You can also [list a folder or resume a long search](../reference/NAVIGATION.md).

## Check the result

On success, the files in `restored` match the bytes saved in that snapshot. Open a file you know and check that you chose the right version. See [why byte order matters](../reference/PROOFS.md) for a worked example.

Before restoring, you can [check a file or snapshot](../reference/INTEGRITY.md) or [compare a saved file with a local file](../reference/DIFF.md).

> [!ERROR]
> A failed restore can leave files in the destination. Keep the original backup, fix the problem and resume in the same private folder. If damage prevents a full restore, [inventory the files you can still recover](../reference/SALVAGE.md).

See [What if…?](what-if.md) for help with interruptions, lost keys and damaged backups.
