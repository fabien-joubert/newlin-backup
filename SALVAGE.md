# Salvage individual files

When an ordinary restore stops at a broken journal or catalog, another version may still have all the evidence needed to restore its bytes. Start with a read-only inventory. Keep the damaged repository unchanged.

## What survives a gap

Suppose two backups contain `report.pdf`. The journal entry between them has disappeared. The second version reuses a block from the first, and that block's pack is missing. An earlier signed protection directory still covers the pack.

```text
Publication 2       Publication 3       Publication 4
report.pdf A       missing             report.pdf B
     │                                      │
     └── old protection → shared block ─────┘
                                            │
                         B's manifest → B's bytes
```

The normal opener requires the journal link. Salvage authenticates publication 4 independently. A global reader can recover the block with earlier parity, check it against B's reference and verify the whole file against B's manifest. This proves the content of B under the [bitwise restoration assumptions](ARCHITECTURE.md#bitwise-restoration). The missing publication remains a gap.

| Evidence available | What you can conclude |
| --- | --- |
| A signed version reference or a validated grant | This reader can try that exact version |
| An authenticated manifest | The declared size and metadata are available. Some blocks may still be missing |
| A matching catalog header and row | The original ordinal is known. Other entries or parents may be missing |
| Successful extraction | The output passed full content checks and was installed at the returned path |
| Only a pack, name or version ID | These alone cannot establish the version or grant access |

## Build the inventory

Use a reader that includes the salvage API. The stored records remain compatible with V3 from 0.6.0. No previous machine state, writer, or cache is required.

| Credentials | Entry point | Recovery scope |
| --- | --- | --- |
| Owner password or raw owner key | `Salvage::open(store, credentials)` | Signed private indexes and protection directories |
| Global read key | `Salvage::from_view(store, view_key)` | Same read scope without publishing authority |
| Recipient key | `Salvage::restricted(store, reader_key)` | That recipient's validated deliveries only |
| Recipient key and an ordinal bound | `Salvage::restricted_through(store, reader_key, last)` | Probe through `last` without listing the store |

A password needs the signed unlock envelope. If the primary and all bootstrap copies are lost, the password alone cannot supply the owner key. A raw key or an existing global view key can still identify and authenticate surviving publications.

```rust,no_run
use steady_backup::{Credentials, Disk, Salvage};
use std::{io::Result, path::Path};

fn inspect(objects: &Path, password: &[u8]) -> Result<Salvage<Disk>> {
    let inventory = Salvage::open(Disk::new(objects)?, Credentials::Password(password))?;
    for issue in inventory.issues() {
        eprintln!("{issue:?}");
    }
    for item in inventory.entries() {
        let size = item.manifest.as_ref().map(|m| m.size);
        println!("{:02x?}  bytes={size:?}  grant={:?}", item.version, item.grant);
    }
    Ok(inventory)
}
```

Check `issues()` before selecting files. `SalvageIssue::Listing` means a directory or part of an object listing could not be inspected. The inventory can still contain verified references from other directories or earlier pages. A recipient can use an earlier signed publication when a later one is unreadable. Retry after restoring access to see which additional versions survive.

Keep the inventory private. `source` identifies a signed publication that attests the reference. It can be a later publication carrying an older index. `ordinal` is present only when the original catalog row and header were also verified. `grant` identifies the recipient delivery. No ordering of the results asserts freshness.

## Choose what to extract

Choose exact version IDs. Add the sizes of the selected files to estimate logical output space. Each extracted version occupies its own file even if many versions share the same stored blocks. A missing size leaves the estimate incomplete.

```rust,no_run
use steady_backup::{Disk, Id, Salvage};
use std::{io::Result, path::Path};

fn export(inventory: &Salvage<Disk>, selected: &[Id], destination: &Path) -> Result<()> {
    for outcome in inventory.extract(selected, destination)? {
        match outcome.result {
            Ok(path) => println!("Verified {:02x?} at {:?}", outcome.version, path),
            Err(error) => eprintln!("Failed {:02x?} ({:?})", outcome.version, error.kind()),
        }
    }
    Ok(())
}
```

Use `extract_all(destination)` to try all candidate files and streams. A successful batch call returns individual outcomes. **Check every outcome.** An inaccessible version can fail while neighboring files succeed. `recoveries()` on the inventory and `recoveries` on each extraction identify protection sources used during their respective reads.

The destination must be new, outside the repository, under an existing private parent. Control that directory and its ancestors. Each output name is the full hexadecimal version ID. This avoids overwrites, ambiguous paths, duplicate names, case folding and Unicode normalization collisions. Original names and times remain available as metadata. The export does not recreate a tree.

Each file is staged privately. The reader checks the ordered blocks, full length and digest and propagates write and flush errors before installing the file. A process crash can leave private temporary plaintext. Preserve completed files and retry into a fresh directory.

## Understand the limits

- A missing grant does not end this search. Each later grant still needs its own matching signed decision. A scoped reader cannot use the private parity catalog or infer other files from shared blocks.
- A disconnected publication can support a file while leaving the order of backups uncertain. A storage provider can hide an entire suffix. Even an empty list of issues cannot establish completeness or freshness.
- A failed read, interrupted inventory or limited ordinal range leaves uncertainty. Restore access and retry. A missing manifest key, a lost decision or too many erasures can prevent recovery.
- Salvage cannot approve a repository for new writes. To rebuild an intact repository, use the [separate copy procedure](PARITY.md#repair-a-separate-copy) and independently verify the destination.

See the [independent reader procedure](READER.md#inventory-after-a-gap) and [time and space costs](ALGORITHMS.md#inventory-and-extraction).
