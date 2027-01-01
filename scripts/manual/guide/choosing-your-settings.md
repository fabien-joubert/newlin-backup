# Choosing your settings

For a first trial, use a small, stable folder and a private directory on a separate drive. Keep the default compression, save the password or key separately and restore the folder before trying a larger backup.

## Where should the copy live?

Choose [local disk](backends.md#local-disk) if you need to restore without a network. A second folder on the same drive still shares the risk of drive failure.

Choose [S3-compatible storage](backends.md#s3-compatible-storage) if you need a remote copy. Allow for upload time, requests and the cost of downloading a full restore. A dedicated bucket or prefix keeps backup objects separate from other data.

## Password or generated key?

- **Password.** A practical choice when a person opens the backup. Use a long, unique password and keep a recoverable copy in a password manager.
- **Generated key.** A good fit for a service that can retrieve a secret automatically. Store the generated key before creating the repository. Keep a separate way to retrieve it if that service goes down.

Both choices encrypt the backup. Test access from another machine. Your S3 login and the secret that opens your backup serve different purposes.

## How much compression?

Start with **Zstandard level 1**, the default. Steady Backup keeps the compressed form only when it is smaller. Trying compression still takes processor time.

| Your data or priority | What to try |
| --- | --- |
| Mixed documents | Start at level 1. Measure a typical backup. |
| Text and database exports | Try a higher level, up to 9, if space matters more than speed. |
| Limited processor time | Try a fast level from −1 to −5 and compare elapsed time. |
| Mostly JPEGs, video or compressed archives | Try compression off. These files often shrink very little. |

Use the same sample in separate empty repositories for a fair comparison. Otherwise the second run may reuse blocks compressed by the first.

## How much protection?

**Parity** adds recovery pieces that can rebuild missing or damaged parts of a backup. It is **off by default**. If you want this protection, the library recommends **10%** as a starting point.

![For twenty data pieces, 5% adds one recovery piece, 10% adds two, 15% adds three and 20% adds four.](../figures/parity-levels.svg "Each row protects the same 20 data pieces. Losing a recovery piece uses up one of the losses the group can tolerate.")

Choose 5% if space is tight and one loss per full group is enough. Choose 15% or 20% for more room to recover from several losses in the same group. Smaller groups can cost [more than the selected percentage](performance-and-storage.md#what-does-parity-cost).

Keep an independent copy at every level. Parity stored alongside a backup can disappear with the drive or bucket. After enabling protection, [check that it finished](../../../PARITY.md#inspect-physical-protection).

## Which check should I run?

- **A specific file matters today.** Check that file’s contents, or restore it and open it.
- **Time or bandwidth is limited.** Sample files or blocks. A clean sample says nothing about unexamined items. You can also [spread a larger check over several runs](../../../INTEGRITY.md#spread-reads-across-runs).
- **You need to assess the whole copy.** Check the repository and review the report for damage to the originals and the recovery pieces. Allow time to read the data.
- **Something is damaged.** A [recoverability check](how-it-works.md#checking-a-backup) tries to rebuild the selected data. Follow up on any damage even if recovery succeeds.

## Three starting points

These are examples to test with your own files.

- **Family photos on a separate drive.** Try a password, compression off and 10% parity. Check the drive before putting it away and keep another copy elsewhere.
- **Nightly text exports to S3.** Try a generated key, level 1 and 10% parity. Have the application check each new export and rehearse a full import.
- **A second offline archive of documents.** Try level 1 and 20% parity if the extra space is available. Verify the whole archive and test a restore on another computer.

Ready to try it? [Back up a folder](backup.md).
