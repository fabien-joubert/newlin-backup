# Introduction

Newlin is a Rust library for encrypted backups on [disk or S3](backends.md). Save a folder today and restore it on another machine, even if the original computer is gone.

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

We build and test on **Linux, macOS and Windows**. Unit tests cover file layouts, block order and error handling. Each platform also restores backups written on the other two. Our mathematical proofs explain when [a restore reproduces every byte](../reference/PROOFS.md) and how [parity recovers missing data](../reference/PARITY-PROOF.md). See [what happens when two writers compete](../reference/PUBLICATION-PROOF.md), [what a resumed audit can tell you](../reference/AUDIT-PROOF.md), [how changed names are confirmed](../reference/NAMING.md) and the [guarantee matrix](../reference/GUARANTEES.md#guarantee-matrix).
