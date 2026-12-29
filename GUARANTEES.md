# Steady Backup v2 guarantees and limits

**Experimental format.** This is an implementation contract and local test record. It has had no independent security review or production durability qualification. See the [API guide](README.md), [wire format](FORMAT.md), [latest qualification results](QUALIFICATION-v2.md) and [historical v1 record](GUARANTEES-v1.md).

## What has to be trusted?

The storage service may return arbitrary object bytes, omit data or replay old objects. The library authenticates data against independently trusted keys and pins. An attacker controlling every copy can prevent restoration. A successful readback cannot establish future retention, geographical placement, physical independence or the absence of other copies.

| Boundary | Caller obligation | Failure or residual exposure |
| --- | --- | --- |
| Publisher | Protect the process, owner seed, exclusive anchor and their backups. Use a unique owner per repository. | Anyone holding the owner seed can read everything and sign history. Cloning the secret and trusted state can create forks. |
| Reader | Authenticate the repository identity and recipient public keys out of band. Protect each private reader seed. | Swapped public keys can authorize the wrong party. Recipients can save plaintext or share capabilities. |
| Freshness | Keep a trusted snapshot outside the object store. Restricted readers can independently retain a minimum mailbox ordinal. | A valid older copy remains authentic. Without an external lower bound a hidden suffix is undetectable. |
| Local host | Trust the OS, process memory, private directories and their ancestors, storage adapter code and location identity. | A compromised endpoint can disclose data. Best-effort zeroization cannot cover every copy, swap, dumps or kernel caches. |
| Persistence | Require durable exclusive creates, stable reads, atomic anchor replacement and an independent retention policy. | A provider may acknowledge and subsequently lose a write. File locks and sync calls depend on the underlying OS, filesystem and hardware. |

The storage observer learns object names, sizes, counts, publication order, timing and access patterns. Reused ciphertext and chosen-input measurements can reveal equality. Repository-wide deduplication shares the availability risk of a block across every referring version. A recipient can read shared bytes already present in an authorized version. Separate repositories are appropriate for unrelated trust domains.

## Authority and access

- Only `RepositoryWriter` holds the signing seed. A `ViewKey` reads all current and future owner data in its repository. It cannot authorize commits. A scoped reader obtains only the manifest capabilities in its own deliveries.
- The [key hierarchy](FORMAT.md#key-hierarchy) separates publishing, owner reads, anchors, deduplication, staging, reader encapsulation and delegation. X-Wing protects delivery secrets. Ed25519 authenticates publication and delegation. The system as a whole makes no post-quantum authenticity claim.
- Grants are read-only by default. Delegation requires an explicit mandate for each version, a request bound to the current snapshot and publisher acceptance. Delegation cannot transfer the mandate. Revocation prevents new decisions for that key. Previously committed decisions remain deliverable, including those whose first delivery attempt follows revocation.
- The publisher checks a new grant before binding its operation ID. A retry of an already committed decision recovers the original outcome even if the request has since become stale. The signed journal retains the encrypted delivery. Check the decision and delivery results separately.
- The publisher requires each immediately preceding envelope to match its recipient, ordinal and signed publication before delivering the next. Retry with the original operation ID or call `deliver_pending` to scan history and replay affected windows of up to 128 publications in order. A mailbox failure leaves later decisions for that recipient pending. Other recipients can still receive their grants. A store can hide previously delivered envelopes. Use `require_through` with an external ordinal to check a promised prefix. An unavailable mailbox prevents a complete repository verification.

## Durability and recovery

1. Preserve an independent copy of the input until acceptance. Where truncation matters, supply a trusted length and digest. A plain stream ending early at EOF may be a valid shorter input.
2. Keep exactly one active publishing location. Local `FileAnchor` takes an exclusive writer lock and stores encrypted state in a separate private directory. The caller protects that directory against rollback. A backup of the object namespace never receives this authority.
3. Data and metadata precede the signed root. The publisher durably reserves the exact signed successor, conditionally creates it, checks the bytes, then advances the anchor with readback. An uncertain publisher requires reopening. A missing anchor, wrong location or conflicting successor blocks normal writable reopening. Interruption can leave unreferenced objects or an incomplete namespace. Preserve it for diagnosis and use a fresh destination for reconstruction.
4. Save stable operation IDs before issuing retryable requests. Identical retries reconcile one outcome. Changing the intent under a bound ID fails. Concurrent producers have ordered, individually committed outputs. A single batch is atomic at its root. The format only appends objects, including immutable search checkpoints. It never reclaims superseded or abandoned objects.
5. The local adapter checks directory and file identities, rejects unsafe links and uses exclusive publication. The optional HTTPS S3 adapter requires a dedicated prefix, conditional creation and readback. Enforce retention with provider policy. An honest backend must expose the existing genesis before any compatibility decision. V1 and unknown records are rejected. There is no migration in place.
6. Rebuild derived search indexes from intact authenticated deltas. For damaged objects, reconstruct from independent sources and the same trusted pin. See [recovery modes](#recovery-modes). `copy_since` advances an existing copy along one authenticated history. Its result is a copied pin. The caller must verify the destination separately. No copy operation merges branches or transfers the writer lease.
7. For key replacement, reimport readable verified versions with fresh keys into a separate repository. Recreate permissions explicitly. This cannot revoke knowledge of the old data. Missing keys or a block absent from all copies can mean irreversible loss.

## Recovery modes

`recover_to` remains strict. Like `recover_with_options`, it starts with an empty destination. All modes require the signed chain to genesis, every journal delta, the pinned search indexes, the recorded packs and the information needed to reconstruct deliveries. Conflicting destination bytes and invalid authenticated structures abort recovery. The final verification reads the reconstructed copy independently.

- `RecoveryMode::Snapshot` is the default mode value. Only a superseded derived search index in an older view can be unavailable. If no source supplies an authentic copy, the report lists the affected sequences as inclusive ranges. This can include a temporary source outage. The requested snapshot still has to pass full verification.
- `RecoveryMode::FullHistory` also requires the search indexes for all historical views. It is the policy used by `recover_to`. The final receipt always describes the pinned view.

`recover_resumable` requires an exclusive, private [recovery record](FORMAT.md#optional-recovery-state) separate from the publishing anchor, starting on the first attempt. Protect it against replacement and rollback. Retries use the owner view key to authenticate the mode, location and snapshot, check the immutable marker, recheck reused objects and copy missing objects. If a partial recovery has left data without a matching record and marker, use a new destination. A crash before publishing the marker can leave such a target. Preserve partial copies for diagnosis. Recovery never overwrites or reclaims objects.

## Reading and acceptance

A virtual read authenticates the manifest, traversed reference pages and each intersecting full block. Direct reads retain no block cache. An explicit session can reuse previously authenticated data even if storage later fails. Set the session budget to zero to disable caching. In-flight data, open handles and codec workspaces are outside the budget. A partial read says nothing about unread blocks. Only full-file verification or a successful full restore checks the final ordered digest and length. Discard streamed output on any error. The optional explicit disk export may leave a temporary plaintext file after interruption. The name adapter must scope directory names itself.

For each required location, open the exact accepted snapshot and run `verify_all` separately. The verifier starts with an empty private cache, follows the signed chain to genesis, checks delivered envelopes, journal delta trees and complete recorded packs, walks current indexes, validates block identities and references, and recomputes every logical version's size and digest. It checks the location again before returning. It excludes abandoned objects and obsolete derived search checkpoints outside the current view.

Each scan keeps up to four full ciphertext packs. Shared content outside these packs initially uses bounded range reads. Repeated misses on one pack can bring it into the cache. A sorted table holds at most 1,048,576 keyed block IDs and reference digests, with one coverage bit per row. A bit is set only after checking the plaintext identity and the exact reference digest while restoring a version. The verifier checks remaining rows independently, including blocks outside the table. Larger indexes require paged lookups. The table uses up to 64 MiB plus 128 KiB for the bits. Worker buffers and index pages add to this cost.

`verify_all` reports completed versions. `verify_with_progress` also reports history, index and remaining block work. A progress callback can cancel a scan. Only a successful return yields a `VerificationReceipt` covering the snapshot, location and counts. This is a process-local result. It carries no portable signature or promise of continued availability. A malicious backend can serve valid bytes during verification and withhold them later. Callers must decide how many independent locations to require and when to recheck them.

## Dependencies and review scope

The locked package declares five common production dependencies, one platform dependency on each supported target, two optional transport dependencies and one test dependency. There are ten distinct direct package names across configurations, including both platform alternatives.

| Direct package | Purpose |
| --- | --- |
| `libsodium-rs` 0.3.3 | One native provider for random generation, KDF, BLAKE2b, AEAD, X-Wing, signatures and transport checksums |
| `fastcdc` 5.0.0 | Streaming content-defined boundaries without a custom rolling hash |
| `minicbor` 2.3.1 | Explicit deterministic records and bounded parsing |
| `zeroize` 1.9.2 | Best-effort clearing of owned key and plaintext buffers |
| `zstd-native` 0.5.1 | Rust codec and frame inspection with bounded decode |
| `libc` 0.2.192 or `windows-sys` 0.61.2 | Platform-specific synchronization and no-replace operations |
| `rusty-s3` 0.12.0 and `ureq` 3.6.1 | Optional request signing and XML, synchronous HTTPS with system trust |
| `zstd` 0.14.6 | Test-only differential checks against the vendored C reference |

Cargo.lock contains 153 external package versions across all targets and features. Counts below deduplicate package name and version from `cargo tree --locked --target TARGET --prefix none --format '{p}'` with the indicated edge sets. They exclude this library. Native libraries and operating system APIs have separate provenance requirements.

| Target and options | Normal | Normal plus build | Including development |
| --- | ---: | ---: | ---: |
| macOS ARM64 | 19 | 68 | 72 |
| macOS ARM64 with S3 | 91 | 125 | 129 |
| Windows x64 MSVC | 21 | 70 | 74 |
| Windows x64 MSVC with S3 | 83 | 121 | 125 |

No direct dependency or lockfile change was needed for format 2. Verify dependency advisories, native artifacts and redistribution notices again before shipping. The minimum compiler remains to be tested.

## Qualification record

The measurements below use code revision `632fe4f219c607e28ffd5e81ddef7f782f6c9dc2`, Rust 1.95.0 release mode, Apple M1 Pro, 16 GiB RAM and macOS 27.3 ARM64. All input was synthetic. See the [reproduction commands](README.md#reproduce).

| Artifact | SHA-256 |
| --- | --- |
| Locked manifest graph, Cargo.lock | `104e599e8362e45bff5c1581b1a872382bb15b6a310612d2601891813064c39e` |
| Scale test executable | `0595d47bde3e619c743eb2d6cfacbe00f9f8227a18ac497bf28a00596c78d99e` |
| V1 roundtrip executable built from `3a01e01bdf0bba06d760595f28149ee92c2ea3cc` | `2ecde62914302f9b2dcf077c9cdc6251d393237ac9b365aa18f2e641c12903a2` |
| V1 synthetic genesis fixture | `99f54ada42a05854a675bcdc105c85c875a0aa259955cea8add93f46b9dbf9f7` |

### Security and failure checks

- The local release suites with and without S3, Clippy with warnings denied, formatting, documentation example and a separate Rust consumer passed. The S3 tests used a local protocol double. V1 refusal preceded the conditional write probe. The real prior executable generated a disposable repository which stayed byte-for-byte unchanged on refusal.
- Tests exercised a second writer, replaced storage, dropped anchor writes, lost acknowledgements, process exit, 100 injected failures across eight publication boundaries, changed input, missing payload, interrupted delivery, revocation, unauthorized delegation, stale caches, corrupt packs, damaged checkpoints and recovery from complementary copies.
- Windows x64 MSVC library checks used the rebuilt standard library and static CRT settings, with and without S3. Native Windows compilation through linking, execution, ACL behavior and inter-platform fixture exchange still require native qualification. No live object provider, hardware power cut or destructive filesystem failure was exercised.

### Local read latency

`tests/scale.rs` uses a temporary disk directory. The OS page cache was left enabled. The 1 KiB cases open and read a file in a 1,024-version set. The random cases read from an open 32 MiB raw file with application caching disabled or preloaded. Verified streams restore to a sink. The four-stream case reads the same content concurrently with one worker per stream.

| Operation | Samples | Median ms | p95 ms |
| --- | ---: | ---: | ---: |
| Owner, warm 1 KiB | 2,000 | 0.00108 | 0.00154 |
| Reader, warm 1 KiB | 2,000 | 0.00092 | 0.00096 |
| Reader, new session 1 KiB | 100 | 1.30904 | 1.36058 |
| Random 4 KiB, uncached | 200 | 6.70433 | 9.94367 |
| Random 4 KiB, warm | 200 | 0.00125 | 0.00146 |
| Verified 32 MiB, one worker | 20 | 156.91479 | 157.60842 |
| Verified 32 MiB, four workers | 20 | 58.92746 | 60.39629 |
| Four simultaneous streams, 128 MiB total | 10 | 167.44692 | 175.87833 |

The four-worker median corresponds to 543 MiB/s. Four concurrent streams reached 764 MiB/s in aggregate. For a small uncached read, authenticating the whole intersecting block can dominate latency even on a fast local disk. Reuse sessions for random access. These timings do not predict cold physical disk, remote or native mount performance.

### Compression and space

The level probe encodes a generated 32 MiB pattern into an in-memory store with the same synthetic chunk boundaries per trial. Each trial restores and compares every byte. Write times are single observations. Stored sizes matched between worker counts.

| Mode | Write ms, one worker | Write ms, four workers | Stored bytes |
| --- | ---: | ---: | ---: |
| Raw | 244.387 | 193.164 | 33,566,385 |
| Zstd −3 | 256.682 | 195.201 | 31,265,752 |
| Zstd 1 | 265.464 | 196.120 | 29,636,826 |
| Zstd 3 | 277.517 | 184.254 | 17,346,227 |
| Zstd 9 | 483.856 | 318.858 | 13,940,330 |

The individual-publication regression probe measures stored object bytes only. For 1,024 separate 1 KiB writes the observed v2 total was 3,836,173 bytes, compared with 79,212,755 in the v1 audit. Batching avoids much of the remaining per-publication overhead.

### Large catalogs

Each disk run adds four raw batches to reach 1,000, 10,000, 100,000 and 1,000,000 logical files. It checks the block counts, closes the writer, reopens with the same in-memory test anchor and verifies the entire catalog after each batch. Each logical file has 1,024 content bytes and distinct name metadata. The last batch adds 900,000 files. Stored bytes sum the object lengths and exclude filesystem allocation and external state.

| Content | Unique blocks | Last batch write s | Last reopen and verify s | Total test s | Stored bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Repeated | 1,024 | 101.810 | 10.892 | 119.65 | 520,543,081 |
| Distinct | 1,000,000 | 118.168 | 69.823 | 202.03 | 1,890,573,865 |

Each run represented 1,024,000,000 logical bytes. These trials did not enumerate one million operating-system files or issue one million separate commits. Unit tests check index capacity arithmetic for 100,000,001 logical rows and reference capacity for a 101 TiB stream at the minimum cut size. No physical 1 TB, 100 TB or 100-million-file test ran.

Index writes flush in bounded runs. The verifier retains at most four full packs in its private cache and up to 1,048,576 block identity pairs (64 MiB of pair data) before using paged lookups for the rest. In-flight workers, search pages, operation descriptors and caller buffers require additional memory. Full verification still scales with history and logical content. The distinct trial remains below the lookup fallback threshold. Measure the larger working set, long-term checkpoint growth, peak resident memory and provider request cost before choosing production limits.
