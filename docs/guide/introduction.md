# Introduction

Newlin is a **Rust backup library** that lets your application save, compare and restore versions of files and folders.

**Git-like history for encrypted backups, built into your Rust app.**

- **Linux, macOS and Windows.** We [test restores across platforms](#what-has-been-tested) by having each system restore backups made on the other two.
- **Local or remote storage.** Use the same backup and restore API for a [local drive](backends.md#local-disk) or an [S3-compatible service](backends.md#s3-compatible-storage).
- **Runs inside your app.** Call the [Rust API](backup.md) directly. Local backups need no separate server or database.
- **Deduplication by default.** Newlin [reuses unchanged blocks](how-it-works.md#saving-a-second-version) even within large files. It [rereads the source](performance-and-storage.md) on each backup.
- **Encryption and access control.** [Authenticated encryption](how-it-works.md#who-can-read-the-book) protects file contents and paths by default. You can [share selected snapshots](../reference/GUARANTEES.md#authority-and-access) without revealing the owner key.
- **Verifiable restores.** [Check a file or the entire repository](../reference/INTEGRITY.md) for damage, then [compare a restored folder](restore.md#check-the-restored-folder) with its snapshot. Our [mathematical proofs](../reference/PROOFS.md) explain when a restore reproduces every byte.
- **Free and open source.** Newlin is available under the [Mozilla Public License 2.0](../../LICENSE).

**[Add Newlin to your Rust app →](backup.md)**

**Continuity by design.** With the repository and its owner key, your app can restore files and keep making backups on a new machine, even if the original computer is gone. [See the philosophy behind Newlin →](faq.md#why-is-it-called-newlin)

> [!CRITICAL]
> Save a separate copy of the owner key before your first backup. Each V5 repository has its own key. Newlin cannot reset it.

![A folder goes into encrypted storage. The key unlocks a copy in a different folder.](../figures/introduction.svg "Keep the key somewhere separate from the backup.")

## What gets saved?

A **repository** holds all the backups you make in one place. Each backup adds a **snapshot**, a record of the files as the library read them. If you edit a document tomorrow and back up again, you can still restore today’s version.

[Inside a V5 repository](repository-layout.md) follows one snapshot from the files on disk to the bytes of a restored stream.

## What do I need to get it back?

Keep the repository and the original key. A fresh machine with the library and access to those objects can find your snapshots. You can lose the old computer and its cache. Losing the secret can make every copy unreadable.

Explore the [features](features.md) and [how it works](how-it-works.md), or try your first backup. [Back up a folder](backup.md), then [restore it to a new folder](restore.md) and check the result before you rely on it.

## What has been tested?

The backup and restore logic uses memory-safe Rust without `unsafe` blocks. Five functions in the local disk adapter use `unsafe` for operating system calls. Native dependencies have their own safety requirements.

Unit tests cover file layouts, block order and error handling. Each platform restores backups written on the other two. We also prove how [parity recovers missing data](../reference/PARITY-PROOF.md). See [what happens when two writers compete](../reference/PUBLICATION-PROOF.md), [what a resumed audit can tell you](../reference/AUDIT-PROOF.md), [how changed names are confirmed](../reference/NAMING.md) and the [guarantee matrix](../reference/GUARANTEES.md#guarantee-matrix).
