# steady-backup

[![CI](https://github.com/fabien-joubert/steady-backup/actions/workflows/ci.yml/badge.svg)](https://github.com/fabien-joubert/steady-backup/actions/workflows/ci.yml)

Rust storage for immutable streams, scoped sharing and one-way backups. The same package works with a private local directory, an S3-compatible endpoint or a caller-provided object store. It has no application, account, provider, scheduler or network requirement for local operation.

**Format 2 is experimental.** V1 is rejected before repository writes. Keep the prior software available for prior data. Start in an empty namespace with newly generated secrets. See [guarantees and evidence](GUARANTEES.md), [the v2 format](FORMAT.md) and [historical measurements](QUALIFICATION-v2.md).

## Why

Independent readers should be able to restore selected versions from offline copies without the publisher or an access server. Shared content should occupy one encrypted block per repository while metadata and access remain specific to a version. The writer uses content-defined boundaries, checks any duplicate against the original plaintext and retains the original encoding. New blocks use adjustable Rust Zstandard compression when beneficial.

A single publisher orders commits. Separate workers can prepare several inputs. A backup can receive the already signed bytes. It never needs a signing key.

## Installation

Use Rust 1.90 or later with a native C toolchain for libsodium. The C Zstandard reference is a test dependency. Add the tagged dependency to your `Cargo.toml`.

```toml
[dependencies]
steady-backup = { git = "https://github.com/fabien-joubert/steady-backup.git", tag = "v0.1.0" }
```

Add `features = ["s3"]` inside the dependency table to enable the S3-compatible backend. Commit your application's `Cargo.lock` to pin the resolved Git revision.

[GitHub Releases](https://github.com/fabien-joubert/steady-backup/releases/tag/v0.1.0) provides the packaged Rust source and `SHA256SUMS`. [GitHub Packages](https://github.com/users/fabien-joubert/packages/container/package/steady-backup) holds the same files as an OCI artifact. Cargo uses the Git tag above. To download the source package with [ORAS](https://oras.land/), run these commands in an empty directory.

```sh
oras pull ghcr.io/fabien-joubert/steady-backup:0.1.0
shasum -a 256 -c SHA256SUMS
```

## First use

This disposable example uses separate private directories for data and the trusted anchor. In an application escrow the owner and reader secrets independently **before the first write**, retain the trusted repository identity and save each accepted snapshot outside the object store. Protect the anchor against loss and rollback.

```rust
use steady_backup::*;
use std::io::{Read, Result};
use std::path::Path;

fn example(path: &Path) -> Result<()> {
    let objects = path.join("objects");
    let trusted = path.join("trusted");
    std::fs::create_dir(&objects)?;
    std::fs::create_dir(&trusted)?;
    let owner = Owner::generate()?;
    let view = owner.view_key()?;
    let key = ReaderKey::generate(owner.identity()?)?;
    let mut writer = RepositoryWriter::create(
        Disk::new(&objects)?, owner, FileAnchor::new(&trusted)
    )?;
    let id = OperationId::generate()?;
    let v = writer.resume(id, std::io::Cursor::new(b"example"), b"sample", Compression::Zstd(1))?;
    let grant = writer.grant_once(OperationId::generate()?, &key.recipient()?, &[v])?;
    grant.delivery?;
    let pin = writer.snapshot();
    drop(writer);

    let reader = Reader::open(Disk::new(&objects)?, key)?;
    let session = reader.read_session(grant.ordinal, ReadOptions::default())?;
    let mut file = session.open_file(v)?;
    let mut out = [0; 3];
    file.read_exact(&mut out)?;
    assert_eq!(&out, b"exa");
    assert_eq!(file.read_at(4, &mut out)?, 3);
    assert_eq!(&out, b"ple");
    file.verify_all()?;

    let repo = Repository::open(Disk::new(&objects)?, view, pin)?;
    let receipt = repo.verify_all(4096, |_| Ok(()))?;
    assert_eq!(receipt.versions(), 1);
    Ok(())
}
# fn main() -> Result<()> {
# let dir = std::env::temp_dir().join(format!("steady-doc-{}", std::process::id()));
# std::fs::create_dir(&dir)?;
# let result = example(&dir);
# std::fs::remove_dir_all(&dir)?;
# result
# }
```

## Choosing a write operation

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

A reader needs its own high-entropy secret, the authenticated repository identity and a copy containing its grants. Grants are numbered from one. Use `require_through` with an independently retained ordinal to detect a missing prefix. Absence of the next grant cannot prove freshness.

`ReadSession` pins one owner snapshot or one reader grant. Its default 64 MiB cache budget covers reusable page and content payloads. Allocator overhead, pinned capabilities, open handles, codec state and in-flight work are additional. Set `cache_bytes` to zero to disable optional caching. Concurrent requests for the same segment in a caching session can share the load. Errors are retried on the next independent request. Sessions are independent and do not write plaintext to disk.

`VirtualFile` supports metadata, length, positional reads, `Read` and `Seek`. Direct reads outside a session retain no content cache. A 4 KiB read can still fetch and authenticate a full chunk. Reuse an explicit session for repeated access. Use `VirtualFile::verify_all` or a complete restore to check the entire file. Implement `Namespace` to expose a read-only tree through `session.filesystem(...)`. The caller supplies scoped directory names and native name policies. The library does not install a driver or mount a system volume.

## Recovery and replication

Reopen the active publisher with `RepositoryWriter::open`, the original owner secret, the original storage location and its exclusive trusted anchor. A pending signed root is reconciled byte for byte before new work. Open a read-only copy with `Repository::open`, the owner's `ViewKey` and an independently trusted `Snapshot`.

| Need | Operation |
| --- | --- |
| Recover a pinned view into an empty destination | Call `recover_with_options(sources, target, owner, head, RecoveryMode::Snapshot)`. Inspect the returned repository and `RecoveryReport`. |
| Require every historical view | Choose `RecoveryMode::FullHistory`. The original `recover_to` remains strict and returns the repository alone. |
| Resume an interrupted recovery | Use `recover_resumable(sources, target, owner, head, mode, &mut state)` from the first attempt. Supply the same external state, destination, owner view key, pin and mode on retry. |
| Advance an existing backup | Use `copy_since` with its last acknowledged pin. Repeating a partially acknowledged transfer is safe. Verify the destination before acceptance. |

Supply read-only sources from the same history. `RecoveryMode::default()` selects `Snapshot`. Both modes require the entire signed journal, the pinned indexes and all recorded packs. The report contains a fresh destination `receipt` and ascending inclusive ranges in `unavailable_views` for older views missing superseded search indexes.

Give each resumable recovery its own private, exclusive `AnchorStore`. For example, pass a separate, existing directory to `FileAnchor::new`. Never supply the publisher's anchor. Retain the record through success. A partial target without its matching record and marker requires a fresh destination. Recovery never promotes the copy to a writer.

Use `rebuild_indexes` on the active publisher to reconstruct derived checkpoints from intact journal deltas. After key compromise or loss of the trusted publishing state, use `reimport` to copy verified versions into a new repository. Re-establish permissions explicitly.

Keep independent copies. A stream can return an authenticated prefix before a later error. Discard incomplete output. `restore_file` is an explicit plaintext export to a new destination. A crash can leave private staging data.

## Verifying a copy

Run `Repository::verify_all(limit, callback)` for completed version counts or `verify_with_progress(limit, callback)` for `VerificationProgress`. Use a positive limit. The detailed callback starts before the first history read and reports `History`, `Indexes`, `Versions` and `RemainingBlocks`. Counters describe completed work in different units. `stored_bytes` counts complete encrypted packs, including manifests. It excludes separate index pages and publications and can differ from network traffic. A percentage based on version count alone can reach 100% while blocks still need checking.

Return an error from the callback to cancel. Only a successful return yields a `VerificationReceipt`. Verify each required location independently. Neither verifier uses an existing read session.

## Storage and minimalism

`ReadStore` provides bounded reads and a trusted location identity. `WriteStore` adds exclusive durable creation and namespace checks. `AnchorStore` must hold an exclusive lease until drop and persist whole records atomically. A caller that duplicates or rewinds the authority violates the security model.

Enable the optional `s3` feature and supply HTTPS endpoint, bucket, region, prefix, URL style and a credential callback. Support conditional creates, readback, listing on creation and exact-version reads. Use a dedicated namespace protected against replacement and deletion, including by lifecycle rules. A conditional probe leaves a small immutable canary. Never log signed URLs. Credentials are independent of repository keys.

No provider policy, app-specific metadata, background service, filesystem crawler, garbage collection, destructive repair, bidirectional sync or automatic old-format conversion is included. This keeps placement, retention, recovery policy and acceptance decisions in the caller.

## Reproduce

Use an isolated Cargo target directory. All inputs are synthetic. The optional prior test requires the trusted v1 roundtrip executable. Large tests need several GiB of temporary space.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
sh scripts/check.sh
sh scripts/consumer.sh
cargo test --locked --release --test recovery -- --include-ignored --test-threads=2
cargo test --locked --release --test scale read_latency -- --ignored --nocapture
cargo test --locked --release --test scale levels -- --ignored --nocapture
cargo test --locked --release --test scale million -- --ignored --nocapture
STEADY_MILLION_UNIQUE=1 cargo test --locked --release --test scale distinct -- --ignored --nocapture
STEADY_V1_BINARY=/path/to/trusted/roundtrip cargo test --locked --release --test disk real_prior_binary -- --ignored
```

The qualification records predate the standalone repository. Their original revision identifiers and measurements are preserved for provenance.

## License

This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.

The [MPL-2.0 license](LICENSE) covers the original source files, tests, examples, scripts and documentation in this repository. Dependencies retain their own licenses.
