# Back up a folder

This example saves a folder called `documents`. Create an empty, private folder called `objects` beside it. Keep the two folders separate and pause edits while the backup runs.

The snapshot keeps valid V3 names exactly as read, including differences in case or accents. A [tree restore](../../../NAMING.md) adapts names only when the destination needs it.

## Save the first snapshot

Pass your password as bytes from your application. Keep a separate copy of the password.

```rust,no_run
use steady_backup::{Credentials, Disk, Repository, SnapshotId};
use std::path::Path;

fn backup(password: &[u8]) -> Result<SnapshotId, Box<dyn std::error::Error>> {
    let store = Disk::new("objects")?;
    let mut repo = Repository::init(store, Credentials::Password(password))?;
    let saved = repo.backup(Path::new("documents"))?;
    Ok(saved.snapshot.id)
}
```

The library also builds an encrypted [path index](../../../NAVIGATION.md#build-or-repair-the-index). Check `repo.last_index_attempt()` if you need to know whether it succeeded. You can rebuild it later without repeating the backup.

Keep the returned ID to select this exact snapshot. You can also find it later with `repo.snapshots()?`.

![The second backup keeps the first two blocks and adds only the changed block.](../figures/backup.svg "Both snapshots stay available. Unchanged blocks share the same stored bytes.")

## Back up again

Replace `Repository::init` with `Repository::open` and run the same code. The library reads the files again, reuses matching blocks and adds a snapshot. It checks new writes as it goes. To inspect older data too, run `repo.check()?` and review the report.

If the connection drops, reopen the repository and check the snapshot list before retrying. To [retry without duplicating a backup](../../../PUBLICATION-PROOF.md), use `backup_once` with an operation ID saved before the first attempt. With optional parity, `ProtectionIncomplete` means the snapshot already exists. [Resume protection](../../../PARITY.md#resume-after-a-protection-failure) for that snapshot.

Next, [restore your folder](restore.md).
