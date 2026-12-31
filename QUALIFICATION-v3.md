# Steady Backup format 3 test record for 0.2.0

See the [0.6 test record](QUALIFICATION-0.6.md) for newer measurements, recovery scenarios and known gaps.

These results cover the 0.2.0 working tree with synthetic inputs. Format 3 remains experimental. See the [API guide](README.md), [format specification](FORMAT.md) and [operating limits](GUARANTEES.md).

## Parity measurements

These are local measurements of the experimental parity extension on macOS ARM64, Rust 1.95.0, release profile. The older cross-platform and live-service results below predate this extension. They do not qualify parity on Linux, Windows or a live object service.

The standard release suite passed 79 tests without S3 and 87 with the local S3 simulator, including the README examples. The extended runs passed all 14 parity integration tests (including both measurements), the separate S3 request probe, all 10 recovery cases and the 32,769-entry catalog test. Formatting, Clippy with warnings denied, the separate Rust consumer, the documentation build and the three examples in [the parity guide](PARITY.md) also passed.

The [synthetic benchmark](tests/parity.rs) first created unprotected backups. Each rate started with a separate copy of the same original object map. Each row below shows a **first activation at 10%**. The increase divides the sum of new payload lengths by the sum of all payload lengths already stored. This includes preexisting unreferenced objects in the denominator. The API's `overhead_percent()` uses only the referenced, protected inputs as its denominator.

| Separate stream backups | Original bytes | Parity bytes | Active catalog and rescue bytes | Increase | Generation | Logical and physical check |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| One 16-byte input | 1,754 | 924 | 5,550 | 369.10% | 0.19 ms | 0.19 ms |
| 100 distinct 256-byte inputs | 307,015 | 77,350 | 255,645 | 108.46% | 7.47 ms | 8.50 ms |
| 20 copies of 64 KiB of repeated data | 34,188 | 9,496 | 42,265 | 151.40% | 1.34 ms | 4.56 ms |
| 20 distinct 1 MiB inputs | 21,019,609 | 2,111,204 | 52,980 | 10.30% | 41.98 ms | 216.29 ms |
| Two distinct 15 MiB inputs | 31,468,428 | 15,733,382 | 7,885 | 50.02% | 61.43 ms | 203.77 ms |

With the twenty 1 MiB inputs, the 5%, 10%, 15% and 20% settings increased the payload by 5.27%, 10.30%, 15.32% and 20.34%. With just two large packs, the first parity is about half the stored pack volume. One isolated pack needs its full size again. Every new protected backup closes its own incomplete groups. Compression and deduplication can leave very few stored bytes over which to spread the five copies of the encrypted catalog, signed protection directory and signed genesis.

The complete in-memory benchmark, including Cargo, source and destination maps and all checks, reached a maximum resident set size of 304,152,576 bytes under `/usr/bin/time -l`. This is a process measurement, not a per-group memory requirement. Each time above is a single observation. Chunk boundaries, compression, host caches and other processes affect the result.

The disk probe used twenty 1 MiB streams followed by one new 1 MiB stream. Allocated lengths use the sum of each regular object's Unix block count times 512. The measurements exclude directory metadata. Initial protection consumed **10.39%** more allocated bytes. The subsequent increase retained older directory and catalog objects. The final single addition received its own parity immediately.

| Operation | Total object lengths | Total allocated bytes | Time |
| --- | ---: | ---: | ---: |
| Original | 21,019,609 | 21,409,792 | — |
| Activate 10% | 23,183,793 | 23,633,920 | 349 ms |
| Raise to 20% | 25,347,422 | 25,837,568 | 295 ms |
| Append one backup at 20% | 27,452,264 | 28,004,352 | 277 ms |
| Check the resulting repository | 27,452,264 | 28,004,352 | 396 ms |

The [S3 protocol double](src/s3_tests.rs) counted signing callbacks for a separate, tiny two-stream history. Initialization used 11 requests, the first unprotected backup 19, first protection at 10% 92, an incremental protected backup 124, strengthening at the same pin 54, and an integrity check 60. Restoring the second named stream used eight requests while healthy and thirteen when the server hid its pack. These figures measure this test adapter and workload. They are not a provider pricing estimate.

Reproduce the measurements on disposable inputs with the following commands.

```sh
cargo test --locked --release --test parity -- --include-ignored --nocapture --test-threads=1
cargo test --locked --release --features s3 --lib parity_request_costs -- --ignored --nocapture
```

The parity tests cover lengths through 16 MiB, all group sizes and rates, late corruption in a 9 MiB stream, whole-pack losses inside and beyond the recovery budget, metadata and bootstrap loss, scoped access, conflicting pins and recovery into a second store. The fault test interrupts before and after each of 17 protection creates and retries from the saved token or the identical operation. The fresh-process fixture now requests protection before the interrupted commit and checks that replay completes it without creating a fourth backup.

## What survives a restart

The [process test](src/qualification.rs) runs five child processes for each combination. The object namespace contains the full repository. The test removes the input tree after the first process exits. Only the test credentials and address are needed to open it.

1. Initialize an empty repository. Back up a directory containing a file, an empty file and an empty subdirectory. Save the same bytes and a zero-length stream in a second snapshot. Verify that only one data block is stored.
2. Terminate another writer immediately before creating a signed publication. Leave its staged data in place.
3. Discover exactly two snapshots, restore both and compare bytes, names and application metadata. Back up the restored tree with an operation ID and terminate immediately after durable creation of its signed root, before the writer returns.
4. Reopen, discover three snapshots and restore the third. Retry with the same operation ID and input. Check that the ID and publication position remain unchanged. The operation ID is used only for the retry.
5. Open read-only, check the latest snapshot and verify all three backups and their shared block.

| Backend | Password | Generated key | Environment |
| --- | --- | --- | --- |
| Local directory | Pass | Pass | macOS ARM64 and emulated Linux x86-64 |
| S3 HTTP simulator with pagination | Pass | Pass | macOS ARM64 and emulated Linux x86-64 |
| MinIO S3 service | Pass | Pass | Independent local server on macOS ARM64 |

The [portability test](tests/portability/exchange.rs) also passed in both directions between macOS and Linux. It exchanged only the object directory and disposable owner and reader credentials. The receiving system restored both snapshot types, added a third, reopened the repository and checked the restricted reader's view. The test uses a generated key and a 5,000,123-byte payload.

## Faults and integrity

| Test | Required outcome |
| --- | --- |
| [Previous formats and incomplete namespaces](tests/disk.rs) | V1 and V2 genesis fixtures, unknown records and orphan publications are refused without modifying the input. A separate consumer of the packaged crate also tried both unlock methods against the complete V2 fixture from revision `36ef1ea`. All 20 files retained their original hashes. |
| [Process interruption](tests/crash.rs) | Interrupt before and after pack, catalog and root creation. Observe the prior snapshot before any retry. Only a published snapshot is visible and an identified retry produces one result. |
| [Linux publication](src/disk.rs) | A child exits between the former hard link and unlink steps. The resulting two-link inode fails the reader check. Exclusive rename leaves a single readable name and refuses a conflicting destination. |
| [Discovery, publication and restoration](src/s3_tests.rs) | Denied access, truncated pages, token cycles, missing entries, lost acknowledgements and uncertain readback are distinguished. A partial recovery cannot be initialized over or resumed without its matching record. |
| [Atomic backups and verification](tests/snapshots.rs) | A failed last producer, duplicate names, incorrect lengths or digests and conflicting operation parameters cannot publish a partial snapshot. A damaged catalog or pack and cancellation during catalog traversal prevent a verification receipt. |
| [Tree snapshots and grants](tests/disk.rs) | Deletions, renames, empty directories, timestamps and file edits are reflected in the selected snapshot. Unsupported input aborts. Existing destinations are protected. A reader sees only granted entries even when other entries use the same content. |
| [Large stream catalog](tests/scale.rs) | One snapshot crosses the 32,768-row index flush boundary. Reopen, compare all 32,769 names in order, restore the last stream and verify exactly 1,024 distinct blocks. |
| [Recovery](tests/recovery.rs) | Resume an interrupted reconstruction after each object class. A missing superseded index can be reported in snapshot mode. Full-history mode requires it. Missing essential data fails both modes. Source errors omit transport details. |

## Reproduction

Use the locked dependencies and an isolated Cargo target directory. The standard test matrix excludes the live S3 service, an optional V1 executable and the large scale experiments. Run the two extra recovery cases separately with the rest of that test suite.

```sh
export CARGO_TARGET_DIR="$(mktemp -d)"
sh scripts/check.sh
cargo test --locked --release --test recovery -- --include-ignored --test-threads=2
cargo test --locked --release --test scale large_stream_snapshot -- --ignored
sh scripts/consumer.sh
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --features s3
```

- macOS 27.3 ARM64, Rust 1.95.0. Formatting and Clippy with warnings denied passed. Release tests passed with 64 cases in the default configuration and 71 with S3, including documentation tests. All 10 recovery cases and the opt-in large stream catalog passed. The separate consumer, documentation build and source package verification passed.
- Linux x86-64, Debian 13 under QEMU, Rust 1.99.0. All 72 standard cases with S3 and all 10 recovery cases passed. The release test build used `--config profile.release.package.steady-backup.opt-level=0` for this crate to reduce compilation time under emulation. Dependencies used the release profile.
- Windows x64 MSVC. Cross-target library checks passed with and without S3 using the rebuilt standard library and static CRT. Native linking, execution, ACL behavior and the Windows interchange jobs still require native CI.

## Optional live S3 test

Use an isolated, disposable bucket. Each run creates fresh `steady-v3-test-*` prefixes and retains uploaded objects, including conditional-write probes. Account for requests and storage when running this against a metered service. Provide credentials through the test environment. Keep them out of source control and logs.

| Environment variables | Meaning |
| --- | --- |
| `STEADY_TEST_S3_ENDPOINT`, `STEADY_TEST_S3_BUCKET`, `STEADY_TEST_S3_REGION` | Path-style S3 endpoint and dedicated bucket. Only the test build permits HTTP on 127.0.0.1. |
| `STEADY_TEST_S3_KEY`, `STEADY_TEST_S3_SECRET`, optional `STEADY_TEST_S3_TOKEN` | Test account with list, read and conditional create access. |
| Optional `STEADY_TEST_S3_DENIED_KEY`, `STEADY_TEST_S3_DENIED_SECRET`, `STEADY_TEST_S3_DENIED_TOKEN` | Supply a second account with list access and no object read permission. The token is optional for long-lived test credentials. |
| Optional `STEADY_TEST_S3_HISTORY` | Positive snapshot count for an additional stale-writer, discovery cost and verification test. |

```sh
STEADY_TEST_S3_HISTORY=1024 cargo test --locked --release --features s3 --lib \
  s3::tests::live_s3 -- --ignored --exact --nocapture
```

The local service was built from MinIO revision `07c3a429bfed` and bound to loopback. A temporary list-only session successfully enumerated the journal and received a permission error when retrieving its first object. A stale writer could not overwrite a newer publication.

| Single-stream snapshots | Signed requests during open | Elapsed on loopback |
| ---: | ---: | ---: |
| 128 | 132 | 74 ms |
| 1,024 | 1,029 | 553 ms |

These are individual measurements of `Repository::open` with a generated key. They exclude subsequent snapshot enumeration and full verification. The longer run read the genesis to unlock, listed two pages, read the 1,025 journal publications including genesis and checked for an unlisted successor. The request count grows with the journal, including any rights and maintenance publications. Remote latency can dominate this work.

## Remaining limits

Opening checks every signed publication. A fresh client cannot distinguish a valid older copy from the latest state if the entire suffix is hidden. Storage retention and independent copies remain deployment decisions. No hardware power failure, remote S3 provider, production TLS endpoint, native Windows execution, million-entry V3 workload or independent security audit was covered here. The [V2 measurements](QUALIFICATION-v2.md) describe a different format.
