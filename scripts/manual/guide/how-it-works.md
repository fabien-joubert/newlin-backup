# How it works

On Monday you back up a folder containing a large illustrated book. On Tuesday you add a preface and back it up again. A month later, you want Monday’s version back. How can Steady Backup keep both versions without storing the whole book twice?

## Saving a second version

Each backup adds a **snapshot**, a record of what Steady Backup read. Pause edits while it reads the folder. You can [check for unreadable files](backup.md#check-a-folder-first) beforehand or check as you go and save the snapshot only if the whole folder passes. You can also back up a stream of data, such as a database export.

Steady Backup reads the book again and splits it into pieces called **blocks**. It uses **FastCDC** to choose where to cut based on the content. Adding a preface shifts the rest of the text, but the library can often find the same cuts again further down the file.

![Monday’s book uses blocks A, B and C. Tuesday’s longer opening becomes D, while B and C move to the right and stay identical.](../figures/block-reuse.svg "In this example, only D needs new storage for the book’s contents.")

To spot a possible match, Steady Backup gives each block a short, private fingerprint using **BLAKE2b**. It then compares the two blocks byte for byte before reusing one. This is **deduplication**. It saves space, but if a shared block disappears, both versions can be affected.

Steady Backup compresses new blocks with **Zstandard** and keeps the compressed copy only when it saves space. The default is level 1. You can turn compression off, favor speed or spend more time trying to shrink the backup.

## Who can read the book?

Steady Backup uses **XChaCha20-Poly1305** to encrypt file contents and paths and detect changes to encrypted data. The storage provider can still see how much you store and when you write.

- **With a password**, Steady Backup uses **Argon2id** to unlock the owner key. It takes time and memory to try each guess, making large numbers of guesses more expensive.
- **With a generated key**, you keep the owner key yourself. Save it somewhere safe before the first backup.

You can [share Monday’s version](../../../GUARANTEES.md#authority-and-access) without giving anyone your secret. Revoking access stops future sharing. It cannot take back a version someone already received.

## Where the history lives

The **repository** holds the encrypted blocks and the instructions for putting them back together. Steady Backup reads back what it just stored, then adds a signed entry to the history. An **Ed25519** signature lets readers check that the entry came from someone with the owner key. Tuesday’s backup leaves Monday’s entry in place.

The same layout works on [local disk and S3-compatible storage](backends.md). With access to the repository and your password or key, you can restore on a new computer without bringing over a local database.

## Finding what changed

[Compare the snapshots](../../../DIFF.md) to see which files changed, then compare the two versions of the book to locate the edits. You can also compare a saved file with your working copy, or compare the backup histories of two repositories.

A quick snapshot comparison uses recorded names and fingerprints. Choose full verification if you also want to know whether the saved files are still readable.

## Restoring Monday’s book

Choose Monday’s snapshot. Steady Backup follows its list of blocks, decrypts and decompresses them as needed, and assembles A, B and C in order. It checks the finished file’s length and fingerprint. You can go straight to Monday without undoing Tuesday’s edits.

- **One file.** [Browse the snapshot](../../../NAVIGATION.md) and restore just the book. An index helps find it without scanning every folder.
- **A whole folder.** [Preview the restore](../../../PREVIEW.md) to see the proposed names and space needed. If the destination treats two names as identical, Steady Backup finds a free name and reports the change.
- **An interrupted restore.** [Resume in the same folder](restore.md#continue-after-a-power-cut). Steady Backup rechecks completed files, fills gaps and keeps local edits by saving the restored version under another name.

## What parity adds

Suppose the part of the backup holding block B becomes unreadable. If you enabled **parity**, Steady Backup may be able to rebuild it. **Reed–Solomon** combines data from a group of stored pieces to create extra recovery pieces. Each covers the group, so you don’t have to predict which piece will fail.

![Five data pieces have one recovery piece. When the second data piece is lost, the other four and the recovery piece rebuild it.](../figures/reconstruction.svg "At 20% protection, this small group can lose one piece. A second loss in the same group would exceed its protection.")

[Parity](../../../PARITY.md) is **off by default**. For a full group of 20 data pieces, the available levels are **5%, 10%, 15% and 20%**. They add one, two, three or four recovery pieces respectively. The recommended 10% setting covers two losses in that group, including any lost recovery pieces. Smaller groups round up, so actual storage costs can be higher.

The snapshot is saved first. If protection stops halfway, [resume protection](../../../PARITY.md#resume-after-a-protection-failure) for that snapshot. Keep an independent copy too. Losing the whole drive or bucket takes its recovery pieces with it.

## Checking a backup

Choose **what to check** first. You can inspect a block, a file, a snapshot, the recovery pieces or the whole repository. A sample saves reading time and tells you only about the items selected. You can also spread a large check over several runs.

Then choose [how deeply to check](../../../INTEGRITY.md#choose-a-level-and-a-target). Here’s how the same book can give three different answers when its list of blocks is intact but B is missing.

![Structure finds a valid list of blocks. Integrity finds B missing. Recoverability rebuilds B and verifies the whole book.](../figures/check-levels.svg "The book can be recovered even though the stored copy still needs attention.")

- **Structure** checks the records that describe the file. It can miss damage inside the file.
- **Integrity**, the default for a targeted check, reads and verifies the original contents too.
- **Recoverability** also tries to reconstruct missing or damaged data and checks the result against the saved version.

A full repository check inspects the originals and the protection itself. Read the report for damage even when every file can be restored. After a restore, you can separately [check the files on your disk](restore.md#check-the-restored-folder) against the snapshot.

## Recovering from damage

During a restore, Steady Backup can automatically rebuild missing pieces when enough protection survives. It verifies each rebuilt piece before using it. You get Monday’s book back, but the damaged repository stays unchanged.

To keep using the backup, [create a repaired copy](../../../PARITY.md#repair-a-separate-copy) in a separate repository and verify it. If the history itself is broken, [salvage](../../../SALVAGE.md) can still recover individual files whose contents can be verified. You might get the book back without knowing whether the rest of the folder survived.

Explore [seven use cases](use-cases.md) or try it with a small folder. [Make a backup](backup.md), edit one file, back up again and [restore the first version](restore.md) to a new folder.
