# steady-backup

[![CI](https://github.com/fabien-joubert/steady-backup/actions/workflows/ci.yml/badge.svg)](https://github.com/fabien-joubert/steady-backup/actions/workflows/ci.yml)

A Rust library for encrypted, self-contained backups. Use a private local directory or an S3-compatible prefix directly. A fresh process with access to the store and the chosen repository secret can list snapshots, restore them and continue writing. Each repository contains its own journal, catalogs, indexes and data.

The backup and restore logic uses safe Rust. The library denies `unsafe` code by default, with five exceptions for operating system calls in the local disk adapter. CI builds and tests on Linux, macOS and Windows, including unit tests and cross-platform restores. [Verus proofs](PROOFS.md) cover the page layout and byte order of a full restore. A [parity proof](PARITY-PROOF.md) establishes when missing data can be reconstructed from surviving units. The [audit proofs](AUDIT-PROOF.md) cover verdicts, restart boundaries and sampling. See the [guarantee matrix](GUARANTEES.md#guarantee-matrix) for the scope of each result.

**Format 3 is experimental.** V1, V2 and unknown formats are refused before repository writes. There is no migration or compatibility reader. Keep the matching software for old data. See the [storage format](FORMAT.md), [guarantees and limits](GUARANTEES.md) and [current test record](QUALIFICATION-0.6.md).

## Offline V3 manual

Read the [introduction](scripts/manual/guide/introduction.md), [back up a folder](scripts/manual/guide/backup.md) and [restore it](scripts/manual/guide/restore.md). The short guide also covers [guarantees](scripts/manual/guide/guarantees.md), the [two storage backends](scripts/manual/guide/backends.md) and the resolved dependencies. The [mathematical proofs](PROOFS.md) explain byte-for-byte restoration and its assumptions. The **API Reference** includes optional S3 support.

Download the `steady-backup-v3` artifact from CI, extract it and open `index.html`. The archive includes Markdown, standalone SVGs, the license and public test objects. No server, scripts or network connection are needed to read it. Never use example credentials for real data.

The **Technical manual** link opens the detailed [restore](RESTORE.md), [navigation](NAVIGATION.md), [integrity checks](INTEGRITY.md), [salvage](SALVAGE.md) and [protection](PARITY.md) procedures. It also covers [architecture](ARCHITECTURE.md), [threat scenarios](GUARANTEES.md#threat-scenarios), [format 3](FORMAT.md), [reader implementation](READER.md), [vectors](VECTORS.md), [complexity](ALGORITHMS.md) and [compatibility](COMPATIBILITY.md).

Build from the repository root with Python 3.10 or later, the native build prerequisites below and Rust 1.95.0 as used in CI. On Windows use `Scripts/python.exe` inside the virtual environment.

```sh
python3 -m venv target/manual-env
target/manual-env/bin/python -m pip install --require-hashes -r scripts/manual/requirements.txt
target/manual-env/bin/python scripts/manual/build.py
```

Open `dist/steady-backup-v3/index.html` or extract `dist/steady-backup-v3.zip`. The builder checks local links, section anchors and the standalone diagrams. The [compatibility checks](COMPATIBILITY.md#how-to-check-a-change) exercise both directions against v0.6.0.

- `cargo metadata --locked --all-features` supplies exact dependency versions for all targets. Edit only [the reasons](scripts/manual/dependencies.json) to explain a package. A missing reason leaves the cell empty.
- `cargo doc --locked --all-features --lib --no-deps` supplies the public declarations and documentation. Describe the behavior, guarantees, algorithm and cost (`O(...)`) in Rust doc comments. Methods shared by both stores are documented on their traits. The [generator](scripts/manual/reference.py) adds notes for third-party re-exports. Build once with dependencies available, or set `CARGO_NET_OFFLINE=true` after caching the locked crates.

## Compare backups

[Verify a restored folder](RESTORE.md#verify-a-restored-folder) with `verify_restored_tree`. A completed tree plan can also check the names actually installed, including automatic renames.

Use [three read-only comparisons](DIFF.md) independently on local and S3 storage. Start with `diff_repositories` for the history or `diff_snapshots` for paths. Both compare authenticated manifests by default. Select `DiffMode::Verify` to check availability. Use `diff_files` for byte offsets and optional plaintext fragments.

```rust,no_run
use steady_backup::{DiffView, DiffFile, DiffBytes, Id, ReadStore, Repository, diff_files};
use std::{io, path::Path};

fn changed(repo: &Repository<impl ReadStore>, saved: Id, path: &Path) -> io::Result<bool> {
    let view = DiffView::Repository(repo);
    let report = diff_files(view.version(saved), DiffFile::external(path),
                            DiffBytes::Positions, |_| Ok(()))?;
    Ok(report.changes != 0)
}
```

## Installation

Use Rust 1.90 or later with a native C toolchain for libsodium. The C Zstandard reference is a test dependency. To try the current checkout from a sibling project, use a path dependency.

```toml
[dependencies]
steady-backup = { path = "../steady-backup" }
```

Add `features = ["s3"]` inside the dependency table for S3. Pin the revision and the application's lockfile when deploying from Git. Release `v0.1.0` uses format 2. This checkout can read the original 0.2.0 format 3 fixture. Upgrade all readers before using `configure_parity`. Older readers cannot interpret its explicit setting.

## Everyday API

```rust,no_run
use steady_backup::*;
use std::path::Path;
fn save(repo: &mut RepositoryWriter<Disk>, source: &Path) -> Result<BackupReceipt, BackupError> {
    repo.backup(source)
}

fn inspect(repo: &Repository<Disk>, snapshot: SnapshotId, destination: &Path)
    -> Result<(), Box<dyn std::error::Error>> {
    let report = repo.check()?;
    println!("{:?}", report.protection);
    let (_, restored) = repo.restore_reported(snapshot, destination, None)?;
    println!("{} incidents", restored.incidents.len());
    Ok(())
}
```

Use `repo.configure_parity(Parity::RECOMMENDED)?` once to remember 10% immediately, or `set_parity` to commit the preference with the next backup. A new repository starts with parity off. The last committed snapshot or explicit configuration wins, even after a restart. A one-off `protect` leaves that preference unchanged.

- `backup` accepts a path, a mutable array or slice of named streams, or a `BackupSource`. The receipt contains the user snapshot and the protection receipt for this operation. `backup_with_options` adds compression, an optional operation ID and an event callback.
- `check()` runs a full diagnostic. Check `configured`, `active`, `protected_through`, `protection` and `incidents`. An interrupted check has a partial report. Use `verify_all` for strict verification of the original copy.
- `restore` accepts a snapshot ID, a (snapshot ID, stream name) pair or a version. Use `restore_reported` for the same choices with a report and optional callback.
- `repair(empty_store)` rebuilds and verifies the entire history in another location. It returns a read-only repository and a recovery report. Check the destination's parity coverage as well. See [the parity guide](PARITY.md) for retry and reporting examples.

## First use

Create a private empty directory. Choose exactly one unlock method for the new repository. The example uses a password supplied by the caller.

```rust
use steady_backup::{Credentials, Disk, Repository, Stream};
use std::{io::Result, path::Path};

fn example(base: &Path, password: &[u8]) -> Result<()> {
    let store = || Disk::new(base.join("objects"));
    let secret = Credentials::Password(password);
    let mut repo = Repository::init(store()?, secret)?;
    repo.backup_tree(base.join("documents"))?;
    let mut input = &b"database export"[..];
    let mut stream = Stream::new("database", &mut input);
    stream.metadata = b"example-v1";
    repo.backup_streams(&mut [stream])?;
    drop(repo);

    // Only the address and the secret are needed to reopen.
    let mut repo = Repository::open(store()?, secret)?;
    let list = repo.snapshots()?;
    assert_eq!(list.len(), 2);
    repo.restore(list[0].id, base.join("restored"))?;
    let mut bytes = vec![];
    let info = repo.restore((list[1].id, "database"), &mut bytes)?;
    assert_eq!(info.metadata, b"example-v1");
    assert_eq!(bytes, b"database export");
    repo.backup_tree(base.join("restored"))?;
    assert_eq!(repo.verify_all(32, |_| Ok(()))?.snapshots(), 3);
    Ok(())
}
# fn main() -> Result<()> {
# let dir = std::env::temp_dir().join(format!("steady-doc-{}", std::process::id()));
# std::fs::create_dir(&dir)?;
# std::fs::create_dir(dir.join("objects"))?;
# std::fs::create_dir(dir.join("documents"))?;
# std::fs::write(dir.join("documents/report.txt"), b"report")?;
# let result = example(&dir, b"disposable test password");
# std::fs::remove_dir_all(&dir)?;
# result
# }
```

For key access, generate a fresh `Owner::generate()?` and retain its 32-byte secret securely **before** calling `init`. Use `Credentials::Key(owner.secret())` to initialize and `Credentials::Key(&saved_key)` to reopen. Never use password bytes as a raw key. In password mode, the repository contains an encrypted copy of a random owner secret. Losing the chosen password or key can make all backups inaccessible.

### Using S3 directly

With the `s3` feature, supply the endpoint, region, bucket, prefix and URL style in `s3::Config`. The callback returns the current S3 credentials for each request. The repository key is separate. This example appends to an existing repository. For a new, empty prefix use `Repository::init` once.

```rust,no_run
# #[cfg(feature = "s3")]
# mod example {
use steady_backup::{Credentials, Id, Repository, SnapshotInfo, s3};
use std::{io::Result, path::Path};

fn append(
    config: s3::Config,
    access: impl Fn() -> Result<s3::Credentials> + Send + Sync + 'static,
    repository_key: &Id,
    source: &Path,
) -> Result<SnapshotInfo> {
    let store = s3::S3::new(config, access)?;
    let mut repo = Repository::open(store, Credentials::Key(repository_key))?;
    repo.backup_tree(source)
}
# }
# fn main() {}
```

## Snapshot operations

- `Repository::open` returns a writer with read access. `open_read_only` takes the same credentials and drops signing authority. `open_view` accepts a read-only `ViewKey` from `writer.view_key()?`. Opening never writes. Only `init` initializes storage.
- `snapshots()` lists complete backups oldest first. `latest()` returns `None` on a new repository. Ordering follows the authenticated journal, independent of clock drift. Each handle sees the history as of opening and its own subsequent writes. Reopen to see other writers.
- Use [`diagnose_tree`](scripts/manual/guide/backup.md#check-a-folder-first) for a read-only source scan. A writer's `backup_tree_checked(path, on_issue)` checks and backs up in one pass. It reports reachable source problems without publishing an incomplete snapshot.
- `backup(BackupSource::Directory(path))` and `backup(BackupSource::Streams(&mut streams))` share the same deduplication, compression and publication logic. One snapshot contains one kind. Use `entries(id)` for names and version IDs. Rights changes, index rebuilds and low-level additions do not create user snapshots.
- `restore_tree` restores a complete tree into a new or empty private directory with an existing parent. It adapts colliding names and records changes in a local plaintext [rename report](NAMING.md). Use `restore_tree_with_options` for path events, custom report placement and explicit resource budgets. After interruption, [resume the same snapshot](RESTORE.md#resume-an-interrupted-tree) with `resume_tree(id, destination)`. It checks local bytes and preserves conflicting files. `restore_stream(id, name, writer)` returns the metadata after verifying the stream. Discard output on error.
- `backup_once(operation, source)` allows an identical retry after a lost response. Retain the operation ID only when this behavior is needed. A retry rereads the source and checks its contents, names, order, metadata, times and compression. A new plain backup always expresses a new intent. If a publication is uncertain or conflicts with another writer, reopen before retrying.

Tree backups preserve file contents, relative names, empty subdirectories and modification times, subject to destination timestamp precision. The source root is implicit. Use ordinary files and directories with UTF-8 names, up to 255 bytes per component, 4,096 bytes per relative path and 256 levels. Unsupported names, symbolic links, special files and unreadable entries abort publication. Permissions, ownership, extended attributes and hard-link relationships are outside this format. Restore uses private files and directories. Use a stable source or an OS snapshot for a consistent point in time. A live directory walk cannot freeze concurrent changes.

Stream names are unique within each snapshot. A stream can have up to 32 KiB of application metadata. Supply `size` and/or `digest` when available to reject early EOF or incorrect data. A non-replayable export needs a fresh source after a failed read.

## Optional repair parity

**Use `Parity::RECOMMENDED` (10%) especially on storage without end-to-end file data checksums.** Even on [ZFS](https://openzfs.github.io/openzfs-docs/man/master/8/zpool-scrub.8.html) or [Btrfs](https://btrfs.readthedocs.io/en/latest/Scrub.html), check the actual data checksum and redundancy configuration. Checksums detect damage. Repair requires enough intact information. Keep an independent backup because the parity lives in the same repository.

A repository starts with `Parity::Off`. Reopening restores the last committed policy. `Five`, `Ten`, `Fifteen` and `Twenty` target 5%, 10%, 15% and 20%. The first protected backup covers existing history. Subsequent backups protect new objects immediately and raise older groups to the requested minimum.

```rust,no_run
use steady_backup::*;
use std::{io::Result, path::Path};

fn save(repo: &mut RepositoryWriter<Disk>, source: &Path) -> Result<SnapshotInfo> {
    repo.set_parity(Parity::RECOMMENDED);
    let saved = repo.backup(source)?;
    assert_eq!(saved.protection.unwrap().request.backup, Some(saved.id));
    Ok(saved.snapshot)
}

fn extract(repo: &Repository<Disk>, version: Id, to: &Path) -> IntegrityResult<FileInfo> {
    let mut events = Vec::new();
    repo.restore_file_with_report(version, to, Some(&mut |event| {
        events.push(event);
        Ok(())
    }))
}
```

**The target is not a storage cap.** At 10%, a group of 20 equal packs adds two parity packs. Eight add one (+12.5%). A lone new pack gets a full-size parity object (+100%) even if earlier backups have space in their groups. Indexes, the encrypted parity catalog and its rescue copies add bytes too. Use `estimate_protection` before protecting existing data and inspect the receipt after each backup.

Run `check_integrity(None)` on demand. A restore reconstructs damaged objects in memory and leaves the source untouched. If finalizing protection fails, the backup has already committed. Resume the `ProtectionError` request without repeating the input. See the [parity guide](PARITY.md) for sizing, notifications, retries and recovery into a fresh store.

## Lower-level operations

`SnapshotId` selects a backup. The low-level `Snapshot` returned by `snapshot()` identifies an exact journal publication. `Repository::open_at` opens an explicitly selected position. Use these lower-level APIs for individual versions, sharing and optional replication.

| Need | API and contract |
| --- | --- |
| New independent version | `add` or `add_with` consumes a stream to EOF. Use `Batch::add_checked` for a known length and BLAKE2b-256 digest. |
| Resume one stable seekable source | Save an `OperationId` and use `resume`. Reopen the writer after an uncertain publication. `completed(id.0)` checks the single-file outcome. A new `resume_attempt` number bypasses broken staging without changing the source binding. |
| Atomic group | `batch` commits all versions together. Keep returned handles provisional until it succeeds. `batch_once` binds ordered source descriptors and returns the same committed versions on retry. |
| Concurrent additions | `add_parallel` accepts per-input IDs, lengths, digests and metadata. Independent producers feed a single ordered coordinator. If an input fails, earlier commits remain valid. Retry with the same IDs. |
| Scoped rights | Persist an ID and use `grant_once`, `grant_delegable_once`, `accept_once` and `revoke_once`. Retrying an identical committed decision recovers its original outcome. |

Each plain `add`, `batch` or convenience grant call expresses a new intent. Repeating one after a lost response can produce another version or decision. Use the ID-bearing forms where automatic retries are required. A durable intent cannot be reused with changed parameters, even after input failure. Uncommitted ciphertext may remain forever.

`Compression::Raw` disables compression. `Compression::Zstd(level)` accepts −5 through −1 and 1 through 9. The default is 1. Lower levels favor speed. Metadata is opaque and limited to 32 KiB. An unexpected EOF on a stream with no independently known length is indistinguishable from normal completion.

## Access and reads

Authenticate each public `Recipient` outside the store. A normal grant allows reading up to 1,024 selected versions. Only the publisher can make a grant delegable. The delegate signs a request against the exact current snapshot. The publisher checks the signature and active rights for every version. A delegated grant only conveys reading.

The publisher must deliver each committed grant even after revocation. Check `GrantReceipt::delivery` separately. If a recipient's first delivery fails, further decisions can commit, but delivery waits for the preceding authenticated envelope. Other recipients can continue. Call `deliver_pending` after an outage or restart. It scans the signed journal and retries affected windows oldest first. Reuse an operation ID only for the same intent.

Use `Reader::entries(ordinal)` to obtain the names from just the granted manifests. A reader needs its own high-entropy secret, the authenticated repository identity and a copy containing its grants. Grants are numbered from one. Use `require_through` with an independently retained ordinal to detect a missing prefix. Absence of the next grant cannot prove freshness.

`ReadSession` pins one owner snapshot or one reader grant. Its default 64 MiB cache budget covers reusable page and content payloads. Allocator overhead, pinned capabilities, open handles, codec state and in-flight work are additional. Set `cache_bytes` to zero to disable optional caching. Concurrent requests for the same segment in a caching session can share the load. Errors are retried on the next independent request. Sessions are independent and do not write plaintext to disk.

`VirtualFile` supports metadata, length, positional reads, `Read` and `Seek`. Direct reads outside a session retain no content cache. A 4 KiB read can still fetch and authenticate a full chunk. Reuse an explicit session for repeated access. Use `VirtualFile::verify_all` or a complete restore to check the entire file. Implement `Namespace` to expose a read-only tree through `session.filesystem(...)`. The caller supplies scoped directory names and native name policies. The library does not install a driver or mount a system volume.

## Recovery and replication

For normal recovery, call `Repository::open` on the existing store. The following tools are optional for copying or reconstructing a repository. The completed copy is independently usable with its original credentials.

| Need | Operation |
| --- | --- |
| Recover a pinned view into an empty destination | Call `recover_with_options(sources, target, owner, head, RecoveryMode::Snapshot)`. Inspect the returned repository and `RecoveryReport`. |
| Require every historical view | Choose `RecoveryMode::FullHistory`. The original `recover_to` remains strict and returns the repository alone. |
| Resume an interrupted recovery | Use `recover_resumable(sources, target, owner, head, mode, &mut state)` from the first attempt. Supply the same external state, destination, owner view key, pin and mode on retry. |
| Advance an existing backup | Use `copy_since` with its last acknowledged pin. Repeating a partially acknowledged transfer is safe. Verify the destination before acceptance. |

Supply read-only sources from the same history. `RecoveryMode::default()` selects `Snapshot`. Both modes require the entire signed journal, the pinned indexes and all recorded packs. The report contains a fresh destination `receipt` and ascending inclusive ranges in `unavailable_views` for older views missing superseded search indexes.

Give each resumable recovery its own private, exclusive `AnchorStore`. For example, pass a separate, existing directory to `FileAnchor::new`. Never supply the publisher's anchor. Retain the record through success. A partial target without its matching record and marker requires a fresh destination. The transfer returns a read-only handle. A completed copy can be reopened independently. Writing to divergent copies creates separate histories.

Use `rebuild_indexes` on the active publisher to reconstruct derived checkpoints from intact journal deltas. `reimport` copies individual verified V3 versions and their application metadata into another V3 repository. It does not import the source snapshot catalog or permissions.

Keep independent copies. A stream can return an authenticated prefix before a later error. Discard incomplete output. `restore_file` is an explicit plaintext export to a new destination. A crash can leave private staging data.

## Retention and compaction

Use a second empty private directory or dedicated S3 prefix with enough capacity for a complete copy. Keep the original until the replacement has been independently reopened and tested. A failed operation can leave partial data in the new location. Only accept a completed report. The library never deletes the original or switches locations automatically.

| Goal | API | What survives |
| --- | --- | --- |
| Regroup immediate parity and omit abandoned writes | `writer.compact(target)` | Entire signed history, snapshot and version IDs, grants, operation IDs and original credentials. A new maintenance checkpoint and regrouped parity are published in the destination. |
| Keep selected backups under fresh credentials | `repo.compact_snapshots(target, credentials, retention, parity)` | Selected trees and streams, ordering, contents, metadata and times. New repository identity and new IDs. Reissue grants explicitly. Standalone low-level versions, original journal and operation IDs stay only in the source. |

```rust,no_run
use steady_backup::*;
fn keep_last(repo: &Repository<Disk>, empty: Disk, fresh_key: &Id)
    -> std::io::Result<CompactionReport> {
    let (copy, report) = repo.compact_snapshots(
        empty, Credentials::Key(fresh_key), Retention::Latest(30), Parity::RECOMMENDED,
    )?;
    assert!(report.integrity.healthy());
    println!("{} payload bytes", copy.usage()?.bytes);
    Ok(report)
}
```

Generate and save the fresh key before starting. Alternatively supply a fresh password. `Retention::All` re-encrypts all user snapshots. `Only(vec![id1, id2])` selects specific ones. Empty, duplicate or unknown selections fail before initialization. The report maps old IDs to new ones. Input data is streamed and checked against each authenticated size and digest. During this offline rebuild, protection is computed once across the selected data before final verification.

Stop writers during full compaction. Publishing independently to the old and new locations can fork history. If the original used an anchor, keep it with the original only. Use autonomous open on the new copy. Full compaction uses the highest of the snapshot requests, the saved policy, the active catalog rate and the minimum rate needed to explain each retained group's shard count. It keeps the saved setting for future backups. You can interrupt the copy through the `Phase::Repair` progress callback in `compact_with_progress`. It can change which failures are recoverable together. Compacting small repositories may increase their size. Compare `usage()` at rest on both locations. It includes unreachable objects but excludes directory allocation, provider versions and billing overhead. Reclaim physical space by retiring the old location under your own retention policy after acceptance.

## Large repositories

Use [snapshot navigation](NAVIGATION.md) for a single tree file, a directory page or a resumable walk. `repo.browse(id, Default::default())?.restore_file("photos/a.jpg", "recovered.jpg")?` verifies the selected version and installs it exclusively. `entries(id)` still validates the full catalog. New backups build an optional signed path index. Check `writer.last_index_attempt()` for an independent warning and call `writer.build_path_index(id, Default::default())?` for older backups.

If your application already accepted a verified journal position, retain its `Snapshot::to_bytes()` outside the repository. Pass that trusted position to `Repository::open_since(store, credentials, trusted)` or `open_read_only_since`. These operations authenticate genesis, check that exact boundary and verify each later publication. A stale listing or mismatched boundary fails. Use ordinary open on a new client and `verify_all` to recheck the complete history.

`copy_since_with_protection` inherits previously acknowledged data under an identical signed catalog suffix. An unchanged copy reads no packs. A higher rate or a changed catalog can require more work. This incremental operation assumes the accepted prefix was retained. Check each destination independently before relying on it.

## Verifying a copy

Use [scoped integrity checks](INTEGRITY.md) for a block, a file, a snapshot, metadata, indexes, the journal, parity or all signed history. `audit` reports the scope, original damage, recovery and traffic separately. `audit_pass` limits new reads and resumes from encrypted local observations. For a sample, `AuditOptions::sample(100)` draws up to 100 distinct blocks. Always inspect the returned status and coverage.

Run `Repository::verify_all(limit, callback)` for completed version counts or `verify_with_progress(limit, callback)` for `VerificationProgress`. Use a positive limit. The detailed callback starts before the first history read and reports `History`, `Indexes`, `Versions` and `RemainingBlocks`. Counters describe completed work in different units. `stored_bytes` counts complete encrypted packs, including manifests. It excludes separate index pages and publications and can differ from network traffic. A percentage based on version count alone can reach 100% while blocks still need checking.

Return an error from the callback to cancel. Only a successful return yields a `VerificationReceipt`. Verify each required location independently. Neither verifier uses an existing read session.

## Storage and minimalism

A custom `ReadStore` needs bounded reads, a stable location identity and `last_publication` for discovery. Implement `last_protection` to discover a protected tail when several final publications disappear. Without this hint the opener can probe the next sequence. `open_at` accepts an exact trusted pin without listing healthy data. On damage, a parity listing can locate protection created later. A local adapter should return its canonical `local_root`. `WriteStore` adds exclusive durable creation and namespace checks. Local Linux storage must support `renameat2(RENAME_NOREPLACE)`.

The optional low-level `RepositoryWriter::create` and `RepositoryWriter::open` pair maintains caller-managed publication state through `AnchorStore`. Never mix these operations with autonomous writes to the same history. New deployments can use `Repository::init` and `Repository::open` throughout.

Enable the optional `s3` feature and supply HTTPS endpoint, bucket, region, prefix, URL style and a credential callback. Support conditional creates, readback, ordered listing on initialization and discovery and exact-version reads. Use a dedicated namespace protected against replacement and deletion, including by lifecycle rules. A conditional probe leaves a small immutable canary. Never log signed URLs. Credentials are independent of repository keys.

Provider policy, app-specific metadata, background services, in-place deletion, bidirectional sync and old-format conversion remain outside the library. This keeps placement, retention, recovery policy and acceptance decisions in the caller.

## Rehearse a restore on your storage

Use a frozen, representative copy of a supported tree and a **separate private scratch directory**. Both directories must already exist and must be disjoint. Give the test exclusive use of the tree and scratch location. Allow space for two complete protected stores and one plaintext restore. Use an encrypted scratch volume for sensitive inputs. The test creates a random private subdirectory and an ephemeral key. It checks the source repository, copies it with `repair`, reopens the copy and compares every restored file, directory and byte with the input. It never uses an existing backup or its keys.

```sh
STEADY_TRIAL_SOURCE=/path/to/frozen-copy STEADY_TRIAL_SCRATCH=/private/scratch \
  cargo test --locked --release --test field representative_tree -- --ignored --exact --nocapture
```

The test removes its own subdirectory on normal completion, including returned errors. An abrupt stop may leave plaintext files under `steady-trial-*`. Errors can include source paths. Keep logs private. The printed stored size counts object payloads in the primary copy. This exercise cannot validate crash durability, hardware behavior or long-term retention.

## Reproduce

Use an isolated Cargo target directory. All inputs are synthetic. The optional prior test requires the trusted v1 roundtrip executable. Large tests need several GiB of temporary space.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
sh scripts/check.sh
sh scripts/consumer.sh
cargo test --locked --release --test recovery -- --include-ignored --test-threads=2
cargo test --locked --release --test scale read_latency -- --ignored --nocapture
cargo test --locked --release --test scale levels -- --ignored --nocapture
cargo test --locked --release --test scale million -- --ignored --exact --nocapture
cargo test --locked --release --test scale two_million_protected_files -- --ignored --exact --nocapture
STEADY_MILLION_UNIQUE=1 cargo test --locked --release --test scale distinct -- --ignored --nocapture
STEADY_V1_BINARY=/path/to/trusted/roundtrip cargo test --locked --release --test disk real_prior_binary -- --ignored
```

See [the 0.6 test record](QUALIFICATION-0.6.md) for the disposable MinIO test, additional checks, results and remaining field work. The [0.2.0 format 3 measurements](QUALIFICATION-v3.md) and [format 2 measurements](QUALIFICATION-v2.md) are historical.

### Mathematical proofs and mutation tests

The [proofs](PROOFS.md) cover V3 page validation, the partition of a complete tree, ordered restore assembly and successful completion under explicit interface contracts. The [Reed–Solomon proof](PARITY-PROOF.md) covers the coefficients used to generate and recover V3 parity. The [audit proofs](AUDIT-PROOF.md) cover receipt eligibility, resumed file checks and reservoir sampling. The [atomic publication proof](PUBLICATION-PROOF.md) covers journal confirmation, concurrent writers and identified retries. The unit tests run under ordinary Cargo. To run the optional proof, use Rust 1.95.0 and the matching [Verus release](https://github.com/verus-lang/verus/releases/tag/release/0.2026.06.07.cd03505). Keep the extracted distribution together and set `VERUS` to its executable. The library has no Verus dependency.

```sh
cargo test --locked --release --lib pack::
cargo test --locked --release --lib assembly::
cargo test --locked --release --lib parity::
cargo test --locked --release --lib parity::codec::erasure_tests::every_v3_erasure_pattern -- --ignored --exact --nocapture
export VERUS=/path/to/verus
"$VERUS" --crate-type=lib src/pack/layout.rs
"$VERUS" --crate-type=lib src/assembly.rs
"$VERUS" --crate-type=lib src/parity/weights.rs
"$VERUS" --crate-type=lib src/audit/decision.rs
"$VERUS" --crate-type=lib src/audit/sampling.rs
"$VERUS" --crate-type=lib src/publication.rs
python3 scripts/check-entries.py --mutations
```

The script compiles temporary copies of the production modules and tests. It checks the unmodified code first and injects one fault per copy. A `FAIL` in a mutation row means the corresponding check rejected that edit. The command succeeds only for the expected outcomes, including one adapter fault outside the proof and six equivalent controls. Compilation failures, timeouts and missing proof tasks abort the experiment.

## License

This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was not distributed with this file, You can obtain one at <https://mozilla.org/MPL/2.0/>.

The [MPL-2.0 license](./LICENSE) covers the original source files, tests, examples, scripts and documentation in this repository. Dependencies retain their own licenses.
