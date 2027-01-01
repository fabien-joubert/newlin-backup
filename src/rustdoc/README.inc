<!-- Generated from README.adoc by scripts/manual/asciidoc.mjs -->
# Newlin

Newlin is a **Rust backup library** that lets your application save, compare and restore versions of files and folders.

**Git-like history for encrypted backups, built into your Rust app.**

- **Linux, macOS and Windows.** We [test restores across platforms](https://fabien-joubert.github.io/newlin-backup/index.html#what-has-been-tested) by having each system restore backups made on the other two.
- **Local or remote storage.** Use the same backup and restore API for a [local drive](https://fabien-joubert.github.io/newlin-backup/backends.html#local-disk) or an [S3-compatible service](https://fabien-joubert.github.io/newlin-backup/backends.html#s3-compatible-storage).
- **Runs inside your app.** Call the [Rust API](https://fabien-joubert.github.io/newlin-backup/backup.html) directly. Local backups need no separate server or database.
- **Deduplication by default.** Newlin [reuses unchanged blocks](https://fabien-joubert.github.io/newlin-backup/how-it-works.html#saving-a-second-version) even within large files. It [rereads the source](https://fabien-joubert.github.io/newlin-backup/performance-and-storage.html) on each backup.
- **Encryption and access control.** [Authenticated encryption](https://fabien-joubert.github.io/newlin-backup/how-it-works.html#who-can-read-the-book) protects file contents and paths by default. You can [share selected snapshots](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html#authority-and-access) without revealing the owner key.
- **Verifiable restores.** [Check a file or the entire repository](https://fabien-joubert.github.io/newlin-backup/integrity.html) for damage, then [compare a restored folder](https://fabien-joubert.github.io/newlin-backup/restore.html#check-the-restored-folder) with its snapshot. Our [mathematical proofs](https://fabien-joubert.github.io/newlin-backup/proofs.html) explain when a restore reproduces every byte.
- **Free and open source.** Newlin is available under the [Mozilla Public License 2.0](https://github.com/fabien-joubert/newlin-backup/blob/main/LICENSE).

**[Add Newlin to your Rust app →](#installation)**

**Continuity by design.** With the repository and its owner key, your app can restore files and keep making backups on a new machine, even if the original computer is gone. [See the philosophy behind Newlin →](https://fabien-joubert.github.io/newlin-backup/faq.html#why-is-it-called-newlin)

[Read the manual](https://fabien-joubert.github.io/newlin-backup/) · [Download the offline ZIP](https://fabien-joubert.github.io/newlin-backup/newlin-backup-v5.zip) · [Rust API](https://fabien-joubert.github.io/newlin-backup/api.html)

See [Features](https://fabien-joubert.github.io/newlin-backup/features.html) for a quick overview of what you can back up, restore and verify. [Inside a V5 repository](https://fabien-joubert.github.io/newlin-backup/repository-layout.html) shows where snapshots, keys and file contents live. [How it works](https://fabien-joubert.github.io/newlin-backup/how-it-works.html) follows a file from its first backup to recovery after damage.

[![CI](https://github.com/fabien-joubert/newlin-backup/actions/workflows/ci.yml/badge.svg)](https://github.com/fabien-joubert/newlin-backup/actions/workflows/ci.yml)

Backup and restore use safe Rust. The disk adapter isolates the operating system calls that require `unsafe`. The [guarantee matrix](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html#guarantee-matrix) distinguishes unit tests, Verus proofs and assumptions.

**Protocol V5** uses a unique owner key per repository. Review the [caller responsibilities](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html#caller-responsibilities), test a restore and keep an independent copy. See the [limits](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html) and [what Newlin won’t do](https://fabien-joubert.github.io/newlin-backup/wontdo.html).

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
| `backup` | [Diagnose sources](https://fabien-joubert.github.io/newlin-backup/backup.html), publish trees and named streams, manage retries and compression |
| `browse` | [Look up paths](https://fabien-joubert.github.io/newlin-backup/navigation.html), page through folders and stream entries |
| `restore` | [Preview](https://fabien-joubert.github.io/newlin-backup/preview.html), [restore, resume and verify](https://fabien-joubert.github.io/newlin-backup/restore-details.html) files and trees |
| `diff` | [Compare files, snapshots or histories](https://fabien-joubert.github.io/newlin-backup/diff.html) |
| `audit` | [Check integrity](https://fabien-joubert.github.io/newlin-backup/integrity.html), sample data and issue verification receipts |
| `parity` | [Configure and inspect protection](https://fabien-joubert.github.io/newlin-backup/parity.html) and report reconstruction |
| `recovery` | [Salvage files](https://fabien-joubert.github.io/newlin-backup/salvage.html), repair a copy or compact into a fresh store |
| `access` | [Manage keys and reader grants](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html#authority-and-access) |
| `store` | Storage traits, bounds and optional external anchors |
| `s3` | [S3-compatible storage](https://fabien-joubert.github.io/newlin-backup/backends.html) with the optional `s3` feature |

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

**After an interrupted `init`**, try `open` with the saved key. If it succeeds, use that repository. Only retry `init` in a confirmed empty directory or S3 prefix. Preserve any partial destination for inspection. A failed read cannot establish emptiness. See [initialization and recovery](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html#initialization-and-recovery).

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

Use a dedicated prefix with conditional creates, readback and ordered listing. Keep credentials and signed URLs private. See [storage requirements](https://fabien-joubert.github.io/newlin-backup/guarantees-details.html#durability-and-recovery).

## Offline V5 manual

Open `index.html` in the extracted `newlin-backup-v5` CI artifact. It includes the [guide](https://fabien-joubert.github.io/newlin-backup/index.html), [storage guide](https://fabien-joubert.github.io/newlin-backup/format.html), [reader walkthrough](https://fabien-joubert.github.io/newlin-backup/reader.html), [complexities](https://fabien-joubert.github.io/newlin-backup/algorithms.html), diagrams, test vectors and the generated API and dependency reference. The manual works offline.

The [V5 repository specification](https://fabien-joubert.github.io/newlin-backup/spec-v5.html) is a self-contained candidate for external review. The site and offline manual include its field register, procedures and frozen repositories.
To render this file alone, run `asciidoctor -S safe -o v5.html spec/v5/spec.adoc` with Asciidoctor on your PATH. This needs neither Python nor the rest of the repository.

Build the complete manual with Rust 1.95.0 and Node.js 22.12 or later with npm. Neither is needed to read the finished manual.

```sh
npm ci --prefix scripts/manual --ignore-scripts
node scripts/manual/build.mjs
```

Open `dist/newlin-backup-v5/index.html` or extract `dist/newlin-backup-v5.zip`. The builder checks local links, section anchors and the standalone diagrams.

The [documentation sources](https://github.com/fabien-joubert/newlin-backup/blob/main/docs/README.adoc) serve both editions. Add `--pages` to the build command to stage the public site in `dist/pages/`, including the ZIP. GitHub Actions deploys that edition after the manual checks pass on a push to `main`.

- `cargo metadata --locked --all-features` supplies exact dependency versions for all targets. Edit only [the reasons](https://github.com/fabien-joubert/newlin-backup/blob/main/docs/dependencies.json) to explain a package. A missing reason leaves the cell empty.
- `cargo doc --locked --all-features --lib --no-deps` supplies the public declarations and documentation. Describe the behavior, guarantees, algorithm and cost (`O(...)`) in Rust doc comments. Methods shared by both stores are documented on their traits. The [generator](https://github.com/fabien-joubert/newlin-backup/blob/main/scripts/manual/reference.mjs) adds notes for third-party re-exports. Build once with dependencies available, or set `CARGO_NET_OFFLINE=true` after caching the locked crates.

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

The [proofs](https://fabien-joubert.github.io/newlin-backup/proofs.html) cover V5 page validation, the partition of a complete tree, ordered restore assembly and successful completion under explicit interface contracts. The [Reed–Solomon proof](https://fabien-joubert.github.io/newlin-backup/parity-proof.html) covers the coefficients, multiplication table and byte-wise XOR loop used to generate and recover V5 parity. The [audit proofs](https://fabien-joubert.github.io/newlin-backup/audit-proof.html) cover receipt eligibility, resumed file checks and reservoir sampling. The [atomic publication proof](https://fabien-joubert.github.io/newlin-backup/publication-proof.html) covers initialization, journal confirmation, concurrent writers and identified retries. The unit tests run under ordinary Cargo. To run the optional proof, use Rust 1.95.0 and the matching [Verus release](https://github.com/verus-lang/verus/releases/tag/release/0.2026.06.07.cd03505). Keep the extracted distribution together and set `VERUS` to its executable. The library has no Verus dependency.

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

The [MPL-2.0 license](https://github.com/fabien-joubert/newlin-backup/blob/main/LICENSE) covers the original source files, tests, scripts and documentation in this repository. Dependencies retain their own licenses.
