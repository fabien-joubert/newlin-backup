# FAQ

## Why is it called Newlin?

Say **NEW-lin**. The second syllable sounds like the name *Lynn*. The name echoes *new line* and *new lineage*.

A *new line* gives you room to keep writing. A *new lineage* carries something forward across generations, even as its physical form changes.

Imagine a consciousness that could move from one machine to another. Its original body could disappear, yet its identity could continue wherever its complete state could be reconstructed.

Newlin applies that idea to data. Computers fail. Drives wear out. Operating systems change. Your data should be able to outlive them all.

With an intact repository, the original owner key and a compatible reader, you can reconstruct the data you saved on another machine. The original computer can be gone.

**Continuity by design.** Every restore is an opportunity to continue the same story on a new line.

## Why do some files still say Steady?

Newlin was originally called Steady Backup. The rename keeps the V5 format and existing owner keys intact. Some internal labels and the [restore report](restore.md#when-two-names-collide) retain their original names so existing tools can still read them.

## Can I run Newlin on its own?

Newlin is a Rust library. An application supplies the interface and starts each backup. To run it every night, schedule the application. See [use cases](use-cases.md) for examples and [Won’t do](../reference/WONTDO.md) for why scheduling stays in the application.

## Is this the same as syncing a folder?

No. Sync tools can carry a deletion over to another device. A backup adds a snapshot and leaves earlier snapshots in place. If you delete a file today, you can still [restore yesterday’s version](restore.md#restore-just-one-file) if you saved it then.

## Do I need the old computer or a local database?

No. For an ordinary restore you need a compatible reader, the intact repository and the original key. For remote storage you also need permission to reach it. A cache can be lost without losing the backup.

## Can I restore on a different operating system?

Yes. The project tests restores across Linux, macOS and Windows. If the destination treats two names as identical, the library keeps both files under distinct names and [reports the changes](restore.md#when-two-names-collide).

## Does a backup preserve everything on my disk?

A folder backup keeps ordinary file contents, relative names, empty subfolders and modification times within the destination’s precision. It leaves out ownership, permissions, extended attributes and hard-link relationships. Symbolic links and special files stop the backup. [Check the folder first](backup.md#check-a-folder-first) to find issues. Use a disk imaging tool if you need a bootable system image.

## Can I keep only the last 30 backups?

Yes. You can copy the latest 30 snapshots, or a specific selection, into a new empty repository with a fresh key. This creates a new history and new snapshot IDs. Reissue any reader grants you still need.

The original stays in place. Allow space for both copies and test the new one before retiring the old one. Deleting individual objects by hand can break several snapshots that share them.

## Can I change the key?

You can copy all user snapshots into a fresh repository under a new key. Keep the new secret separately and test a restore. The old key still opens the original copy. A new key cannot recall data someone already received.

## Can I share just one file?

Yes. [Grant read access](../reference/GUARANTEES.md#authority-and-access) to the specific version. The recipient uses their own key and needs access to the stored objects. Future revisions require a new grant.

## Is parity enough if I lose the drive?

No. The recovery pieces live with the data they protect. A lost drive or deleted bucket can take both. Keep an independent copy and [choose protection](choosing-your-settings.md#how-much-protection) for damage within each copy.

## How do I know I can get my files back?

[Restore a folder](restore.md) to a new location, compare it with the saved snapshot and open a few files in the application that created them. For a database, test an import. A successful test covers what you tried at that time. Repeat it periodically.

V5 is still under review. Independent security review and production durability testing remain outstanding. Keep another copy of important data. See [What if…?](what-if.md) for interruptions, missing keys and damaged backups.
