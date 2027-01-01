<!-- Generated from docs/reference/PARITY.adoc by scripts/manual/asciidoc.mjs -->
# Repairing damaged backups with optional parity

Newlin can reconstruct missing, truncated or corrupt objects in a V5 repository. Enable `Parity::RECOMMENDED` (10%) especially when the filesystem does not checksum file contents end to end. Metadata-only checksums do not cover the bytes in a pack.

**Keep another independent copy and your key.** The repository holds the parity objects, redundant bootstrap copies and protection catalog. A resumable transfer also uses a separate private recovery record and a marker at the destination. Losing the whole device, bucket or prefix, losing the owner secret, or losing too many members of one group can still make data unrecoverable.

## Turn it on

```rust
use newlin::{backup::*, parity::*, *};

fn backup(repo: &mut RepositoryWriter<Disk>, mut input: &[u8])
    -> std::io::Result<ProtectionReceipt>
{
    repo.set_parity(Parity::RECOMMENDED);
    let info = repo.backup_streams(&mut [Stream::new("export", &mut input)])?;
    let receipt = repo.last_protection().unwrap();
    assert_eq!(receipt.request.backup, Some(info.id));
    Ok(receipt)
}
```

A new repository starts with protection disabled. A staged change via `set_parity` persists when a new user snapshot commits. Call `configure_parity` to save a setting immediately without a user snapshot. This writes a journal record if the setting changes. Call `protect` to cover that record immediately or let the next protected backup do it. `backup`, `backup_tree`, `backup_streams` and `backup_once` all finish the same way. Data and the user snapshot commit first. Before returning success the writer then creates parity, checks readback and publishes a signed protection record. The snapshot header records the requested policy so an identified retry after a restart honors it even on a newly opened writer.

- **First use** covers all referenced packs, including deduplicated historical versions, and all required metadata. This can involve a full read of existing storage.
- **Subsequent use** adds groups for the new objects. Existing groups retain their membership. Increasing the rate also strengthens older groups, reusing existing parity positions.
- **Lowering or disabling** preserves existing protection and consumes no less space on existing objects. Off skips generation for new backups. Re-enabling catches up on the gap.
- **Low-level writes** such as `add`, grants and index rebuilds do not independently finalize parity. The next protected backup covers them. Call `writer.protect(Parity::Ten)?` to protect the current position immediately, without a new user snapshot or a policy change.

`last_protection()` is the last successful receipt on this writer. Compare its request to the intended snapshot. An older receipt does not certify the latest backup. `SnapshotInfo::requested_parity` records intent only.

## Read the receipt

The publication, its signed protection and the current condition of the medium answer three different questions.

| Question | Evidence | What to do next |
| --- | --- | --- |
| Did the backup commit? | `BackupReceipt.snapshot` or the committed position in `ProtectionIncomplete` | Keep its ID. Resume only missing protection |
| What did the writer request? | `snapshot.requested_parity` | Compare with signed coverage |
| What was finalized? | `receipt.protection` for this operation and its exact request | Treat `inherited` as an older prefix without a fresh physical inspection |
| What survived? | Completed groups in `inspect_versions` or `check` | Read the remaining margins and all incidents |

Newly published objects are read back. An earlier protection failure alone does not block a new publication. `BackupReceipt.previous` describes the latest user backup before this call. `Ok(None)` means there was no previous backup or it requested no parity. An error means the observation was inconclusive. The convenience methods return only the snapshot. Use `backup` for the full receipt.

For example, A asked for 20% and stopped after publication. B then commits at 5%. Its receipt can show A's original gap. Reopening and calling `protection_gaps()` now finds 5% confirmed for A, below its 20% request. Turning protection off does not clear a gap. Resume the original request when available or call `protect` at the required level on the current tip. Neither operation creates another user snapshot. Later coverage cannot prove when an earlier request first succeeded.

## Budget for incomplete groups

The unit of repair is a stored object or a bundle of small metadata objects. A pack can contain many encrypted segments. Packing follows compression and deduplication. Parity is calculated over the stored bytes. Only one physical copy of shared data enters the groups.

| Policy | Parity for 20 data units | Identified losses tolerated in that group |
| --- | ---: | ---: |
| `Off` | 0 | 0 |
| `Five` | 1 | 1 |
| `Ten` (recommended) | 2 | 2 |
| `Fifteen` | 3 | 3 |
| `Twenty` | 4 | 4 |

For a nonempty group of `n` units and a percentage `p`, the writer creates `ceil(n × p / 100)` parity objects. It never waits for a future backup. Each parity object is as long as the longest unit in its group. Shorter inputs are zero-padded in memory. Different groups have independent loss budgets. In a 20 + 2 group, one missing pack and one corrupt parity object exhaust the budget. A third loss in that group may prevent recovery even if every other group is healthy.

![Of 20 data units and two checks, one unit and one check are missing. The remaining check can recover that unit with zero margin left.](https://fabien-joubert.github.io/newlin-backup/text/docs/figures/parity.svg "A 10% group after two losses.")

See [how reconstruction works](https://fabien-joubert.github.io/newlin-backup/parity-proof.html) for a three-byte example, the Verus proof and exhaustive tests of loss positions at every V5 rate.

| Equal-size units at 10% | Parity now | Raw extra bytes as a percentage of data |
| ---: | ---: | ---: |
| 0 | 0 | 0% |
| 1 | 1 | 100% |
| 4 | 1 | 25% |
| 8 | 1 | 12.5% |
| 10 | 1 | 10% |
| 11 | 2 | 18.18% |
| 20 | 2 | 10% |
| 28 across two groups | 3 | 10.71% |

**The isolated addition matters.** One new 16 MiB pack adds 16 MiB of parity at every active level, plus metadata and catalog costs. Ten successive single-pack backups each pay this cost. The previous groups are already sealed. To regroup them later, use offline compaction into a separate repository. When practical, put related files or streams in one backup. An incomplete group can still be worth protecting immediately if its newest data exists nowhere else.

`writer.estimate_protection(level)?` performs the read and encoding work for the current pin without writing. It cannot predict the next backup's deduplication. A receipt uses the same accounting.

- `pack_bytes` and `metadata_bytes` count unique protected physical inputs. `incomplete_groups` counts groups smaller than 20.
- `parity_bytes` includes `retained_parity_bytes` above a lowered target. `catalog_bytes` includes active page, bootstrap and signed directory copies.
- `overhead_percent()` divides the sum of those two overheads by the sum of protected input bytes. It returns `None` for zero input. Group percentages are never averaged.
- `added_bytes` includes only newly created payloads for this successful call. `added_parity_bytes` is the parity share. Objects already present during a retry do not count as new. Obsolete directories, abandoned attempts, provider versions, billing minimums, directory entries and filesystem allocation can increase the actual bill.

## Resume after a protection failure

Prefer `backup` or `backup_with_options`. Match their typed errors directly. On `PublicationUncertain`, reopen and reconcile with the same operation ID. On `Failed`, inspect the cause. On `ProtectionIncomplete`, resume as follows.

```rust
use newlin::{backup::*, parity::*, *};
fn save(repo: &mut RepositoryWriter<Disk>, mut data: &[u8]) -> std::io::Result<Option<ProtectionReceipt>> {
    match repo.backup(&mut [Stream::new("export", &mut data)]) {
        Ok(receipt) => Ok(receipt.protection),
        Err(BackupError::ProtectionIncomplete(failure)) => {
            repo.resume_protection(failure.request).map(Some)
        }
        Err(other) => Err(other.into()),
    }
}
```

The convenience functions `backup_tree`, `backup_streams` and `backup_once` retain their `std::io::Result` API. If the error contains `ProtectionError`, the snapshot already exists. Save the original request bytes if resuming later.

```rust
use newlin::{parity::*, *};
use std::io;

fn retry_token(error: &io::Error) -> Option<Vec<u8>> {
    let failure = error.get_ref()?.downcast_ref::<ProtectionError>()?;
    Some(failure.request.to_bytes())
}

fn resume(repo: &mut RepositoryWriter<Disk>, saved: &[u8])
    -> io::Result<ProtectionReceipt>
{
    repo.resume_protection(ProtectionRequest::from_bytes(saved)?)
}
```

A full disk or S3 HTTP 507 can interrupt protection after the backup commits. The S3 adapter first checks whether the expected bytes are already visible after an ambiguous response. If the read succeeds and the object is absent, it preserves the storage error (`std::io::ErrorKind::StorageFull` for 507). Free space or raise the storage quota before resuming the saved request. Never remove individual repository objects to make room.

The request binds the repository, exact signed journal pin, optional user snapshot ID and level. The writer authenticates the binding before resuming. `previous` reports the last known protection pin if available. Inspect `cause` locally before retrying. Do not log raw provider errors. A failure before the journal commit follows normal backup error handling.

No source stream, new snapshot or extra input read is necessary for `resume_protection`. An older request still targets its original pin. Use `protect` to request a different level. If a process stops before returning a request, reopen and inspect the snapshot history. `protect` can complete protection at the current pin. Repeating `backup_once` with the same operation ID also completes protection after validating the original ordered inputs. An ordinary new backup expresses new intent.

## Inspect physical protection

Use `repo.inspect_versions(&[version], None)` to check groups containing the selected manifest, reference pages and blocks. This requires a readable version index, manifest and reference path. It reads all neighboring members and check objects of those groups. Use `repo.check()` to inspect the active catalog, replicas and repository. A scoped recipient can verify an authorized file but cannot inspect owner parity.

For each completed group, `remaining() = valid_checks − missing_units`. Several missing objects in one bundled data unit count once. Missing or corrupt checks already reduce `valid_checks`.

| Data units missing | Valid checks | Remaining margin | Consequence |
| ---: | ---: | ---: | --- |
| 0 | 2 | 2 | Two further position losses fit |
| 1 | 1 | 0 | Recovery consumes the last available check |
| 2 | 1 | −1 | This group alone cannot recover both losses |

A zero margin is possible with fully readable data. An uninspected group has an unknown margin. The report records location and inspection start time. If a read is inconclusive or a callback cancels, keep the completed margins in the error report and leave the rest unknown. Rerunning the inspection requires no source files and publishes nothing.

## Search older protection

Consider a block shared by A and B. Both the original pack and all five copies of B's newest protection page disappear. A's directory still covers the pack. Restoring B uses A's protection to reconstruct the pack and B's manifest to verify the file. The report retains B's position and records the recovery source.

After confirmed damage, the default search continues until verified recovery or exhaustion of eligible protection. A normal restore checks ancestry. If a gap prevents this, use [salvage](https://fabien-joubert.github.io/newlin-backup/salvage.html) to examine independently attested versions. For an optional position budget use `restore_with_search(version, output, Some(100), callback)`. A callback can cancel on `IntegrityEvent::Searching`. Check `searched_positions` and `search_incomplete`. An interrupted search cannot establish permanent loss.

Suppose A was saved without parity, B protected A, and the newest protection C is still listed but all its root copies are corrupt. A file restore pinned to A tries A first. It then searches from C down through B before walking ancestors of A. If A's journal entry itself is damaged, `open_at` checks from C down to A. In both paths, each later directory must bind the exact signed position A. A successful recovery from B keeps A as the selected view.

`repair` and `recover_to` prefer intact objects on any source. If the requested protection root survives but a descriptor page is missing, recovery follows the signed journal back to an earlier usable catalog. The destination keeps the requested journal position. Inspect `RecoveryReport::protected_through` from `repair` or `recover_with_options` to see how far the copied protection extends.

When the protection maps at or before A cannot supply an object, recovery searches later directories on demand, one source at a time. It loads one later catalog at a time, rejects duplicate members, checks both the catalog head and the pin, and matches the recovered object to its expected digest from A's history. A later directory can supply bytes without importing its snapshots or its parity policy.

For an advertised upper bound U, the [later-position loop](https://fabien-joubert.github.io/newlin-backup/parity-proof.html#searching-later-protection) visits at most `max(0, U − A)` positions per search, with constant cursor space. An absent position can cost 20 object lookups across four rates and five copies. Large gaps can therefore be expensive on S3. Direct searches stream catalog pages and retain visited page IDs, incidents and reconstruction buffers. Recovery to a copy also needs space for the largest later catalog it examines. Separate objects can require repeated lookups. A hidden suffix or a backend that cannot advertise later positions limits what can be recovered.

The explicit file budget counts position visits, including nested journal searches during that restore. A repeated position counts again. It does not limit the preceding repository open, separate copy operations, listings, HTTP requests or transferred bytes.

## Diagnose and restore

A local media read failure (including EIO), a truncated object and a failed integrity check can all trigger reconstruction. The reader tries intact recovery copies and verifies each reconstructed object before use. An access denial or a transport outage interrupts a direct restore. Resolve the cause and retry. A complete integrity scan also reports unreadable replicas when the original data remains usable.

A historical restore may use parity created later when the adapter advertises it through `last_protection`. The signed catalog must contain the exact digest of the requested journal position. Recovery to an older position never publishes a newer directory or later versions. Inspect the destination coverage and generate fresh parity there when necessary.

`check_integrity(None)` inspects the active catalog, bootstrap copies, original protected data and metadata, and the parity itself. It also checks the logical history with a fresh view. An intact file can coexist with degraded parity. Inspect `healthy()`, `incidents` and `protected_through` separately. No coverage pin means the operation did not establish coverage. This can be normal for a direct, healthy file restore.

Use `scope_clean()` for the completed scope. `healthy()` requires a completed repository check with no reported incident or outstanding gap. A successfully reconstructed file can have a clean final digest while its source needs repair.

`check_file(version, callback)` checks a single version without writing its plaintext. Use a known version for a targeted restore when an unrelated entry in the same backup cannot be read. Restoring by stream name requires resolving that snapshot's entries.

```rust
use newlin::{parity::*, restore::*, *};
use std::path::Path;

fn restore(repo: &Repository<Disk>, version: Id, to: &Path) -> IntegrityResult<FileInfo> {
    let mut incidents = Vec::new();
    let mut notify = |event| {
        if let IntegrityEvent::Incident(incident) = event {
            incidents.push(incident);
        }
        Ok(())
    };
    repo.restore_file_with_report(version, to, Some(&mut notify))
}
```

Callbacks use the same event type for backup entries, protection groups, repair publications, verification and restore incidents. For backup and repair the returned result is authoritative. Check and restore deliver a final event as well. The callback is optional, synchronous and serialized. It can run on a worker thread and must be `Send`. During checks and restores it receives incident transitions, group and verification progress during a full scan, and a final outcome. Return an error to stop work. An error in the final notification cannot undo an already published file. Applications choose how to display events. The library sends no desktop alerts.

Use `restore_reported(source, destination, callback)`. Pass a version ID or `(snapshot_id, name)` for a writer, or a tree snapshot ID for a directory. Success returns the normal result and an `IntegrityReport`. Failure retains the partial report and cause in `IntegrityError`. Events may describe both detection and resolution. The final report lists each physical incident once. Discard streamed output on any failure. `ProtectionStatus` distinguishes unchecked coverage, disabled protection, incomplete coverage, full coverage, degraded redundancy and damage that requires repairing the source. A successful file restore validates the final size and ordered digest, even after reconstruction. Disk exports require a fresh destination.

Ordinary owner restores also recover automatically. A scoped `Reader` keeps only its existing grants. The private repair catalog requires an owner-wide view. Ask the owner to recover a damaged repository without handing a reader the owner key.

## Configure the writer cache

An open writer defaults to a 64 MiB limit on the object index. To change it, call `writer.configure_protection_cache(8 << 20, None)?`. Pass zero with `None` to disable caching. At saturation the writer discards the incomplete index and scans the repository. It creates no temporary cache files.

To opt into persistence, pass `Some(private_directory)` for an existing private directory outside the repository. It holds encrypted descriptor pages bound to the repository, location and page identity. A fresh writer can rebuild the index from these pages after checking the signed directory and its tail. Delete the cache independently when no writer is using it. Missing, stale or corrupt entries fall back to repository reads.

Use `protection_cache_stats()` for index allocation, saturation and cumulative counters for historical pages on the stable-rate append path. Cache hits do not verify older media. A missing historical page can go undetected until an inspection. See [the precise cost model](https://fabien-joubert.github.io/newlin-backup/algorithms.html#incremental-protection).

## Repair a separate copy

Use `recover_with_options` with an empty target, the same owner view key and the trusted journal pin. Choose `FullHistory` to require every historical checkpoint. Recovery prefers a healthy authorized source, then tries parity. It validates reconstructed objects against independent expected digests. The report separates `incidents`, `protected_through`, `unavailable_views` and the destination verification `receipt`.

The damaged source remains unchanged. If opening required reconstructing the journal, recover to a fresh destination before writing. Run `verify_all` on an actual copy to obtain a strict source receipt. It never uses the automatic repair view. Run `check_integrity` there as well to test redundancy.

`copy_since_with_protection` returns both the copied journal pin and the confirmed parity pin. Repeat it after a rate increase or a resumed finalization even when the journal has not advanced. An incremental transfer can inherit a previously accepted catalog suffix and skip unchanged packs. Full checks remain necessary to detect later damage on the destination. A complete copy does not require the publisher's retry token. A fully hidden suffix cannot always be detected by discovery.


## Deployment references

Check the actual deployment. A [ZFS scrub](https://openzfs.github.io/openzfs-docs/man/master/8/zpool-scrub.8.html) can repair damaged blocks with healthy redundancy. [Btrfs scrub](https://btrfs.readthedocs.io/en/latest/Scrub.html) also needs a valid replica to repair a damaged block. In particular, Btrfs files with `NOCOW` can lack data checksums. A single device may detect errors it cannot repair.
