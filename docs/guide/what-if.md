# What if…?

An error can arrive after a snapshot has been saved. Keep the original files, any backup receipt and the operation ID if you have one. Reopen the repository and check what is there before starting another backup.

## The power goes out during creation

Use the owner key you saved before `init` and try `Repository::open`. If the first publication succeeded, continue with that repository. If the store is empty, retry `init`. An empty subdirectory, temporary file or S3 probe counts as occupied. Preserve partial contents and choose a new empty destination. Resolve read errors before drawing any conclusion about what was saved.

## The power goes out during a backup

Newlin writes data first, then adds a signed record that makes the new snapshot visible. Earlier snapshots stay in place as long as the storage keeps its existing data.

![Before the signed record, the new snapshot is absent. After it, the snapshot exists even if the reply is lost. Optional protection can finish later.](../figures/backup-interruption.svg "The signed record decides whether a snapshot exists. The confirmation can be lost on the way back.")

If the interruption came first, some unused data may remain. Leave it alone. If the snapshot exists but protection stopped, keep the returned request and [resume protection](../reference/PARITY.md#resume-after-a-protection-failure). You can finish that step without reading the original folder again.

## The connection to S3 drops

> [!NOTE]
> A timeout alone cannot tell you whether the last write reached storage. Restore connectivity, reopen the repository and check the snapshot list.

If the application saved an operation ID **before** the first attempt, it can [retry with that ID](../reference/PUBLICATION-PROOF.md#where-the-backup-becomes-visible) and identical input. A repeat with a fresh ID can create a second snapshot. If the input has changed, treat it as a new backup.

## A file changes while it is being read

A detected size change or failed stability check stops the snapshot from being saved. Some edits can go undetected, especially across several files. The backup may contain an earlier version of one file and a later version of another.

Pause the application making the edits, use a frozen copy of the folder or ask the application for a consistent export. Then [check the source](backup.md#check-a-folder-first) and back it up again.

## Two backups start together

On one shared store that honors exclusive creation, only one writer can claim the next place in the history. The other can leave unused data but cannot replace the winning entry. [Reopen after a conflict](../reference/PUBLICATION-PROOF.md#what-follows-for-concurrent-writers) and check which operation succeeded before retrying.

Keep one active location for new backups. Two independently writable copies can develop different histories with no automatic merge.

## A restore stops halfway

Some files may already be complete. Keep the destination private and [resume the same snapshot in the same folder](restore.md#continue-after-a-power-cut). Newlin checks existing files, restores missing ones and preserves local edits by choosing a free name for the saved version.

For a stream sent to another application, discard the entire failed output and start again. The final check can fail after part of the file has arrived.

## My computer is gone

If the repository survived elsewhere, use a compatible application on another machine. Supply the original key and, for S3, storage access. [Restore to a new folder](restore.md) and check the result. Losing the only drive containing both the source and its backup can mean losing both.

## I lose my key

There is no key reset. Look for an independent copy of the secret. An existing reader may still be able to recover versions they were granted. Without a usable secret, the encrypted contents can remain unreadable even if every stored piece is intact.

## A block shared by several backups is damaged

Every version that needs that block may be affected. A newer snapshot can refer to the very same stored bytes. Run a [recoverability check](../reference/INTEGRITY.md#choose-a-level-and-a-target) and look for an independent copy. If reconstruction succeeds, [repair into a separate location](../reference/PARITY.md#repair-a-separate-copy) and verify it.

## Someone deletes part of the repository

Stop writing to the affected copy. Preserve what remains and compare it with an independent copy and any saved snapshot IDs. Missing data can prevent opening the repository. If only the newest records disappear, an older history can still look valid.

Try restoring from an intact copy. If the history is broken, [salvage](../reference/SALVAGE.md) may still recover individual files. A recovered file alone cannot establish that the folder is complete or that you found its latest version.

## Too many pieces are missing

Protection applies to each group separately. With two recovery pieces, losing three data pieces in one group exceeds its capacity, even if other groups are untouched. Look for another copy of the missing data. Files that use only surviving pieces may still be recoverable.

See the [guarantees and their limits](guarantees.md) for what each successful operation establishes.
