# Introduction

Newlin is a **Rust backup library** for applications that save and restore files on [local disk](backends.md#local-disk) or [S3-compatible storage](backends.md#s3-compatible-storage).

**Git-like history for encrypted backups, built into your Rust app.**

To reduce writes, Newlin reuses unchanged blocks even inside large files. [Deduplication](how-it-works.md#saving-a-second-version) and [authenticated encryption](how-it-works.md#who-can-read-the-book) are on by default. Built-in [access controls](../reference/GUARANTEES.md#authority-and-access) let you share selected snapshots without handing over the owner key.

Newlin supports **Linux, macOS and Windows**. We [test restores across all three operating systems](#what-has-been-tested) and use [mathematical proofs](../reference/PROOFS.md) to show when a restore reproduces every byte.

**[Add Newlin to your Rust app →](backup.md)**

**Continuity by design.** With the repository and its owner key, your app can restore files and keep making backups on a new machine, even if the original computer is gone. [See the philosophy behind Newlin →](faq.md#why-is-it-called-newlin)

> [!CRITICAL]
> Save a separate copy of the owner key before your first backup. Each V5 repository has its own key. Newlin cannot reset it.

![A folder goes into encrypted storage. The key unlocks a copy in a different folder.](../figures/introduction.svg "Keep the key somewhere separate from the backup.")

## What gets saved?

A **repository** holds all the backups you make in one place. Each backup adds a **snapshot**, a record of the files as the library read them. If you edit a document tomorrow and back up again, you can still restore today’s version.

## What do I need to get it back?

Keep the repository and the original key. A fresh machine with the library and access to those objects can find your snapshots. You can lose the old computer and its cache. Losing the secret can make every copy unreadable.

Explore the [features](features.md) and [how it works](how-it-works.md), or try your first backup. [Back up a folder](backup.md), then [restore it to a new folder](restore.md) and check the result before you rely on it.

## What has been tested?

The backup and restore logic uses memory-safe Rust without `unsafe` blocks. Five functions in the local disk adapter use `unsafe` for operating system calls. Native dependencies have their own safety requirements.

Unit tests cover file layouts, block order and error handling. Each platform restores backups written on the other two. We also prove how [parity recovers missing data](../reference/PARITY-PROOF.md). See [what happens when two writers compete](../reference/PUBLICATION-PROOF.md), [what a resumed audit can tell you](../reference/AUDIT-PROOF.md), [how changed names are confirmed](../reference/NAMING.md) and the [guarantee matrix](../reference/GUARANTEES.md#guarantee-matrix).
