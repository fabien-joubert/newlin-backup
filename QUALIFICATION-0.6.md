# Qualification of steady-backup 0.6.0

**Experimental, storage format 3.** This record covers local work on macOS 27.3 ARM64 with Rust 1.95.0 and the release profile. The [0.2.0 measurements](QUALIFICATION-v3.md) describe an earlier implementation. [Operating limits](GUARANTEES.md) still apply.

The release-profile suite passed 104 tests without S3 and 113 with S3, including nine documentation examples in each configuration. These counts overlap. The extended runs passed all ten recovery tests and all nineteen parity tests including measurements, the 32,769-entry backup and the signed-request probe. Formatting, Clippy with warnings denied, the S3 documentation build and a separate Rust consumer passed. The consumer wrote a fresh fixture, exercised restoration and appended a backup, then verified restricted access.

## Toolchains and dependencies

The macOS build passed `cargo check --locked --all-targets --features s3` on Rust 1.90.0. With the same toolchain, both library configurations passed cross-target checks for `x86_64-pc-windows-msvc` with the static CRT. Testing native Windows execution, linking, filesystem behavior and the new cross-platform workflows still requires native runners.

The original erasure coding dependency pulled in `lru` 0.7.8, flagged by [RUSTSEC-2026-0253](https://rustsec.org/advisories/RUSTSEC-2026-0253.html). This finding concerned a dependency. The scan did not establish a reachable failure in this library. Replacing the codec removed that dependency and reduced the lockfile from 162 to 154 external package versions. `cargo-audit` 0.23.0 passed with `--deny warnings` using [RustSec revision 3231c62](https://github.com/RustSec/advisory-db/commit/3231c6234257742c4c9db43aa07cf9eaad7f9279). A lockfile scan has limited scope. It cannot provide an independent review of the implementation, the native build or the deployment.

## What was checked

- [Failure injection](tests/workflow.rs) returns `StorageFull` during creation of packs, index pages, publications, parity, catalog pages, bootstrap copies and protection heads. Reopening retains the preceding backup. Retrying the same operation or resuming protection leaves one new backup.
- [Child processes](tests/crash.rs) stop just before and after the same seven types of write. The parent reopens the store before retrying. These tests cover process termination and injected errors. They cannot establish that a device persisted its write cache.
- [Corruption tests](tests/parity.rs) remove, truncate and flip bytes in a group of twenty packs in 48 seeded trials. Each rate exercises both its recovery budget and a loss beyond it. Other cases include a local media error, an oversized pack, missing bootstrap copies, a missing journal tail, an old pin protected later, and access and transport failures.
- [Reference data](tests/fixtures/README.md) includes a Windows 0.2.0 repository and original Reed-Solomon outputs. The test removes a pack from a copy, reconstructs the exact ciphertext, verifies both snapshots and separately extends the intact original fixture while preserving the original reader's limited access. The codec tests check all 20 group sizes and all four active rates using independent reference bytes.
- [Compaction](tests/compact.rs) checks full history, reader grants, standalone versions, stronger retained parity, cancellation, stale writers, exclusion of unreachable objects and selective retention with a new identity. A failed operation can leave a partial target. Keep the original until the replacement passes an independent restore.
- [The restore rehearsal](tests/field.rs) ran against the library's own source tree with temporary credentials. It reopened each copy and compared restored bytes and directory contents. [Run it with your own representative copy](README.md#rehearse-a-restore-on-your-storage) on a private volume.

## Space and request counts

Object payload lengths exclude filesystem allocation, provider versions and billing overhead. Measure the actual cost of your workload. The [parity guide](PARITY.md) explains why incomplete groups are protected immediately.

| Workload | Observation |
| --- | --- |
| First activation at 10% after twenty distinct 1 MiB stream backups | 21,019,609 bytes before protection and 2,164,184 additional bytes including catalog copies, about 10.30% |
| One new pack in an otherwise empty data group | A full additional pack immediately, plus metadata and recovery records |
| Full compaction after twenty individually protected 64 KiB backups, a grant, one standalone version and an abandoned object | 2,791,719 bytes at the source and 1,566,177 bytes at the destination, about 44% smaller. Both locations coexist until the operator retires the old copy. |
| Estimate retained parity after 100 subsequent unprotected publications | 32 object reads using the in-memory meter |
| Open this history from scratch or from the penultimate trusted checkpoint | 126 or 26 object reads respectively |
| Repeat an unchanged protected transfer after twenty backups | 18 destination reads and zero pack bytes from either side |

The separate [S3 protocol test](src/s3_tests.rs) counted 8 signed requests to restore a healthy named stream and 11 when a pack was hidden. The request counts reflect these test cases and include retries and checks specific to each adapter. They do not predict the cost of a provider deployment.

The [meter](tests/workflow.rs) counts object reads, excluding discovery calls. Accepted checkpoints must come from earlier verification and independent storage. Incremental replication assumes the previously accepted data still exists. Schedule a full check of each location to detect later damage.

## Large catalog

The disk test passed with the replacement codec. The complete run through reopening, a final-stream restore and strict verification of 2,000,000 versions and 1,024 blocks took 609.89 seconds, excluding cleanup. Writing and protecting the twenty batches took 439.09 seconds of this total. Median time per 100,000-entry batch was 17.16 seconds. Batch 16 took 114.61 seconds. The [index](src/index.rs) periodically merges runs at multiples of eight, which can add work at these boundaries. No CPU profile was collected and other local builds ran concurrently. Treat the results as single observations. Allow for uneven latency when deciding on application timeouts or cancellation.

## Reproduction

Use a private temporary directory with several GiB available for the long run. The ordinary suite skips the large tests and live-service tests. The larger catalog test uses a single 32,769-entry backup. The two-million-entry test uses twenty 100,000-entry backups on disk with immediate 10% parity. The inputs have distinct names and 1,024 distinct eight-byte payloads. It reopens from an accepted checkpoint, restores the last named stream and strictly verifies all versions and the block count. This measures a large, highly deduplicated catalog. Millions of independent physical files or unique contents are different workloads.

```sh
sh scripts/check.sh
sh scripts/consumer.sh
cargo test --locked --release --test recovery -- --include-ignored --test-threads=2
cargo test --locked --release --test parity -- --include-ignored --test-threads=1 --nocapture
cargo test --locked --release --test scale large_stream_snapshot -- --ignored --exact
cargo test --locked --release --test scale two_million_protected_files -- --ignored --exact --nocapture
cargo test --locked --release --test workflow --test compact -- --nocapture
cargo test --locked --release --features s3 --lib parity_request_costs -- --ignored --nocapture
```

For a disposable S3 service, provide MinIO, Python 3, OpenSSL and curl with SigV4 support. The [script](scripts/check-minio.sh) starts MinIO on loopback with temporary credentials and an isolated bucket. It stops the server and removes its data at exit. Only test builds permit HTTP on loopback.

```sh
MINIO_BIN=/path/to/minio STEADY_TEST_S3_HISTORY=1024 sh scripts/check-minio.sh
```

During the concurrent scale and build tests the local MinIO service refused a write with HTTP 507. This revealed that a failed readback after an unsuccessful PUT could obscure the original error. The adapter now reports `StorageFull` when the service returns 507 and the object is absent. A protocol test also covers 507 after the server stored the exact bytes. Allow enough free space for the service's free-drive threshold and run these tests separately if needed.

The complete rerun passed after the scratch data was released. MinIO revision `07c3a429bfed` ran on loopback. Opening 1,024 single-stream snapshots from scratch used 1,037 signed requests in 474 ms. Using the previously accepted checkpoint one publication behind used 14 in 55 ms. This separate long history used parity off. The protected restore, repair and compaction cases used independent prefixes. These timings exclude the subsequent enumeration and full verification. No remote provider or production TLS endpoint was exercised.

The live test uses fresh prefixes. The client hides one pack during restore and repair without deleting it. The test also checks protected writes, size accounting, compaction, stale writers and paginated discovery. For a provider trial, follow the [isolated bucket instructions](QUALIFICATION-v3.md#optional-live-s3-test). Provider runs retain uploaded objects and can incur charges.

## Before publishing a 0.x build

1. Review the [change log](CHANGELOG.md) and the [format](FORMAT.md). Confirm the package version and the upgrade path. An explicit `configure_parity` record requires all readers to understand the extended catalog.
2. Run the tests on the exact main revision. Check the native Linux, Windows and macOS results and the six cross-platform restore directions. Request the long disk test using the manual CI input when needed.
3. Build from a clean checkout with `cargo package --locked`. Preview the notes with `sh scripts/release-notes.sh target/package/steady-backup-0.6.0.crate`, using the actual package name. Verify the archive contains the license, documentation and fixtures.
4. Only tag a reviewed main revision with a successful CI artifact. The release workflow checks tag, commit, package digest and source revision, uploads to GitHub Packages, downloads and compares the files, then publishes the same crate and checksum with the tested notes. A local workflow check does not exercise publishing permissions.

## Work that still requires field evidence

Keep the package on the 0.x line. Record the deployment, duration, repository growth, request cost, peak memory, incidents and independent restores over successive real backup and retention cycles. Include a large distinct data set and test with the actual permission model, network latency, TLS endpoints and failure modes. Check older retained versions, grants, cancellation and credential recovery from a separate machine. Test actual space exhaustion and power loss only in a dedicated disposable environment. Obtain independent review of the format, key handling, access boundaries, recovery logic, native dependencies and deployment procedure. Maintain a second independent backup throughout.
