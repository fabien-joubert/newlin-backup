<!-- Generated from docs/reference/PREVIEW.adoc by scripts/manual/asciidoc.mjs -->
# Preview a restore

A dry run answers three questions. Which files would be restored? How much space might they take? Which paths might fail? The default preview leaves the destination untouched. It reads the repository and may use encrypted local scratch space elsewhere. It never writes a V5 object.

![The index or manifests feed a catalog check before paths are shown. Installation requires a separate decision.](https://fabien-joubert.github.io/newlin-backup/text/docs/figures/preview.svg "Review the list first. Execution checks the source and destination again.")

## List files without restoring them

Start with an open repository and an existing parent directory. Use a new folder name or an empty directory for a tree. Keep the session if you intend to resume or execute it.

```rust,no_run
use newlin::{restore::DryRunEvent, restore::DryRunOptions, store::ReadStore, Repository, SnapshotId};
use std::io;

fn preview<S: ReadStore>(repo: &Repository<S>, id: SnapshotId) -> io::Result<()> {
    let mut run = repo.dry_run_tree(id, "restored", DryRunOptions::default())?;
    let report = run.advance(|event| {
        match event {
            DryRunEvent::Entry(e) => println!("{:?} {:?} {:?}", e.destination, e.size, e.risk),
            DryRunEvent::Progress(_) => {}
            other => eprintln!("{other:?}"),
        }
        Ok(())
    })?;
    println!("{:?}, {} files, {} known bytes", report.status, report.files, report.logical_bytes);
    for v in &report.volumes {
        println!("{:?} peak {:?}, available {:?}", v.path, v.peak_bytes, v.available_bytes);
    }
    Ok(())
}
```

A progress callback can arrive immediately. A tree emits its first entry only after validating the complete selected catalog. If the index fails, the session discards the partial catalog and emits `Fallback` before scanning V5 manifests. Progress can restart. A cancellation, a local sort error or an exhausted budget stops the pass. Returning an error from the callback cancels the pass.

Treat the list as provisional until the pass finishes. Check `status`, `failure`, `blockers`, `unknown_sizes`, `unreadable` and the individual issues. An incomplete tree, a pause or a callback failure cannot produce an executable plan. A completed inspection can still have blockers. Some failures, including a denied selection, return an I/O error directly.

## Choose a selection

| Starting point | Call | Output |
| --- | --- | --- |
| Repository | `dry_run_tree(id, dest, options)` | Relative paths including empty directories |
| Repository | `dry_run_file(version, dest, options)` | One exact output path |
| Repository | `dry_run_stream(version, options)` or `dry_run_named(id, name, options)` | Expected stream length |
| SnapshotView | `dry_run_file(path, dest, options)` or `dry_run_stream(name, options)` | One authorized path or application stream |
| Reader | `dry_run_file(ordinal, version, dest, options)` or `dry_run_stream(ordinal, version, options)` | A delivered version within the reader's rights |
| Salvage | `dry_run_extract(Some(&ids), dest, options)` or `dry_run_extract(None, dest, options)` | Selected versions or all candidates except known directories, named by version ID |

A restricted view checks its own deliveries. It cannot consult the owner's private index. A salvage inventory may have gaps. A missing size is different from zero. Even with unreadable candidates, a usable selection can proceed to [salvage](https://fabien-joubert.github.io/newlin-backup/salvage.html). Check every individual extraction result. A stream preview never writes to the caller's writer or predicts its capacity.

## Choose evidence independently of destination probes

| DryRunLevel | What a successful check establishes | What can still fail |
| --- | --- | --- |
| Fast, the default | Authenticated [index pages](https://fabien-joubert.github.io/newlin-backup/navigation.html) where applicable, declared names and lengths. A version or reader may require manifests. Salvage uses its existing inventory. | Missing payloads or manifests behind an intact index, incomplete salvage inventory |
| Metadata | Validates selected V5 manifests within the caller's rights. | Corrupted or missing content blocks |
| Full | Runs the restore decoder into a sink and checks final lengths and digests. Inspect `verified_files`, incidents and parity recoveries. | Later loss, an unwritable destination or a failing writer |

Reconstruction uses only the recovery material available to this reader. A recovered read can succeed with damage present. A tree can stop on the first unrecoverable file. For independent recovery across gaps, use salvage. Check `indexed` and `manifests_checked` to see which metadata path succeeded.

## Names and capacity

A passive preview proposes original tree names. A bounded filter flags possible case collisions. Non-ASCII names and long paths receive conservative warnings. An unchecked name can still fail and a flagged name may work. A pre-existing file at an exact destination, a nonempty tree root or an unsafe output can block execution.

Set `options.probe = true` to test names with empty placeholders in a private temporary directory on the destination volume. The regular tree naming rules can then predict a suffix or a recovery path. Probes can expose names and temporary rename records to the filesystem. Cleanup is attempted on return. A crash can leave traces. Different path lengths, directory policies and concurrent changes can affect the real result. No probe reserves a name or space.

For each identified volume, inspect the following estimates.

- `logical_bytes` sums known file sizes. A million one-byte files total 1 MB. With one 4 KiB unit per file, `allocated_bytes` estimates 4.096 GB before metadata. An unknown size or allocation unit makes this estimate unavailable.
- `peak_bytes` uses the larger of the measured sort peak and the estimated simultaneous footprint of allocated files, the rounded predicted rename report and live sorted runs. Shared volumes are grouped when identifiable. The staged file is published once. Cumulative sort writes can exceed the peak.
- `available_bytes` observes caller-visible capacity. `available_entries` uses available file nodes where exposed. A missing value means unknown. Free space can reflect quotas without revealing independent limits. Insufficient capacity is a warning. A reservation or a guarantee of success would require more than a measurement.

Directory records, filesystem metadata, report escaping and batching, future name changes, compression, sparse allocation, snapshots and shared storage pools can change the result. Leave headroom for probe files, encrypted path mappings, caches and saved progress. These are outside the sort estimate. An arbitrary writer has no volume estimate.

## Pause and resume

Fast mode on S3 defaults to 10,000 fresh GET or range attempts and 1 GiB of successful payload per `advance`. The index, fallback and parity share the limits. Local reads and the other levels default to unlimited. Set `options.budget` or call `run.set_budget(AuditBudget { requests, bytes })` before the next pass. A whole GET needs room for 16 MiB before it starts. Only the actual payload is charged upon success. Attempts include failures. See `traffic` for counts, replayed bytes and protection lookups. Opening the view, listings, HTTP overhead, provider retries and later execution are outside this budget.

After `Paused`, call `advance` again. After `BudgetTooSmall`, increase the budget or allow encrypted temporary storage when the prefix exceeds the in-memory cache. Each pass checks the destination again. Replace the previous pass's results. Never add duplicate observations together.

For restart, set `options.progress` to an existing private directory outside the repository and destination. Use one writer. Reopen with the same authority, selection, destination and verification options. Saved responses are encrypted and authenticated. The binding includes storage identity, scope, and the owner head or selected reader delivery information as applicable. Altered records cannot authorize execution. Losing the directory only loses progress. No V5 migration or external service is required.

Replaying a response checks evidence from an earlier observation. It can include an earlier absence. Start a fresh session with fresh progress for a new observation. Keep parent directories and scratch locations trusted and stable throughout. A system temporary directory inside the destination is rejected when temporary storage is enabled.

## Execute only after review

To [check the restored folder](https://fabien-joubert.github.io/newlin-backup/restore-details.html#verify-a-restored-folder) against the names actually installed, choose `plan.execute_tree(mode, callback)` and keep its result. This tree-only variant retains confirmed name changes for repeated verification.

If `report.is_ready()` and the issues are acceptable, consume the session with `run.into_plan()?`. Editing a report cannot change the plan. For a stream call `plan.execute_stream(writer)`. Discard partial output on error. For a filesystem restore call `plan.execute(mode, callback)`.

- `ExecutionMode::Adaptive` is the default policy. If the filesystem rejects the second spelling in `Photo.jpg` and `photo.jpg`, it may install `photo (2).jpg`. Observe `Renamed` and `Deviation` events and the [rename report](https://fabien-joubert.github.io/newlin-backup/naming.html). Explicit file paths remain exact.
- `ExecutionMode::Strict` accepts uncertain estimates. It attempts only the planned file paths, including any predicted renamed parents. A rejected path stops tree restoration. Earlier files may remain.

Execution rechecks the destination, compares the prepared tree selection with the authenticated V5 catalog and performs the usual content checks. An occupied root is rejected. Exclusive creation protects existing files. An I/O or authentication error does not justify a different name. The whole tree is not a single atomic transaction.

## Costs and limits

For n entries, L path bytes, P visited pages, B logical content bytes and A additional naming attempts, assume an open view, bounded path lengths and a healthy backend.

| Work | Time or requests | Space |
| --- | --- | --- |
| Fast indexed tree | O(P) page reads plus O(n log(n + 1)) sorting comparisons. A point lookup follows the index height. | Bounded sort batches and O(n + L) encrypted runs |
| Metadata or fallback | Normally one scan of n manifests plus V5 tables and any previous index reads. With explicit rescans and m rows per batch, up to O(n × ceil(n/m)) visits. | Separate sort and read caches |
| Full | Add O(B) decode work at fixed codec limits, possible manifest reopens and parity work | Decoder buffers plus recorded observations |
| Estimates and probes | O(n + L) passive processing. O(n + A) name attempts plus mapping lookups for probes. | Bounded filter, optional O(n + L) mappings and temporary entries |

The observation cache is limited to 4,096 records and a 48 MiB accounting budget. Budgeted passes can spill encrypted observations. Persistent progress can approach the size of all distinct responses, including content. Replaying a prefix can repeat CPU work, sorting and decoding. Network requests can recur for different ranges. Salvage selection keeps O(k) identifiers and outcomes for k candidates. Inventory, incidents, allocator overhead and results retained by callbacks are separate.

## What Verus checks

Verus checks three executable [decision functions](https://github.com/fabien-joubert/newlin-backup/blob/main/src/preview/gates.rs). The release predicate requires validation, the expected entry count and no pause. The readiness predicate requires completion without a pause or blocker. Strict comparison accepts exactly equal path byte sequences, including length and the last byte. The loop invariant covers all bytes before its current position.

The [unit tests](https://github.com/fabien-joubert/newlin-backup/blob/main/src/preview/gates_tests.rs) and Verus each rejected six injected faults and accepted an equivalent edit in the [recorded run](https://github.com/fabien-joubert/newlin-backup/blob/main/docs/evidence/preview-run.txt). These results assume correct inputs and call sites. They do not prove filesystem behavior, cryptography, capacity estimates or the absence of all writes.

## Qualification

A local macOS release build ran the smaller `backup::scale::navigation_runs` fixture with 36,000 entries including 10,000 children. The fast preview listed every expected name without creating the destination.

| Observation | Result |
| --- | --- |
| Adapter traffic after opening | 4 GETs and 57 ranges, 3,698,979 payload bytes, zero manifest scans |
| Peak accounted sort batch | 4,194,206 bytes within the 4 MiB limit |
| Peak encrypted sort runs | 6,050,129 bytes |
| Logical content and estimated allocation | 287,992 bytes and 147,451,904 bytes with 4 KiB units |
| Estimated peak on the shared volume | 153,502,033 bytes |

The sort counter excludes caches and allocator overhead. Process peak memory was unavailable on this run. These figures describe a local fixture. S3 latency, billing and a two-million-entry run require separate measurements.

The integration checks cover a late index failure, missing content, a changed destination, scratch overlap, scoped access, encrypted restart and tampering. A local S3 test with a one-request limit observes one fresh read before pausing and no repository writes. The release qualification checks a two-million-entry catalog and records traffic and sort usage. Run it separately from the short tests.
