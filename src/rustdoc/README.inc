<!-- Generated from README.adoc by scripts/manual/asciidoc.py -->
# Newlin

Newlin is a **Rust backup library** that lets your application save, compare and restore versions of files and folders.

**Git-like history for encrypted backups, built into your Rust app.**

- **Linux, macOS and Windows.** We [test restores across platforms](docs/guide/introduction.adoc#what-has-been-tested) by having each system restore backups made on the other two.
- **Local or remote storage.** Use the same backup and restore API for a [local drive](docs/guide/backends.adoc#local-disk) or an [S3-compatible service](docs/guide/backends.adoc#s3-compatible-storage).
- **Runs inside your app.** Call the [Rust API](docs/guide/backup.adoc) directly. Local backups need no separate server or database.
- **Deduplication by default.** Newlin [reuses unchanged blocks](docs/guide/how-it-works.adoc#saving-a-second-version) even within large files. It [rereads the source](docs/guide/performance-and-storage.adoc) on each backup.
- **Encryption and access control.** [Authenticated encryption](docs/guide/how-it-works.adoc#who-can-read-the-book) protects file contents and paths by default. You can [share selected snapshots](docs/reference/GUARANTEES.adoc#authority-and-access) without revealing the owner key.
- **Verifiable restores.** [Check a file or the entire repository](docs/reference/INTEGRITY.adoc) for damage, then [compare a restored folder](docs/guide/restore.adoc#check-the-restored-folder) with its snapshot. Our [mathematical proofs](docs/reference/PROOFS.adoc) explain when a restore reproduces every byte.
- **Free and open source.** Newlin is available under the [Mozilla Public License 2.0](https://github.com/fabien-joubert/newlin-backup/blob/main/LICENSE).

**[Add Newlin to your Rust app →](#installation)**

**Continuity by design.** With the repository and its owner key, your app can restore files and keep making backups on a new machine, even if the original computer is gone. [See the philosophy behind Newlin →](docs/guide/faq.adoc#why-is-it-called-newlin)

[Read the manual](https://fabien-joubert.github.io/newlin-backup/) · [Download the offline ZIP](https://fabien-joubert.github.io/newlin-backup/newlin-backup-v5.zip) · [Rust API](https://fabien-joubert.github.io/newlin-backup/api.html)

See [Features](docs/guide/features.adoc) for a quick overview of what you can back up, restore and verify. [Inside a V5 repository](docs/guide/repository-layout.adoc) shows where snapshots, keys and file contents live. [How it works](docs/guide/how-it-works.adoc) follows a file from its first backup to recovery after damage.

[![CI](https://github.com/fabien-joubert/newlin-backup/actions/workflows/ci.yml/badge.svg)](https://github.com/fabien-joubert/newlin-backup/actions/workflows/ci.yml)

Backup and restore use safe Rust. The disk adapter isolates the operating system calls that require `unsafe`. The [guarantee matrix](docs/reference/GUARANTEES.adoc#guarantee-matrix) distinguishes unit tests, Verus proofs and assumptions.

**Protocol V5** uses a unique owner key per repository. Review the [caller responsibilities](docs/reference/GUARANTEES.adoc#caller-responsibilities), test a restore and keep an independent copy. See the [limits](docs/reference/GUARANTEES.adoc) and [what Newlin won’t do](docs/reference/WONTDO.adoc).

## Installation

Rust 1.90 or later and a native C toolchain for libsodium are required. For a checkout beside your application, use a local dependency.

```toml
[dependencies]
newlin = { path = "../newlin-backup" }
```

Upgrading from Steady Backup on V5? Change the dependency name to `newlin` and replace `steady_backup::` with `newlin::` in your imports. Keep your existing owner key and repository. No data conversion is needed for this rename.

## Everyday API

Create a private empty directory for the store. Call `Repository::init` once, then `Repository::open` to append or `Repository::open_read_only` to read. A writer also supports all read operations.

```rust,no_run
use newlin::{backup::*, *};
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

Use a stable source tree. Choose a new or empty restore directory outside the repository. Discard streamed output on error. Keep the receipt if a backup needs a retry. A `ProtectionIncomplete` error means the snapshot already exists.

## Public API

The crate root exposes `Owner`, repository handles, local storage, IDs and snapshot information. Import specialized types from their modules.

Call `newlin::version()` without opening a repository to read `name`, `cargo_version` and `spec_version` (5).
Use `repo.storage_savings()?` for all published versions at the open position, including standalone additions.
Use `repo.snapshot_savings(id)?` for the incremental cost of one backup when it was published.

Both return `StorageSavings`. For 1,000 logical bytes reduced to 600 unique raw bytes and 300 payload bytes,
`deduplication.bytes` is 400 and `zstd.bytes` is 300. Their `logical_percent` values add to 70%.
The Zstd `stage_percent` is 50% of the 600 bytes it received. Raw blocks contribute zero compression savings.
A zero denominator gives `None`. For an entirely reused backup, Zstd saves zero bytes and its stage rate is undefined.

`overhead` separates metadata, index pages, block envelopes, parity and any unassigned pack bytes.
Only the global report includes shared checkpoints, all published parity generations and unassigned bytes.
Optional navigation caches, retry staging, abandoned writes and filesystem allocation are outside this inventory.
These read-only scans can require many remote reads. An unreadable required object fails the report.

| Module | Purpose |
| --- | --- |
| `backup` | [Diagnose sources](docs/guide/backup.adoc), publish trees and named streams, manage retries and compression |
| `browse` | [Look up paths](docs/reference/NAVIGATION.adoc), page through folders and stream entries |
| `restore` | [Preview](docs/reference/PREVIEW.adoc), [restore, resume and verify](docs/reference/RESTORE.adoc) files and trees |
| `diff` | [Compare files, snapshots or histories](docs/reference/DIFF.adoc) |
| `audit` | [Check integrity](docs/reference/INTEGRITY.adoc), sample data and issue verification receipts |
| `parity` | [Configure and inspect protection](docs/reference/PARITY.adoc) and report reconstruction |
| `recovery` | [Salvage files](docs/reference/SALVAGE.adoc), repair a copy or compact into a fresh store |
| `access` | [Manage keys and reader grants](docs/reference/GUARANTEES.adoc#authority-and-access) |
| `store` | Storage traits, bounds and optional external anchors |
| `s3` | [S3-compatible storage](docs/guide/backends.adoc) with the optional `s3` feature |

Use `repo.restore(id, directory)` for a tree, `repo.restore((id, name), writer)` for a named stream, or `repo.restore(version, writer)` for a version. Use `restore_reported` for integrity events. For one file in a large indexed snapshot, use `repo.browse(id, Default::default())?.restore_file("photos/a.jpg", "recovered.jpg")?`.

## First use

Generate an `Owner` once per repository. Persist its 32-byte seed securely **before** calling `init`. An application can restore the same authority with `Owner::from_secret`. This example takes an already saved owner key. The test harness uses an ephemeral key for disposable data.

```rust
use newlin::{Owner, Disk, Repository, backup::Stream};
use std::{io::Result, path::Path};

fn example(base: &Path, owner: &Owner) -> Result<()> {
    let store = || Disk::new(base.join("objects"));
    let mut repo = Repository::init(store()?, owner)?;
    repo.backup_tree(base.join("documents"))?;
    let mut input = &b"database export"[..];
    let mut stream = Stream::new("database", &mut input);
    stream.metadata = b"example-v1";
    repo.backup_streams(&mut [stream])?;
    drop(repo);

    // Only the address and the secret are needed to reopen.
    let mut repo = Repository::open(store()?, owner)?;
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
# let dir = std::env::temp_dir().join(format!("newlin-doc-{}", std::process::id()));
# std::fs::create_dir(&dir)?;
# std::fs::create_dir(dir.join("objects"))?;
# std::fs::create_dir(dir.join("documents"))?;
# std::fs::write(dir.join("documents/report.txt"), b"report")?;
# let result = example(&dir, &Owner::generate()?);
# std::fs::remove_dir_all(&dir)?;
# result
# }
```

**After an interrupted `init`**, try `open` with the saved key. If it succeeds, use that repository. Only retry `init` in a confirmed empty directory or S3 prefix. Preserve any partial destination for inspection. A failed read cannot establish emptiness. See [initialization and recovery](docs/reference/GUARANTEES.adoc#initialization-and-recovery).

### Using S3 directly

With the `s3` feature, supply the endpoint, region, bucket, prefix and URL style in `s3::Config`. The callback returns the current S3 credentials for each request. The repository key is separate. This example appends to an existing repository. For a new, empty prefix use `Repository::init` once.

```rust,no_run
# #[cfg(feature = "s3")]
# mod example {
use newlin::{Owner, Repository, SnapshotInfo, s3};
use std::{io::Result, path::Path};

fn append(
    config: s3::Config,
    access: impl Fn() -> Result<s3::Credentials> + Send + Sync + 'static,
    repository_key: &Owner,
    source: &Path,
) -> Result<SnapshotInfo> {
    let store = s3::S3::new(config, access)?;
    let mut repo = Repository::open(store, repository_key)?;
    repo.backup_tree(source)
}
# }
# fn main() {}
```

Use a dedicated prefix with conditional creates, readback and ordered listing. Keep credentials and signed URLs private. See [storage requirements](docs/reference/GUARANTEES.adoc#durability-and-recovery).

## Offline V5 manual

Open `index.html` in the extracted `newlin-backup-v5` CI artifact. It includes the [guide](docs/guide/introduction.adoc), [format](docs/reference/FORMAT.adoc), [reader specification](docs/reference/READER.adoc), [complexities](docs/reference/ALGORITHMS.adoc), diagrams, test vectors and the generated API and dependency reference. The manual works offline.

Build with Rust 1.95.0 and Python 3.10 or later. On Windows use `Scripts/python.exe` in the virtual environment.

```sh
python3 -m venv target/manual-env
target/manual-env/bin/python -m pip install --require-hashes -r scripts/manual/requirements.txt
target/manual-env/bin/python scripts/manual/build.py
```

Open `dist/newlin-backup-v5/index.html` or extract `dist/newlin-backup-v5.zip`. The builder checks local links, section anchors and the standalone diagrams.

The [documentation sources](docs/README.adoc) serve both editions. Add `--pages` to the build command to stage the public site in `dist/pages/`, including the ZIP. GitHub Actions deploys that edition after the manual checks pass on a push to `main`.

- `cargo metadata --locked --all-features` supplies exact dependency versions for all targets. Edit only [the reasons](docs/dependencies.json) to explain a package. A missing reason leaves the cell empty.
- `cargo doc --locked --all-features --lib --no-deps` supplies the public declarations and documentation. Describe the behavior, guarantees, algorithm and cost (`O(...)`) in Rust doc comments. Methods shared by both stores are documented on their traits. The [generator](scripts/manual/reference.py) adds notes for third-party re-exports. Build once with dependencies available, or set `CARGO_NET_OFFLINE=true` after caching the locked crates.

## Rehearse a restore on your storage

Use a frozen, representative copy of a supported tree and a **separate private scratch directory**. Both directories must already exist and must be disjoint. Give the test exclusive use of the tree and scratch location. Allow space for two complete protected stores and one plaintext restore. Use an encrypted scratch volume for sensitive inputs. The test creates a random private subdirectory and an ephemeral key. It checks the source repository, copies it with `repair`, reopens the copy and compares every restored file, directory and byte with the input. It never uses an existing backup or its keys.

```sh
NEWLIN_TRIAL_SOURCE=/path/to/frozen-copy NEWLIN_TRIAL_SCRATCH=/private/scratch \
  cargo test --locked --release --test field representative_tree -- --ignored --exact --nocapture
```

The test removes its own subdirectory on normal completion, including returned errors. An abrupt stop may leave plaintext files under `newlin-trial-*`. Errors can include source paths. Keep logs private. The printed stored size counts object payloads in the primary copy. This exercise cannot validate crash durability, hardware behavior or long-term retention.

## Reproduce

Use an isolated Cargo target directory. All inputs are synthetic. Large tests need several GiB of temporary space.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
sh scripts/check.sh
sh scripts/consumer.sh
cargo test --locked --release --test recovery -- --include-ignored --test-threads=2
cargo test --locked --release --test scale read_latency -- --ignored --nocapture
cargo test --locked --release --test scale levels -- --ignored --nocapture
cargo test --locked --release --test scale million -- --ignored --exact --nocapture
cargo test --locked --release --test scale two_million_protected_files -- --ignored --exact --nocapture
NEWLIN_MILLION_UNIQUE=1 cargo test --locked --release --test scale distinct -- --ignored --nocapture
```

### Mathematical proofs and mutation tests

The [proofs](docs/reference/PROOFS.adoc) cover V5 page validation, the partition of a complete tree, ordered restore assembly and successful completion under explicit interface contracts. The [Reed–Solomon proof](docs/reference/PARITY-PROOF.adoc) covers the coefficients, multiplication table and byte-wise XOR loop used to generate and recover V5 parity. The [audit proofs](docs/reference/AUDIT-PROOF.adoc) cover receipt eligibility, resumed file checks and reservoir sampling. The [atomic publication proof](docs/reference/PUBLICATION-PROOF.adoc) covers initialization, journal confirmation, concurrent writers and identified retries. The unit tests run under ordinary Cargo. To run the optional proof, use Rust 1.95.0 and the matching [Verus release](https://github.com/verus-lang/verus/releases/tag/release/0.2026.06.07.cd03505). Keep the extracted distribution together and set `VERUS` to its executable. The library has no Verus dependency.

```sh
cargo test --locked --release --lib pack::
cargo test --locked --release --lib assembly::
cargo test --locked --release --lib parity::
cargo test --locked --release --lib parity::codec::erasure_tests:: -- --ignored --nocapture
export VERUS=/path/to/verus
"$VERUS" --crate-type=lib src/length.rs
"$VERUS" --crate-type=lib src/pack/layout.rs
"$VERUS" --crate-type=lib src/assembly.rs
"$VERUS" --crate-type=lib src/parity/weights.rs
"$VERUS" --crate-type=lib src/audit/decision.rs
"$VERUS" --crate-type=lib src/audit/sampling.rs
"$VERUS" --crate-type=lib src/publication.rs
python3 scripts/check-entries.py --mutations
```

The script compiles temporary copies of the production modules and tests. It checks the unmodified code first and injects one fault per copy. A `FAIL` in a mutation row means the corresponding check rejected that edit. The command succeeds only for the expected outcomes, including one adapter fault outside the proof and an equivalent control per module. Compilation failures, timeouts and missing proof tasks abort the experiment.

## License

This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was not distributed with this file, You can obtain one at <https://mozilla.org/MPL/2.0/>.

The [MPL-2.0 license](./LICENSE) covers the original source files, tests, scripts and documentation in this repository. Dependencies retain their own licenses.
