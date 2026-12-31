# Restoring names across filesystems

A V3 snapshot can contain both `Photo.jpg` and `photo.jpg`. On a volume that treats these as one name, Steady Backup gives each file a separate destination. The snapshot keeps the exact UTF-8 bytes accepted at backup. This also applies when two different sequences of Unicode characters identify the same local name.

![The volume accepts Photo.jpg and photo (2).jpg. It defers photo.jpg, which gets photo (3).jpg.](scripts/manual/figures/naming.svg "Original names get first choice. A suffix cannot take a name that another entry kept.")

## What changes on disk

Use a new or empty private directory with an existing parent. Control it and its ancestors throughout the operation. For each directory, try original components in UTF-8 byte order before allocating alternatives. The filesystem decides which names collide. Exclusive installation prevents replacement even if an earlier lookup missed the conflict. A file and a directory can also collide.

| Snapshot | Volume distinguishes case | Volume ignores case |
| --- | --- | --- |
| `Docs/a` | `Docs/a` | `Docs/a` |
| `docs/b` | `docs/b` | `docs (2)/b` |
| `docs/empty/` | `docs/empty/` | `docs (2)/empty/` |

The algorithm tries readable numbers before the extension. It can shorten a stem at a UTF-8 boundary or use a short numbered name. If the parent cannot accommodate the path or staging file, look for a short path in a dedicated directory such as `.steady-recovered`. This directory also gets a distinct name if necessary. Two files with identical bytes still get separate names. The report records the requested destination spelling. A filesystem can present its own normalized spelling when listing a directory.

A permission failure, full disk, invalid catalog, failed authentication or uncertain installation stops the operation. A failed tree restore can leave completed files, directories and temporary data. Use [resume_tree](RESTORE.md#resume-an-interrupted-tree) to verify existing files in a private destination. Old reports are preserved. Resume regenerates candidate names and verifies their contents independently. Single-file output paths supplied by the caller must work exactly as given. Restricted reads, opaque streams and [salvage exports](SALVAGE.md) keep their existing rules.

## Use the Rust API

Ordinary `restore_tree` and `restore` calls use the defaults. The separate integrity report covers damage and parity. To receive path changes and find the local report, use the following call with an open repository.

```rust,no_run
use steady_backup::{ReadStore, Repository, SnapshotId, TreeRestoreOptions};

fn restore<S: ReadStore>(repo: &Repository<S>, id: SnapshotId) -> std::io::Result<()> {
    let options = TreeRestoreOptions {
        batch_size: 128,
        ..Default::default()
    };
    let (tree, _integrity) = repo.restore_tree_with_options(
        id, "restored", options,
        |event| {
            println!("{} -> {}", event.original, event.restored);
            Ok(())
        },
        None,
    ).map_err(|error| error.cause)?;
    if let Some(path) = tree.report_path {
        println!("{} changes in {}", tree.changed, path.display());
    }
    Ok(())
}
```

One event follows each confirmed change, including directories and files whose parent changed. The observer sees the original and restored paths, kind, reason and report path. An observer error stops delivery. A crash may prevent events from reaching the caller even when the report already records success.

## Read the local report

Steady Backup creates `.steady-renames.jsonl` in the restored root on the first change. If a snapshot entry already occupies it, the report gets another name. Set `report_path` to an exact unused path under an existing private parent outside the repository. No existing report is replaced. No report is needed if every name fits.

**The report contains plaintext paths.** Protect it like the restored files. A later backup of that directory can include it. It is local diagnostic data, neither signed evidence nor an input to restoration. For exact original paths and bytes, restore the same snapshot again onto a compatible filesystem. A modified or missing report does not affect that operation.

Format 1 uses one UTF-8 JSON object per line. This example uses a sample snapshot ID.

```jsonl
{"format":1,"snapshot":"0000000000000002000000000000000000000000000000000000000000000000"}
{"planned":1,"kind":"file","from":"photo.jpg","to":"photo (3).jpg","reason":"collision"}
{"confirmed":1}
{"complete":true,"changed":1}
```

- The header contains the full 32-byte snapshot identifier in hexadecimal.
- A positive attempt number identifies one pair of slash-separated relative paths. The kind is `file` or `directory`. The reason is `collision`, `parent`, `shortened` or `recovered`.
- Pair `confirmed` with `planned` by number to obtain the mapping. A `refused` number identifies a definite failed name attempt. Every retry gets a new number.
- A plan without a result is indeterminate. Inspect the destination before drawing conclusions. A malformed or truncated last line, unmatched plan or missing completion record means the report is incomplete. The footer counts confirmed changes only. Always check the API result as a final sync can fail.

## What Verus verifies

The [production rules](src/filesystem/naming.rs) and [unit tests](src/filesystem/naming_tests.rs) work with an adapter for one bounded batch. They cover both the choice of name and the ordering of report operations.

| Rule | Checked result |
| --- | --- |
| `retry` and `permitted` | Only a definite name refusal permits a retry. The phase gate permits replacement components only after the original pass. |
| `publish` | Reject empty or oversized batches. Synchronize plans before installing. For each index, record the exact installation result at that index. Success requires synchronization of all results. |
| `complete` | Require one outcome per plan, matching confirmed and delivered counts, and a report exactly when there were plans. |
| `retained` and `distinct` | Under exclusive creation, an occupied slot retains its owner and cannot receive a second successful confirmation. The argument covers arbitrary finite histories. |

The default batch limit is 1,000 changes. Each batch synchronizes its plans, installs the entries and synchronizes their results before another batch begins. If the storage honors synchronization, at most one batch of changes can remain unresolved after interruption. A change to a parent does not imply that any descendant was installed. Neither the entire tree nor a file and its report on separate volumes form a single atomic transaction.

**Where the proof stops.** A slot represents a real directory and a filesystem name equivalence class. The model assumes a stable parent, exclusive creation and truthful adapter results. Rust supplies the phase, binds indices to paths, verifies bytes, writes JSON and calls the operating system. Verus does not prove those bindings, actual case rules, persistence through power loss or the ability to find a valid name on every volume. The existing [byte assembly proof](PROOFS.md) applies independently.

## Reproduce the checks

Use the [pinned verifier](PROOFS.md#reproduce-the-checks). Eight selected mutations failed both tests and verification. The unchanged and equivalent variants passed. See the [run record](scripts/manual/naming-run.txt). The process tests cut execution before and after the intent sync, after file installation and before and after the result sync. A process exit is different from removing power.

```sh
python3 scripts/check-entries.py --verus "$VERUS" --module naming --mutations
cargo test --locked --release --lib tree_tests -- --nocapture
cargo test --locked --release --features s3 --lib navigation_request_bounds -- --nocapture
cargo test --locked --release --features s3 --lib tree_restore_name_retry -- --nocapture
sh scripts/check-navigation-scale.sh
```

On the macOS test volume, both case and Unicode aliases occurred. Tests built the V3 names directly so the host could not collapse them before backup. The same test measures both behaviors independently on each CI volume. A separate path over 1,300 bytes exercised the local length rules.

The [cost model](ALGORITHMS.md#tree-restore-and-name-resolution) distinguishes the catalog from file contents, and memory from cumulative temporary writes.
