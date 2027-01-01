# Change log

Headings name package versions. The release workflow takes the matching section directly from the tested source package.

## Unreleased

- Generate and recover parity with the built-in [verified Reed–Solomon codec](PARITY-PROOF.md). The stored `rs8-v1` bytes and recovery thresholds are unchanged.

## 0.7.1

**Breaking Rust API change for callers upgrading from 0.7.0.** `grant`, `grant_delegable` and `accept` now return `Result<GrantReceipt>`, like their `_once` variants. Replace `let ordinal = repo.grant(to, versions)?` with `let receipt = repo.grant(to, versions)?`. A grant can be committed even when mailbox delivery fails. Keep `receipt.ordinal` and `receipt.snapshot`, check `receipt.delivery` and [retry pending deliveries](https://github.com/fabien-joubert/steady-backup/blob/v0.7.1/GUARANTEES.md#authority-and-access) with `deliver_pending()`.

The V4 storage format is unchanged. Repositories remain readable and writable in both directions with 0.6.0 and 0.7.0. No migration is required.

- Restoring an older snapshot or recovering it to a copy now considers intermediate parity protection when the latest protection is unusable. Sparse protection can increase S3 requests. Use `restore_with_search` to limit the search.
- On Unix, a failed root directory sync now stops the write even on retry while the new subdirectory is visible. Each `Disk` instance confirms the directory before reuse.
- The reader specification clarifies that a restricted reader may receive a child file without its parent directory or siblings.
- The offline manual documents the new Verus checks for protection traversal and directory synchronization, including their assumptions.

## 0.7.0

Protocol V4 is the first version we intend to stabilize through human review.

V4 preserves read and write compatibility with library 0.6.0. Rust callers must update some imports and method calls. See the [migration table](https://github.com/fabien-joubert/steady-backup/blob/v0.7.0/CHANGELOG.md#rust-api-migration).

## Development since 0.6.0

- [Verify a restored folder](RESTORE.md#verify-a-restored-folder) against the selected snapshot or confirmed plan paths. Compare local bytes by authenticated digest or direct file diff.

- [Diagnose a source folder](scripts/manual/guide/backup.md#check-a-folder-first) without repository I/O or collect issues during a single checked backup. A rejected source cannot publish a snapshot.

- [Resume an interrupted tree restore](RESTORE.md#resume-an-interrupted-tree) by checking existing files against the chosen snapshot. Preserve conflicts and avoid downloading content already verified locally.

- [Preview a restore](PREVIEW.md) before writing. Inspect paths, space by volume and conflicts. Limit remote reads, resume a session and choose adaptive or strict installation. Existing V3 repositories need no changes.
- Keep conflicting snapshot names distinct on restore. Emit path changes and a local JSON Lines report, verify the naming and batch rules with Verus, and [bound the catalog sort](NAMING.md) without changing V3.

- Check V3 blocks, files, snapshots, metadata, indexes, journal entries, parity or all signed history with `audit`. Separate original damage from verified recovery. Inspect visible storage names independently with `audit_inventory`.
- Resume a check inside a file with encrypted local progress, sample distinct blocks or whole file versions, and exercise the parity decoder without changing the source.
- Group manifest reads by pack and match catalog entries with bounded encrypted sorts. See the [integrity guide](INTEGRITY.md) for S3 request counts and the two-million-version qualification.
- Browse V3 trees by path, page through folders and resume ordered walks. New snapshots include optional encrypted navigation pages. Rebuild them on demand without rewriting the signed history.

- Compare files in one logical pass and inspect snapshots or full backup histories with `diff::files`, `diff::snapshots` and `diff::repositories`. Supports restricted grants, optional full verification and per-side recovery reports without changing V3.
- Add a six-page offline guide and generate the public Rust API reference and dependency inventory from the build, including optional S3 support.
- Recover a requested V3 version through older signed protection when recent catalog pages fail. Report its provenance and keep the original position.
- Inventory surviving versions and export selected files to a private directory with `Salvage`. Honor each recipient's original decisions across mailbox gaps.
- Distinguish publication, signed coverage and physical tolerance. Use `scope_clean()` for a targeted read. `healthy()` now requires repository scope.
- Limit the writer's incremental protection index in memory. An encrypted page cache on disk is optional.
- Test alternating writers since 0.6.0 and ship the offline recovery and reader manual. The V3 wire format is unchanged.

### Rust API migration

This is a source-breaking reorganization. Protocol V4 retains the existing wire format, repository keys and stored snapshots. Keep the core imports and add the [modules](README.md#public-api) used by your application. For example, import `steady_backup::backup::Stream` and `steady_backup::store::ReadStore`.

| Previous call | Current call |
| --- | --- |
| `FORMAT` | `PROTOCOL` identifies the specification (4). The fixed CBOR tag remains 3. Never serialize the protocol number. |
| `source.restore_from(repo, dest)` | `repo.restore(source, dest)`. Custom targets implement `restore::Restore::restore_reported` only. |
| `repo.restore_tree(id, dir)` | `repo.restore(id, dir)` |
| `repo.restore_stream(id, name, out)` | `repo.restore((id, name), out)` |
| `restore_tree_with_report`, `restore_stream_with_report`, `restore_with_report` | `repo.restore_reported(source, destination, callback)` with the same source forms as `restore` |
| `repo.backup_with(source, compression, operation)?` | `repo.backup_with_options(source, backup::BackupOptions { compression, operation }, None)?.snapshot` |
| `repo.verify_batches(limit, progress)?` | `repo.verify_all(limit, progress)?.versions()` |
| `diff_files`, `diff_snapshots`, `diff_repositories` | `diff::files`, `diff::snapshots`, `diff::repositories` |

`backup_with_options` preserves the typed publication and protection errors. Inspect the error before retrying. Callers that need `std::io::Error` can convert with `?`.

## 0.6.0

This experimental build includes the changes since 0.2.0.

- Recover unreadable local objects and truncated S3 ranges with authenticated parity. Preserve access and transport errors. Earlier pinned snapshots can use later protection without importing later versions.
- Save the parity policy across restarts. New repositories start with protection off. Use 10% as a starting point. A single new pack can still require another full pack immediately.
- Use `backup`, `check`, `restore_reported` and `repair` with typed backup outcomes, retry requests, optional callbacks and structured reports.
- Stream protection pages for targeted recovery and incremental backups. Resume journal validation from a trusted external checkpoint and skip previously accepted packs during replication.
- Regroup parity in a verified separate store with `compact`. Use `compact_snapshots` for selective retention with a new identity. Reissue grants after selective retention. Neither operation deletes the source.
- Replace the erasure coding dependency to remove the indirect `lru` dependency covered by [RUSTSEC-2026-0253](https://rustsec.org/advisories/RUSTSEC-2026-0253.html). Verify the stored parity bytes against the original encoder at every rate and group size.
- Exercise interrupted writes, disk-full errors, randomized corruption, an older Windows repository, a two-million-file synthetic workload and an isolated MinIO service.

**Upgrade guidance.** Back up the repository and keep the original reader. This build reads the 0.2.0 format 3 test repository. Older readers cannot interpret an explicit `configure_parity` record. Formats 1 and 2 are unsupported. Keep independent copies and recovery credentials. Field qualification and independent review remain open.

## 0.2.0

Introduced format 3 with autonomous snapshots, encrypted catalogs and optional adaptive repair parity.
