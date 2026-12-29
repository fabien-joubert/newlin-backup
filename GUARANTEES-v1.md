# Security, durability and qualification

**Status** — Experimental. Format 1 and its composition of cryptographic primitives have not had an independent audit. Keep another tested recovery path. The observations below apply to this implementation and the stated inputs.

## Trust boundary

One trusted publisher per repository holds its unique random owner secret. The host, source, random generator, native libraries and caller-supplied permissions are trusted. Directory ancestors must remain under the caller's control. The storage service may corrupt, misdirect, omit, truncate or replay data. Its durability, atomic exclusive creation and consistency are necessary for publication and conflict resolution. A malicious service can cause loss, withhold a suffix or present forks to isolated writers.

A reader can inspect and copy every stored object and retain every previous key. Granting access to a file reveals its plaintext, metadata, segment keys and the equality of blocks shared with that file. Object sizes, pack affiliation, call timing, access patterns, number of publications and traffic can leak correlations. No defense against an endpoint compromise, timing analysis, malicious publisher, colluding authorized readers, or denial of service is claimed. Keep the deduplication index private. Do not offer untrusted clients a cross-user duplicate oracle.

Store the latest trusted checkpoint independently and authenticate it. A snapshot contains a repository verification key, a 64-bit sequence and a digest. A signed historical view remains valid. Signatures alone cannot prove freshness. Restrict writes to the current trusted history. Save the last expected grant ordinal externally when a reader must detect missing tail entries.

## Data path and algorithms

1. **Encoding.** Records use a definite CBOR array with a format number, a type number and fixed-order byte strings. Integers inside strings use big-endian bytes. The decoder bounds the record, checks sizes and requires equality with canonical re-encoding. It rejects trailing bytes, unknown formats and unexpected types. Packed index entries have a 32-byte key, a two-byte value length and a bounded value. See [RFC 8949](https://www.rfc-editor.org/rfc/rfc8949.html#section-4.2.1).
2. **Boundaries.** FastCDC 2020, normalization level 1, minimum 256 KiB, target 1 MiB, maximum 4 MiB. A repository-specific 64-bit seed is constant across versions. A new file starts a fresh stream. The Gear hash selects boundaries only. Small files may share nothing after a small edit.
3. **Equality.** A keyed BLAKE2b-256 digest of raw bytes selects a candidate in the private block tree. Decrypt, decode and compare every byte before reuse. An in-flight duplicate must match the pending bytes too. A missing, corrupt or unequal candidate aborts the batch. Each encrypted manifest contains the ordered references, metadata, total length and an unkeyed BLAKE2b-256 digest of the complete plaintext.
4. **Compression.** One independent Zstandard frame per new block, with raw fallback when compression does not shrink it. Authenticate before decoding. Validate a single complete frame, dictionary ID, frame size, output length and a 4 MiB maximum window and output. See [RFC 8878](https://www.rfc-editor.org/rfc/rfc8878.html).
5. **Secrets.** Use libsodium random bytes for owner and reader seeds, pack IDs and independent 256-bit segment keys. Use the libsodium BLAKE2b KDF with eight-byte contexts separating signing, root encryption, indexing, deduplication, chunking, resumable work and reader roles. The encryption primitive is XChaCha20-Poly1305-IETF with a fresh 192-bit random nonce and 128-bit tag. Associated data binds the format, type and repository. Pages bind their index domain. Delivery binds recipient, ordinal, sequence and encapsulation. Codec and lengths live inside authenticated plaintext. Sensitive buffers use zeroizing wrappers where supported. Copies in registers, native code, allocators, swap, caller buffers and crash dumps can persist. [Authenticated encryption](https://doc.libsodium.org/secret-key_cryptography/aead/chacha20-poly1305/xchacha20-poly1305_construction) and [key derivation](https://doc.libsodium.org/key_derivation).
6. **Publication.** A 64-byte Ed25519 signature covers the root containing the repository identity, sequence, predecessor digest, delivery commitment and encrypted private state. A new sequence uses conditional creation. The next root becomes visible only after referenced immutable writes and their readbacks. Verify a pinned root against its complete 256-bit ciphertext record digest. The signature is classical. [Ed25519 documentation](https://doc.libsodium.org/public-key_cryptography/public-key_signatures).
7. **Capabilities.** A single X-Wing encapsulation per recipient grant uses ML-KEM-768 and X25519. The fresh shared secret encrypts the selected manifest capabilities. Each capability carries the full encrypted-segment digest, pack ID, 64-bit offset and length and its own key. No repository decryption or lookup key is given to readers. This construction makes no system-wide post-quantum claim. [Key encapsulation](https://doc.libsodium.org/doc/public-key_cryptography/key_encapsulation).

## What is checked

| Property | Behavior on failure and limits | Automated evidence |
| --- | --- | --- |
| Canonical records, key separation and authentication | Reject altered signatures, tags, keys, types, truncated lengths and noncanonical encodings. | `record::tests`, `crypto::tests`, `root_is_pinned` |
| Content reconstruction | Verify segment hashes, tags, order, final digest and size. Streaming consumers must discard partial output on error. | `roundtrip`, `large_manifest_boundaries`, `codecs`, `read_sizes` |
| Repository-wide deduplication | A second identical version stores a new manifest and zero new content blocks. Damage to a shared block affects every dependent version. | `across_versions`, `wrong_candidate_is_fatal`, `shifted_content` |
| Owner verification | Read the signed history down to genesis and compare committed grant deliveries. Authenticate the current permission and operation pages, restore every indexed version and check every indexed block. Stop on any error or cancellation. | `verify_all_batches_and_history`, `split_pages_and_reopen` |
| Offline access | The signed root commits to the recipient ciphertext. Reader listing returns only the named grant. No global verification or statistics API exists on the reader. A damaged grant fails before decryption. | `offline_scope`, `roundtrip` example in reader mode |
| Delegation and revocation | Require a signed request against the exact current snapshot, active keys and express authority for every version. No administrative redelegation. A conflicting writer loses. Previously disclosed keys cannot be recalled. | `delegation_and_revocation`, `exclusive_commit` |
| Grant delivery | Before a decision, the only persisted grant ciphertext is inside the owner-encrypted signed root. Publish its reader-accessible copy after successful root readback. A failure may leave a committed decision awaiting delivery. Retry the same bytes via `deliver_pending`. | `delivery_after_decision_only` |
| Idempotent publication | Bind the operation ID to the source fingerprint, metadata, repository and compression. Save authenticated references after flushing each group of 16 chunks and the final partial group. Validate resumed candidates against the replayed source. Reconcile a lost acknowledgement against signed successors. | `retry_before_and_after_publication`, `process_restart`, `repeated_faults` |
| Immutable local publication | Private staging on the target volume, file synchronization, exclusive publication and object readback. Existing destinations survive. A crash can leave a private stage file. A late synchronization error can leave a complete final file with uncertain durability. | `roundtrip`, `damaged_manifest_is_not_published`, `process_restart` |
| Concurrency | Bound input stripes, coalesce identical jobs, parallelize independent candidate reads, compression and encryption, then publish in order. Chunking, hashing for lookup, pack publication and the restartable path are serial. | `bounded_and_ordered`, `exclusive_commit`, `levels` |
| S3 transport | Reject unsafe namespaces, missing exclusive creation, incorrect version, size, range or checksum readback. A denied read is an error. Reconcile a lost PUT response with exact bytes. | `s3::tests::conformance`, `deny_insecure_or_incompatible` |

Verification covers the **selected snapshot** and its signed publication chain. It does not enumerate every physical object, rescan superseded index pages or verify an abandoned operation. A missing manifest tree cannot be reconstructed by listing encrypted packs. An operation interrupted before its first durable identity record has no binding yet. A writer must never reuse an operation ID for a different source. Failed or competing attempts can leave unused ciphertext. The library never removes committed objects or compacts a repository.

## Storage details

- Four private persistent B+ trees cover manifests, content, permissions and resumable results. Pages fit in 64 KiB. Sorted pending changes flush at 32,768 entries. Each update copies touched paths, so publication size depends on key distribution and batch size. Large files spill ordered references into encrypted pages of fanout 512. Randomly addressed content remains costly for many unique inputs. No upper throughput bound is promised.
- Packs hold at most 16 MiB. Segment references are 112 bytes. Version handles use four bytes of pack placement and 28 bytes of the encrypted manifest digest to group nearby updates. A handle is a lookup hint. Verification always checks the full independent 32-byte digest and the authentication tag. Shared pack membership does not give a reader the other keys.
- Local storage requires a private stable directory. On macOS publication requests full file synchronization, exclusive rename and directory synchronization. Windows uses file synchronization and `MoveFileExW` with write-through and without replacement. Directory permissions and hostile ancestor replacement remain the caller's responsibility. Actual power-loss behavior depends on the volume, controller and device.
- S3 uses SigV4 with SHA-256 and HMAC-SHA-256, native TLS, platform trust, no automatic redirects or proxy and a 90-second request deadline. A conditional PUT signs the SHA-256 checksum and `If-None-Match: *`. Read back a returned version ID exactly and validate the currently visible object on publication. Listings are bounded discovery aids. The caller follows pagination and must bound the total pages and reject cycles across calls. A canary checks basic preconditions. It cannot certify consistency under races, storage retention or resistance to an administrator. [Conditional write semantics](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html).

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

All resolved packages declared a license or license file in Cargo metadata. Check the shipped notices, including native dependencies, Unicode data and certificate roots, before redistribution. No dependency declared a Rust minimum above 1.90. The minimum compiler itself still needs a test run.

A manual range check of the locked versions against the [RustSec advisory database](https://github.com/RustSec/advisory-db) found a satisfied patched lower bound for all 75 matching non-withdrawn entries in the downloaded snapshot. Snapshot SHA-256 was `166f5b90d7a5f6d920af150621618e7bc70faea10ddc0e21cfa818a0f5c9097e`. This was a targeted check. Neither cargo-audit nor cargo-deny was installed. Repeat with current tooling and verify the actual linked native code before distribution.

The package currently sets `publish = false`. There is no project license declaration. Choose distribution terms and perform a license review before public redistribution.

## Recorded qualification

The code at `7258d405999818c629e3f151ed2a309a6c988324` ran on an Apple M1 Pro, 16 GiB, macOS 27.3 ARM64, rustc 1.95.0, locked release profile. The lockfile SHA-256 was `104e599e8362e45bff5c1581b1a872382bb15b6a310612d2601891813064c39e`. The scale test executable SHA-256 was `a97fb2620e86107da1f3a14aec2415992ad00eb8eff2ca764dcfb2dc295e80ce`.

The synthetic local disk run published four successive batches of logical files. Each had a distinct name, 1,024 raw bytes and one of 256 repeated payloads per batch. Only 1,024 distinct content blocks were needed overall. The test closed the writer and reopened the snapshot at every milestone. Verification reread all logical versions, including shared content. Stored bytes include immutable old index pages and metadata.

| Total files | Added in batch | Write | Verify all | Stored bytes |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 1,000 | 0.213 s | 0.079 s | 682,164 |
| 10,000 | 9,000 | 0.930 s | 0.494 s | 4,388,579 |
| 100,000 | 90,000 | 16.125 s | 4.637 s | 52,436,920 |
| 1,000,000 | 900,000 | 174.157 s | 48.238 s | 537,049,365 |

The run took 248.08 seconds with a peak resident set of 135,151,616 bytes. The earlier ungrouped index layout had already grown beyond 1 GiB before reaching one million files. That superseded run was stopped after the replacement passed. It overlapped the new run, so timings include storage contention. These are single observations. Directory traversal, one million independent operating-system files and one million unique payloads were outside this corpus.

A separate 32 MiB generated stream was published to an in-memory test store. The same synthetic seed gave each condition the same cut points. Each restore reproduced every byte. Write times include publication. Output sizes include repository objects.

| Compression | One worker | Four workers | Stored bytes |
| --- | ---: | ---: | ---: |
| Raw | 221 ms | 199 ms | 33,562,671 |
| −3 | 237 ms | 169 ms | 31,158,028 |
| 1 | 246 ms | 171 ms | 29,526,768 |
| 3 | 267 ms | 168 ms | 15,658,870 |
| 9 | 492 ms | 298 ms | 11,816,167 |

A separate pre-index-optimization run of the compression matrix peaked at 638,697,472 resident bytes including the in-memory backend, input, output and codec allocations. The input queue limit is not a process memory cap. Benchmark representative data before choosing a worker budget.

One hundred injected before/after-write failures and eight subprocess exits at publication boundaries passed. The independent consumer wrote, restored and read a restricted grant in separate processes. The test-only S3 listener used loopback HTTP with synthetic credentials. It checked the request shape, signed header presence, request checksum and response handling. It did not independently verify every SigV4 calculation or exercise production TLS.

### Outstanding qualification

- Both Windows x64 MSVC library configurations passed cross-target `cargo check` with static CRT flags. Native linking, execution and the two-way fixture exchange still need the Windows and macOS CI jobs. There is no completed native Windows result here.
- The scale tests exercise index capacity arithmetic for 100,000,001 rows and reference capacity for 101 TiB. The largest measured corpus contained 1,024,000,000 logical content bytes. No physical 1 TB, 100 TB or 100-million-file test ran. High-cardinality content, latency on object storage and long-term append-only growth need measurement.
- Qualify real service permissions, credential renewal, exact versions, concurrent conditional PUTs, interrupted TLS requests, throttling and restore drills. Exercise actual device power loss, disk-full and synchronization failures on every supported filesystem.
- Obtain independent protocol and implementation review, parser fuzzing, trusted build provenance and repeatable recovery tests across compiler and format upgrades before relying on this as the only copy.
