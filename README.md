# steady-backup

[![CI](https://github.com/fabien-joubert/steady-backup/actions/workflows/ci.yml/badge.svg)](https://github.com/fabien-joubert/steady-backup/actions/workflows/ci.yml)

A Rust library for encrypted, self-contained backups on disk or S3-compatible storage. Keep the repository and the original secret. You can restore or append from a fresh machine without a local database.

See [Features](scripts/manual/guide/features.md) for a quick overview of what you can back up, restore and verify. [How it works](scripts/manual/guide/how-it-works.md) follows a file from its first backup to recovery after damage.

CI builds and tests the library on Linux, macOS and Windows. Backup and restore use safe Rust. The disk adapter isolates the operating system calls that require `unsafe`. The [guarantee matrix](GUARANTEES.md#guarantee-matrix) distinguishes unit tests, Verus proofs and assumptions.

**Protocol V4** is the first version we intend to stabilize through human review. It retains [two-way storage compatibility](COMPATIBILITY.md) with library 0.6.0. No migration is required. Review the [Rust API changes](CHANGELOG.md#rust-api-migration) before upgrading. Test your restores and keep an independent copy. V1 and V2 repositories are rejected. See the [guarantees and limits](GUARANTEES.md) and [project scope](WONTDO.md).

## Installation

Rust 1.90 or later and a native C toolchain for libsodium are required. Pin the Git release in your Cargo manifest.

```toml
[dependencies]
steady-backup = { git = "https://github.com/fabien-joubert/steady-backup", tag = "v0.7.1" }
```

Upgrading from 0.7.0? The [grant methods now return a receipt](CHANGELOG.md#071). Check delivery separately from the grant decision.

For a sibling checkout use a path dependency.

```toml
[dependencies]
steady-backup = { path = "../steady-backup" }
```

## Everyday API

Create a private empty directory for the store. Call `Repository::init` once, then `Repository::open` to append or `Repository::open_read_only` to read. A writer also supports all read operations.

```rust,no_run
use steady_backup::{backup::*, *};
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

The crate root exposes the repository handles, local storage, credentials, IDs and snapshot information. Import specialized types from their modules. See the [migration table](CHANGELOG.md#rust-api-migration) for changes to existing applications.

| Module | Purpose |
| --- | --- |
| `backup` | [Diagnose sources](scripts/manual/guide/backup.md), publish trees and named streams, manage retries and compression |
| `browse` | [Look up paths](NAVIGATION.md), page through folders and stream entries |
| `restore` | [Preview](PREVIEW.md), [restore, resume and verify](RESTORE.md) files and trees |
| `diff` | [Compare files, snapshots or histories](DIFF.md) |
| `audit` | [Check integrity](INTEGRITY.md), sample data and issue verification receipts |
| `parity` | [Configure and inspect protection](PARITY.md) and report reconstruction |
| `recovery` | [Salvage files](SALVAGE.md), repair a copy or compact into a fresh store |
| `access` | [Manage keys and reader grants](GUARANTEES.md#authority-and-access) |
| `store` | Storage traits, bounds and optional external anchors |
| `s3` | [S3-compatible storage](scripts/manual/guide/backends.md) with the optional `s3` feature |

Use `repo.restore(id, directory)` for a tree, `repo.restore((id, name), writer)` for a named stream, or `repo.restore(version, writer)` for a version. Use `restore_reported` for integrity events. For one file in a large indexed snapshot, use `repo.browse(id, Default::default())?.restore_file("photos/a.jpg", "recovered.jpg")?`.

## First use

```rust
use steady_backup::{Credentials, Disk, Repository, backup::Stream};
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

For key access generate `access::Owner::generate()?` and save its 32-byte secret securely **before** initialization. Never use password bytes as a raw key. Losing the secret can make every copy unreadable.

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

Use a dedicated prefix with conditional creates, readback and ordered listing. Keep credentials and signed URLs private. See [storage requirements](GUARANTEES.md#durability-and-recovery).

## Offline V4 manual

Open `index.html` in the extracted `steady-backup-v4` CI artifact. It includes the [guide](scripts/manual/guide/introduction.md), [format](FORMAT.md), [reader specification](READER.md), [complexities](ALGORITHMS.md), diagrams, test vectors and the generated API and dependency reference. The manual works offline.

Build with Rust 1.95.0 and Python 3.10 or later. On Windows use `Scripts/python.exe` in the virtual environment.

```sh
python3 -m venv target/manual-env
target/manual-env/bin/python -m pip install --require-hashes -r scripts/manual/requirements.txt
target/manual-env/bin/python scripts/manual/build.py
```

Open `dist/steady-backup-v4/index.html` or extract `dist/steady-backup-v4.zip`. The builder checks local links, section anchors and the standalone diagrams. The [compatibility checks](COMPATIBILITY.md#how-to-check-a-change) exercise both directions against v0.6.0.

- `cargo metadata --locked --all-features` supplies exact dependency versions for all targets. Edit only [the reasons](scripts/manual/dependencies.json) to explain a package. A missing reason leaves the cell empty.
- `cargo doc --locked --all-features --lib --no-deps` supplies the public declarations and documentation. Describe the behavior, guarantees, algorithm and cost (`O(...)`) in Rust doc comments. Methods shared by both stores are documented on their traits. The [generator](scripts/manual/reference.py) adds notes for third-party re-exports. Build once with dependencies available, or set `CARGO_NET_OFFLINE=true` after caching the locked crates.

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

See [the 0.6 test record](QUALIFICATION-0.6.md) for the disposable MinIO test, additional checks, results and remaining field work. The [0.2.0 format 3 measurements](QUALIFICATION-v3.md) are historical.

### Mathematical proofs and mutation tests

The [proofs](PROOFS.md) cover V4 page validation, the partition of a complete tree, ordered restore assembly and successful completion under explicit interface contracts. The [Reed–Solomon proof](PARITY-PROOF.md) covers the coefficients, multiplication table and byte-wise XOR loop used to generate and recover V4 parity. The [audit proofs](AUDIT-PROOF.md) cover receipt eligibility, resumed file checks and reservoir sampling. The [atomic publication proof](PUBLICATION-PROOF.md) covers journal confirmation, concurrent writers and identified retries. The unit tests run under ordinary Cargo. To run the optional proof, use Rust 1.95.0 and the matching [Verus release](https://github.com/verus-lang/verus/releases/tag/release/0.2026.06.07.cd03505). Keep the extracted distribution together and set `VERUS` to its executable. The library has no Verus dependency.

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

The [MPL-2.0 license](./LICENSE) covers the original source files, tests, scripts and documentation in this repository. Dependencies retain their own licenses.
