# Back up a folder

This example saves a folder called `documents`. Create an empty, private folder called `objects` beside it. Keep the two folders separate and pause edits while the backup runs.

The snapshot keeps valid V5 names exactly as read, including differences in case or accents. A [tree restore](../reference/NAMING.md) adapts names only when the destination needs it.

## Check a folder first

Run this before creating a repository. It reads reachable files once, reports problems as it goes and leaves the repository untouched.

```rust,no_run
use newlin::backup::diagnose_tree;

fn check_folder() -> std::io::Result<()> {
    let report = diagnose_tree("documents", |issue| {
        eprintln!("{:?}  {:?}", issue.path, issue.kind);
        Ok(())
    })?;
    if !report.is_clean() {
        return Err(std::io::Error::other("Fix the reported source problems first"));
    }
    println!("{} files, {} bytes read", report.files, report.bytes_read);
    Ok(())
}
```

With an open repository, `repo.diagnose_tree("documents", on_issue)` also checks for overlap with local storage. Both calls read file contents to catch errors partway through a file. A directory that cannot be opened can hide other problems.

For **one pass including backup**, call `repo.backup_tree_checked("documents", on_issue)` on a writer. It publishes only if the whole source passes. The standalone check followed by a backup reads the source twice. Choose the [check that fits your workflow](../reference/ARCHITECTURE.md#diagnosing-a-source).

## Save the first snapshot

Generate an owner key with `Owner::generate()?` and securely save its seed before calling this function. Reserve an empty destination. After an uncertain result, [check for a completed first publication](../reference/GUARANTEES.md#initialization-and-recovery) before retrying.

```rust,no_run
use newlin::{Owner, Disk, Repository, SnapshotId};
use std::path::Path;

fn backup(owner: &Owner) -> Result<SnapshotId, Box<dyn std::error::Error>> {
    let store = Disk::new("objects")?;
    let mut repo = Repository::init(store, owner)?;
    let saved = repo.backup(Path::new("documents"))?;
    Ok(saved.snapshot.id)
}
```

> [!INFO]
> Newlin also builds an encrypted [path index](../reference/NAVIGATION.md#build-or-repair-the-index). Check `repo.last_index_attempt()` to see whether it succeeded. You can rebuild it later without repeating the backup.

Keep the returned ID to select this exact snapshot. You can also find it later with `repo.snapshots()?`.

![The second backup keeps the first two blocks and adds only the changed block.](../figures/backup.svg "Both snapshots stay available. Unchanged blocks share the same stored bytes.")

## Back up again

Replace `Repository::init` with `Repository::open` and run the same code. The library reads the files again, reuses matching blocks and adds a snapshot. It checks new writes as it goes. To inspect older data too, run `repo.check()?` and review the report.

If the connection drops, reopen the repository and check the snapshot list before retrying. To [retry without duplicating a backup](../reference/PUBLICATION-PROOF.md), use `backup_once` with an operation ID saved before the first attempt. With optional parity, `ProtectionIncomplete` means the snapshot already exists. [Resume protection](../reference/PARITY.md#resume-after-a-protection-failure) for that snapshot.

## Share selected versions

After you authenticate a recipient, call `grant` with the versions they may read. Keep the returned receipt. Its `ordinal` identifies the grant and its `snapshot` identifies the signed decision. Check `receipt.delivery` separately. If delivery fails, the decision still stands, even after revocation. Call `deliver_pending()` when the mailbox is available again.

The same rule applies to `grant_delegable` and `accept`. If your application needs to retry publication after a lost response, use the [operation ID variants](../reference/GUARANTEES.md#authority-and-access) from the first attempt.

Next, [restore your folder](restore.md).
