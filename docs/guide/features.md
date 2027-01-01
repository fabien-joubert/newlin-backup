# Features

Newlin lets your Rust app save, compare and restore encrypted snapshots much like you would work with commits in Git. Snapshots share unchanged blocks across versions of any file, from a text document to a virtual disk image.

## Back up your data

- [Back up a folder](backup.md) or save a stream of data, such as a database export.
- Encrypt file contents and paths with a key. Store the backup on [local disk or S3](backends.md).
- Keep earlier versions without storing unchanged data twice. Newlin also compresses new data when it saves space.
- Give someone [read access](../reference/GUARANTEES.md#authority-and-access) to selected versions.

## Find and restore files

- [Browse a snapshot](../reference/NAVIGATION.md) to find and restore a single file.
- [Compare two snapshots](../reference/DIFF.md) to see which files changed.
- [Preview a restore](../reference/PREVIEW.md) to see where files will go and how much space they need.
- [Restore a whole folder](restore.md) on another computer using the repository and your key.
- [Resume an interrupted restore](../reference/RESTORE.md#resume-an-interrupted-tree) without overwriting local edits.

## Check and recover data

- [Check a file, a sample or the whole repository](../reference/INTEGRITY.md) for damage.
- [Compare a restored folder](restore.md#check-the-restored-folder) with the saved snapshot.
- Store [extra recovery data](../reference/PARITY.md) to rebuild some missing or damaged parts of a backup.
- [Salvage intact files](../reference/SALVAGE.md) from a damaged repository.

Next, see [how it works](how-it-works.md) with two versions of the same file.
