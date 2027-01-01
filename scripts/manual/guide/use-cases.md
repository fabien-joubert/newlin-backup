# Use cases

Steady Backup is a Rust library. An application decides what to save and when. The library stores encrypted versions and lets the application retrieve them later. Here are seven ways to use it.

## Save documents every evening

Imagine you accidentally replace a chapter on Wednesday. If your application [backs up the folder](backup.md) each evening, you can open Tuesday’s snapshot and restore just that document to a new name. Compare the two versions before replacing your working copy.

Your application or an external scheduler starts each run. Pick a time when the files are quiet. A backup records files as it reads them, so edits made halfway through can leave related documents out of step.

## Keep a large photo library

Suppose you add one album to a collection of several terabytes. The next backup reads the collection again but can reuse identical blocks from earlier photos. Budget time to read the whole collection even if the new album is small.

For a missing photo, [browse the saved album](../../../NAVIGATION.md) and restore just that image. If the photo app also stores edits or captions in a catalog, include a consistent export of that catalog.

## Send a database export to S3

Ask the database to produce a consistent export. Give the export a name and [stream it](../../../ARCHITECTURE.md#streaming-backup-and-restore) to the library as it arrives. This works even when the computer has too little free space for a second copy of the export.

![A database sends its export in pieces to Steady Backup, which encrypts them and sends them to S3. On restore the selected export returns to a test database.](../figures/export-stream.svg "Test the return trip by importing the recovered export into a separate database.")

Check that the exporter finished successfully. If it stops early, a short stream can look complete. Supply an expected size or fingerprint when available. Discard the output of a failed restore.

## Keep several years of versions

A design studio might keep a snapshot for each client delivery. Record the snapshot ID alongside the project and delivery date. Years later, you can [compare two deliveries](../../../DIFF.md) even if the original folder has changed names.

Older snapshots stay in the repository. Plan for [growth over time](performance-and-storage.md) and decide [which versions to retain](faq.md#can-i-keep-only-the-last-30-backups) before space runs low.

## Recover a file on a new computer

With a compatible application, access to the repository and the original password or key, you can find your snapshots again. Choose one and [restore a file](restore.md#restore-just-one-file) to a private folder. The old computer and its cache can be gone.

For S3 you also need permission to read the stored objects. Try this on another machine while the original is still available.

## Share one finished version

Give an editor [read access to the final manuscript](../../../GUARANTEES.md#authority-and-access) while keeping your drafts private. The editor uses their own key and needs access to the stored data. Confirm that they can open the intended version.

A later revision needs a new grant. Revoking a reader stops future grants but cannot withdraw access already granted.

## Put an archive on a disconnected drive

Save a stable folder to a [separate local drive](backends.md#local-disk). Check the backup, restore a sample to a different location and open it. Once all writes have finished, safely eject the drive and store it separately from the password or key.

A disconnected drive can still fail. Keep another independent copy and reconnect periodically to check that the archive remains readable.

Next, [choose settings](choosing-your-settings.md) for your data and storage.
