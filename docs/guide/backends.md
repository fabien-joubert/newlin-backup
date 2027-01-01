# Backends

Newlin deliberately supports two storage backends. Both store the same encrypted objects and use the same backup and restore operations.

## Local disk

Choose `Disk` for a backup you can use without a network, for example on a separate drive. Give it a private directory on one local filesystem. The library writes a temporary file, flushes it and publishes it without replacing an existing object.

> [!WARNING]
> Keep the repository outside the folder you back up. Two folders on the same drive share the risk of losing that drive.

On Unix, a failed directory sync stops the write. For an existing repository, reopen before retrying. If initial creation failed, follow the [initialization procedure](../reference/GUARANTEES.md#initialization-and-recovery). Newlin [checks the folder again](../reference/PUBLICATION-PROOF.md#unix-directory-synchronization) before writing an object there. Durability still depends on the filesystem and drive honoring sync requests.

## S3-compatible storage

Choose `s3::S3` when you want a copy away from the machine. Enable the `s3` feature and dedicate a bucket or prefix to the repository. The service must support HTTPS, reliable listings, range reads and conditional creation. The library tests that a second write to the same test key is refused. The probe stays in the prefix. Even a lone probe blocks another initialization.

Your S3 credentials let you reach the objects. You still need the repository key to read the files. Keep an independent copy in case the account or bucket disappears.

## Why just two?

The goal is to cover offline and remote storage with the same rules for reading, listing and safely creating objects. Keeping two built-in adapters lets us test these rules directly on each one.

See [Performance & storage](performance-and-storage.md) to estimate space, transfer costs and restore times for your own files.
