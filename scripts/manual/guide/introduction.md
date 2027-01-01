# Introduction

Steady Backup is a Rust library for saving files and getting them back. You give it a folder and a password. It stores an encrypted copy on [local disk or S3](backends.md).

**Protocol V4** is the first version proposed for stabilization through human review. You can open a repository made with 0.6.0 directly. Keep an independent copy and test a restore.

The backup and restore logic uses memory-safe Rust without `unsafe` blocks. Five functions in the local disk adapter use `unsafe` for operating system calls. Native dependencies have their own safety requirements.

We build and test on **Linux, macOS and Windows**. Unit tests cover file layouts, block order and error handling. Each platform also restores backups written on the other two. Our mathematical proofs explain when [a restore reproduces every byte](../../../PROOFS.md) and how [parity recovers missing data](../../../PARITY-PROOF.md). See [what happens when two writers compete](../../../PUBLICATION-PROOF.md), [what a resumed audit can tell you](../../../AUDIT-PROOF.md), [how changed names are confirmed](../../../NAMING.md) and the [guarantee matrix](../../../GUARANTEES.md#guarantee-matrix).

![A folder goes into encrypted storage. The password unlocks a copy in a different folder.](../figures/introduction.svg "Keep the password somewhere separate from the backup.")

## What gets saved?

A **repository** holds all the backups you make in one place. Each backup adds a **snapshot**, a record of the files as the library read them. If you edit a document tomorrow and back up again, you can still restore today’s version.

## What do I need to get it back?

Keep the repository and the original password or key. A fresh machine with the library and access to those objects can find your snapshots. You can lose the old computer and its cache. Losing the secret can make every copy unreadable.

Explore the [features](features.md) or try your first backup. [Back up a folder](backup.md), then [restore it to a new folder](restore.md) and check the result before you rely on it.
