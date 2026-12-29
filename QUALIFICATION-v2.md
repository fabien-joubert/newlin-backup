# Steady Backup v2 qualification after the recovery and read changes

## Scope and reproducibility

The code under review is `0c59a74ab6815bf71c59c50bce77d91c1f14af60` in `crates/backup`. The comparison point is `d18a175c37f036357104325218aeca0a87b641ba`. Its library and scale test match the [previously measured code](GUARANTEES.md#qualification-record). The measurements use synthetic data, Rust 1.95.0 release builds, macOS 27.3 ARM64 and an Apple M1 Pro with 16 GiB RAM. See the [reproduction commands](README.md#reproduce). Use a separate Cargo target directory for each source tree.

| Artifact | SHA-256 |
| --- | --- |
| Cargo.lock, both revisions | `104e599e8362e45bff5c1581b1a872382bb15b6a310612d2601891813064c39e` |
| Baseline scale executable | `0595d47bde3e619c743eb2d6cfacbe00f9f8227a18ac497bf28a00596c78d99e` |
| New scale executable | `ea3f635bfbf6d2f6e7dcd5d569709bec2febb9aca4146ee2bc9a8e0d9eaf1b81` |
| Baseline v2 roundtrip executable | `83b7c13020f5d2685cbbd0330b4d8a9a57b100a405ecbadc413668673ca6e72b` |
| New v2 roundtrip executable | `83fd8ef08c6075597da22157ff684950cb4a10a4164bf50b8946586171e99102` |
| Supplemental fault, access and read probes | `5e2c1fb4f2ab77e371ef35d712b78aa72a907684d27143513c45e04d523eb1f3` |
| Supplemental progress probe | `62ecc8967ec44ad7ad8122b0a6862dbbd3551b6c63e6d6873818d67482d31def` |
| Supplemental disk restart probe | `ae16652b816ec126eae1d0eadce444be416dc351dce19f120f14e441eb85ba19` |
| Supplemental large-index probe | `9031cbbe26bb5770094b06cd0da98f6da35a6202beca118eede501f9f8912bfe` |

## What changed

The two read paths share manifest decoding, reference bounds and segment authentication. Publication and replay share immutable object checks and operation handling. A single journal walk feeds the four indexes during rebuild. Ordered work queues bound the number of active tasks. Duplicate blocks are checked byte for byte before compression is considered for new data.

The implementation grew from 4,793 to 5,342 lines across the library, a net increase of 549 lines (11.5%). This count includes comments and blanks in `src/*.rs` up to the first top-level test section and excludes `s3_tests.rs`. Most of the increase is in recovery, verification and access control. The new state and progress APIs add behavior even as the shared paths remove duplicate logic. The repository encoding, existing calls, dependency graph and test sources are unchanged. The optional [recovery ticket and marker](FORMAT.md#optional-recovery-state) are separate from signed v2 history.

## Correctness checks

- The release suites passed with 44 tests in the base configuration and 47 with S3, including the documentation example. Seven opt-in cases in each configuration were outside these counts. Formatting, Clippy with warnings denied in both configurations, documentation generation and the separate consumer passed.
- The opt-in recovery cases passed, including repeated publication faults and a source mutation during the second pass. The real v1 roundtrip executable from the [prior qualification](GUARANTEES.md#qualification-record) produced a disposable repository. Refusal left its files intact.
- Both v2 roundtrip executables wrote their own fixture. The opposite executable restored it and verified both versions. Each restricted reader checked a positional read, restored the granted stream and failed to read the private version.
- Windows x64 MSVC library checks passed with and without S3 using the rebuilt standard library and static CRT settings. Native Windows linking, execution and transfer of fixtures between operating systems remain unqualified.

### Additional checks outside the repository

The supplemental probes ran in disposable directories. They are separate from the unchanged automated suites.

| Scenario | Observed result |
| --- | --- |
| Lose an obsolete search page, rebuild and restore eight versions | The requested view verified. Snapshot recovery reported only sequence 9 as unavailable. Strict recovery failed. Removing a data pack also stopped snapshot recovery. |
| Lose acknowledgements after a marker, pack, index page, grant or genesis | The original job resumed. A retry with `recover_to`, a missing or corrupted ticket, a different mode or location and a conflicting existing pack were refused. |
| Exit a process immediately after each of those five durable creates on disk | A new process using the same private recovery directory completed each job, verified the pinned snapshot and restored the granted bytes with a separate reader key. |
| Lose a pack acknowledgement on a loopback S3 protocol double at `3cdfce4` | Retries using `recover_to` or lacking the external state failed. The claimed recovery completed with one pack upload in total. |
| First delivery fails, three decisions for one reader span more than 128 publications | A second reader received its own grant. After revocation and reopening, all three committed grants became available in order. Retrying the committed decision and submitting invalid requests added no objects. |
| Cancel before the first object read and during a 66 MiB file | Neither cancellation yielded a receipt. A new complete verification reported all four phases in order, monotonic counters and 69,206,016 logical bytes. The original callback reported the final version once. |

## Storage calls

A counting in-memory adapter recorded full object and range requests. The verification workload was a single raw batch of 100,000 distinct 1 KiB files, six metadata bytes each, with eight packs and 159,053,560 stored bytes. The table counts calls made during verification only. The batch limit was 4,096.

| Measure | Baseline | New |
| --- | ---: | ---: |
| Full reads | 935 | 936 |
| Range reads | 51,700 | 0 |
| Bytes returned | 323,663,222 | 288,965,372 |
| Reads before the first callback | 52,416 | 0 |

The first positive journal count arrived after 12 calls. The new callback reports several phases. The original callback counts completed versions only. Total read calls fell by 98.2% in this run. Pack ordering changes with random IDs. Actual remote traffic depends on the adapter, retries and object layout.

A separate probe stored 100,000 versions of one 1 KiB block with 1 KiB of distinct metadata per version. Verification required seven range reads across eight packs. The verifier retains four packs and promotes a repeatedly missed pack on the eighth consecutive miss for that pack. This keeps individual scattered reads small while avoiding repeated requests for a heavily shared block.

Reading a single 1 MiB raw block in 256 consecutive 4 KiB requests after opening the file cost 256 range calls and 268,450,560 bytes both directly and with a zero-budget session. The default session used one range call and 1,048,635 bytes. Sixteen simultaneous callers opening and reading the same file in one cold session shared one index read and two ranges for the manifest and block. A subsequent full check still detected a removed pack.

## Local read latency

The scale test reads 1 KiB files from a set of 1,024 versions. Positional reads use a 32 MiB raw file with direct access or a preloaded session. Verified restores use a sink. The four-stream case runs four independent single-worker restores. Times are in milliseconds.

| Operation | Samples | Previous median | New median | New p95 |
| --- | ---: | ---: | ---: | ---: |
| Owner, warm 1 KiB | 2,000 | 0.00108 | 0.00096 | 0.00100 |
| Reader, warm 1 KiB | 2,000 | 0.00092 | 0.00067 | 0.00075 |
| Reader, new session 1 KiB | 100 | 1.30904 | 1.31933 | 1.32937 |
| Direct random 4 KiB | 200 | 6.70433 | 4.66033 | 8.33075 |
| Warm random 4 KiB | 200 | 0.00125 | 0.00113 | 0.00137 |
| Verified 32 MiB, one worker | 20 | 156.91479 | 156.60592 | 158.37013 |
| Verified 32 MiB, four workers | 20 | 58.92746 | 58.52017 | 58.95438 |
| Four simultaneous streams, 128 MiB total | 10 | 167.44692 | 167.27596 | 188.42071 |

The four-worker median corresponds to 547 MiB/s. The four streams reached 765 MiB/s in aggregate. The four-stream p95 was higher than the earlier 175.87833 ms. The direct 4 KiB timings are sensitive to chunk boundaries. Only the explicit session avoids repeated full-block authentication on a cache hit.

## Compression

The in-memory level probe used the same synthetic 32 MiB pattern and chunking key for all cases in this run. Every restore matched the original bytes. Both worker counts produced identical stored lengths at each setting.

| Mode | Write ms, one worker | Write ms, four workers | Stored bytes |
| --- | ---: | ---: | ---: |
| Raw | 246.837 | 195.598 | 33,563,460 |
| Zstd −3 | 258.629 | 200.674 | 31,222,760 |
| Zstd 1 | 266.026 | 201.822 | 29,565,393 |
| Zstd 3 | 270.196 | 184.644 | 15,981,230 |
| Zstd 9 | 516.720 | 307.070 | 11,794,789 |

## Catalog size and verification

The disk benchmark adds batches to reach 1,000, 10,000, 100,000 and optionally 1,000,000 logical files. Each version has 1,024 bytes of raw content and distinct name metadata. The last batch adds 90,000 or 900,000 files. After closing the publisher, the test times reopening it with its retained test anchor and checking the whole catalog. Stored object sizes exclude filesystem allocation and external state.

| Workload | Last write s | Last reopen and verify s | Total test s | Stored bytes | Peak RSS bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100,000 distinct, baseline | 6.927 | 5.071 | 13.31 | 160,254,978 | 276,611,072 |
| 100,000 distinct, new | 6.703 | 1.382 | 9.24 | 160,254,978 | 279,085,056 |
| 1,000,000 with 1,024 distinct blocks, baseline | 101.810 | 10.892 | 119.65 | 520,543,081 | Unrecorded |
| 1,000,000 with 1,024 distinct blocks, new | 104.616 | 11.038 | 125.54 | 520,543,081 | 529,186,816 |
| 1,000,000 distinct, baseline | 118.168 | 69.823 | 202.03 | 1,890,573,865 | Unrecorded |
| 1,000,000 distinct, new | 117.720 | 15.580 | 143.63 | 1,890,573,865 | 1,298,317,312 |

Reopening and verifying one million distinct files took 77.7% less time. The entire test took 28.9% less time. The repeated-content case took 1.3% longer to reopen and verify. An intermediate implementation at `3cdfce4` took 44.366 seconds for that check. Keeping frequently accessed ciphertext packs resident brought it back to 11.038 seconds.

The 100,000-file process RSS rose 0.9% in the final run. An earlier intermediate run reached 309,264,384 bytes, 11.8% above baseline. The million-file distinct run peaked at 1.21 GiB. The process figures come from the macOS child resource usage high-water mark with a fresh parent per trial. They are unsuitable as cache budgets.

### Beyond the in-memory block table

A supplementary disk run stored 1,050,000 distinct eight-byte integers with six bytes of metadata each in one raw batch. After closing the writer, a read-only owner reopened the pin and completed verification in 10.193 seconds. The `RemainingBlocks` phase began at 1,048,576 checked blocks. The receipt reported all 1,050,000 versions and blocks, including the remaining 1,424, with 8,400,000 logical bytes and 18 packs. The process peaked at 716,996,608 resident bytes. This check exercised the first page-backed lookups. Its small tail does not predict sustained throughput above that threshold.

## Limits

All disk trials used local storage with the operating system cache enabled. Keys, pack order, chunk boundaries and host load can change between runs. The tests count logical versions inside batches. The number of filesystem objects differs. Peak RSS covers the whole process, including writes, buffers and allocator overhead. These timings are observations on one machine.

No live S3 provider, hardware power interruption, native Windows execution, minimum compiler run or independent security audit was included. No physical 1 TB, 100 TB or 100-million-file trial ran. The capacity tests cover arithmetic only. Measure a large sustained page-backed workload, long histories and actual provider request costs before setting production targets.
