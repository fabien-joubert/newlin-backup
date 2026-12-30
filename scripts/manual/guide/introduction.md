# Introduction

Steady Backup is a Rust library for saving files and getting them back. You give it a folder and a password. It stores an encrypted copy on [local disk or S3](backends.md).

![A folder goes into encrypted storage. The password unlocks a copy in a different folder.](../figures/introduction.svg "Keep the password somewhere separate from the backup.")

## What gets saved?

A **repository** holds all the backups you make in one place. Each backup adds a **snapshot**, a record of the files as the library read them. If you edit a document tomorrow and back up again, you can still restore today’s version.

## What do I need to get it back?

Keep the repository and the original password or key. A fresh machine with the library and access to those objects can find your snapshots. You can lose the old computer and its cache. Losing the secret can make every copy unreadable.

Start by [backing up a folder](backup.md), then [restore it to a new folder](restore.md) and check the result before you rely on it.
