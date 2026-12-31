# Steady Backup V3 guarantees and limits

The [V3 compatibility policy](COMPATIBILITY.md) governs stored bytes. The implementation is experimental and has had no independent security review or production durability qualification. See [bitwise restoration](ARCHITECTURE.md#bitwise-restoration) for the precise content guarantee.

[Scoped verification](INTEGRITY.md) separates the condition of the source from verified recovery. The [audit proofs](AUDIT-PROOF.md) cover the rules for verdicts, resumption and sampling. A sampled check applies only to its draw. A progressive campaign reports observations made over an interval. Optional navigation pages and physical listings have their own checks.

## Guarantee matrix

The numbers follow the [short guide](scripts/manual/guide/guarantees.md). Each label applies to the specific claim in its row. A proof about a function can support a broader guarantee that still depends on storage or other code.

**Proved** means Verus checks the stated rule in the executable code. **Conditional** means a theorem depends on the named interface or model assumptions. **Tested** means the implementation is exercised by tests. **Outside** identifies a property beyond the current proofs. All proofs rely on their specifications and the verification toolchain.

| Claim | Evidence | Scope and remaining assumptions |
| --- | --- | --- |
| 01 · [Independent restore](RESTORE.md) | Tested | Reopen with repository bytes and the owner secret. The necessary objects must survive. |
| 02 · [Exact file contents](PROOFS.md) | Conditional | Assembly preserves byte order and length given authentic decoded blocks and a faithful destination. |
| 03 · Confidentiality | Outside | The proofs assume correct cryptography and protected keys. Sizes and access patterns can leak. |
| 04 · [Repository integrity](INTEGRITY.md) | Tested | Corruption tests cover altered objects and broken links. Authentication and complete history discovery are outside Verus. |
| 05 · [Atomic publication](PUBLICATION-PROOF.md) | Conditional | A retained, create-only journal admits one successor per position. Dependencies must be ready before the root. |
| 06 · [Write checks](ARCHITECTURE.md#what-a-successful-operation-establishes) | Tested | Tests exercise object creation and readback. A later deletion can invalidate an earlier observation. |
| 06 · [Root comparison](PUBLICATION-PROOF.md#what-verus-checks-in-rust) | Proved | The autonomous writer’s comparison accepts exactly equal lengths and bytes. A truthful read remains essential. |
| 07 · [Parity](PARITY-PROOF.md) | Conditional | The reconstruction theorem requires enough distinct surviving positions, authentic inputs and the specified layout. |
| 08 · [Limited access](READER.md) | Tested | Grant and denial cases exercise reader restrictions. Revocation cannot recall copies already obtained. |
| 09 · [File recovery](SALVAGE.md) | Tested | Recovery across gaps is exercised. There is no proof that every possible recovery route is found. |
| 10 · [V3 compatibility](COMPATIBILITY.md) | Tested | Cross-version reads and alternating writes start at 0.6.0. Future releases must repeat the checks. |
| 11 · [Streaming](ARCHITECTURE.md#streaming-backup-and-restore) | Tested | Stream tests cover bounded block processing. The complete process memory bound remains unproved. |
| 12 · [Read-only comparison](DIFF.md) | Tested | Tests cover byte edits, interruptions and restricted comparisons. Fast inventory can miss damage to stored payloads. |
| 13 · [Path lookup](NAVIGATION.md) | Tested | Indexed lookup and fallback are exercised. Completeness across missing pages cannot be assumed. |
| 14 · [Verdict rules](AUDIT-PROOF.md) | Proved | The decision functions distinguish damage, pauses, recovery and strict receipt eligibility for the supplied evidence. |
| 14 · [Resume and sampling](AUDIT-PROOF.md) | Conditional | Progress assumes a stable trace and authenticated records. Uniform sampling assumes independent uniform draws. |
| 15 · [Retry an identified backup](PUBLICATION-PROOF.md#what-follows-for-concurrent-writers) | Conditional | The same ID and intent preserve the recorded result in a retained history with a faithful operation index. |
| 16 · [Rename decisions](NAMING.md#what-verus-verifies) | Proved | The phase and retry gates, batch driver and completion check enforce their contracts for the supplied evidence. |
| 16 · [Exclusive destinations](NAMING.md) | Conditional | The volume must retain occupied names, provide exclusive creation and honor synchronization. The adapter must bind the right paths to the checked decisions. |
| 16 · [Rename report](NAMING.md#read-the-local-report) | Tested | Process exits test the JSON Lines sequence. The local report can be changed or deleted and does not prove which files are still present. |
| 17 · [Preview decisions](PREVIEW.md#what-verus-checks) | Proved | Release requires validation and the expected count. Readiness excludes pauses and blockers. Strict comparison requires identical path bytes. |
| 17 · [Dry run](PREVIEW.md) | Tested | Destination writes require explicit probes or execution. Space and names are estimates. Execution rechecks the selection and destination. The filesystem and private working directories must be trustworthy. |
| 18 · [Resume a tree](RESTORE.md#resume-an-interrupted-tree) | Tested | Existing files must match the selected manifest length and digest. Conflicts are preserved. Tests interrupt the writer before and after publication and exercise repeated checks. Requires stable private paths, reliable file identities and digest collision resistance. |
| 19 · [Source diagnostics](ARCHITECTURE.md#diagnosing-a-source) | Tested | The standalone check makes no repository requests. A source problem aborts checked publication. Tests cover link cycles, unreadable entries, invalid names and a disappearing file. Inaccessible subtrees and concurrent changes limit coverage. |
| 20 · [Read back a restore](RESTORE.md#verify-a-restored-folder) | Tested | Check native names and paired file bytes against authenticated manifests or direct streams. A read gap prevents a match. Requires a stable private tree. A completed plan can account for confirmed aliases. |
| Future availability and freshness | Outside | An isolated copy cannot reveal a completely hidden suffix or guarantee a future read. |

## Threat scenarios

Assume a trusted writer, reader and local operating system, protected secrets and correct implementations of the specified algorithms. The storage operator can observe, replay, replace or withhold objects. Each claim below applies only to the view and bytes that the operation checks.

![A missing publication between 2 and 4 breaks the chain. Hiding both 3 and 4 leaves a valid visible chain through 2.](scripts/manual/figures/guarantees.svg "An authentic history can still be out of date.")

| Scenario | What the reader can establish | What can still go wrong |
| --- | --- | --- |
| Storage operator reads the objects | File data, paths and private index values require the appropriate keys | Sizes, names of storage objects, history length, reuse, timing and access patterns can leak information |
| A navigation page is missing, altered or swapped | A signed root binds its encrypted ranges to one repository, publication and full snapshot ID. A separate branch can still be searched. | Gaps can force a V3 scan or an uncertain result. Index pages have no separate parity. |
| A navigation cursor is stolen or edited | The encrypted position is verified against the selected rights and scan parameters. The reader must still authenticate. | A valid older cursor can repeat work. A token cannot commit application side effects. |
| A range is altered or truncated | The expected extent, digest and authenticated decryption must all pass | Recovery requires enough surviving authenticated information |
| One shared block is lost | Every referencing version checks it when read | Deduplication can concentrate loss across many logical files |
| A middle publication disappears | Normal discovery requires a continuous chain. Salvage checks later signed versions independently | A verified file cannot certify chronology, freshness or snapshot completeness |
| Every copy of a recent parity page disappears | Earlier signed directories can still cover shared objects | A new object may have no earlier protection |
| An inherited check disappears | A physical inspection detects the loss and counts the remaining valid checks | A new backup receipt can coexist with zero remaining margin |
| A cache is lost, corrupted or copied | An intact repository can rebuild the index. Cached pages must authenticate for this location and page ID | Old media damage can remain hidden until reread. File count, sizes and access patterns can leak locally |
| One mailbox delivery disappears | Salvage can validate later deliveries separately against their signed decisions | Missing or unauthorized capabilities cannot be inferred from common content |
| Ransomware deletes all copies | Missing data can prevent opening or verification | Parity in the same namespace can disappear with the originals |
| [A process stops during backup](PUBLICATION-PROOF.md) | The signed root separates a committed snapshot from abandoned writes | A lost acknowledgement can hide a successful commit. Parity may still be pending |
| Two writable copies diverge | Each branch may have a valid signed chain | No global ordering, conflict resolution or automatic merge exists |
| A recipient keeps an old grant | A later revocation prevents new decisions for that key | Already committed access may still be delivered. A recipient can copy what it can read |
| Owner credentials or the host are compromised | The normal trust assumptions no longer hold | An owner seed permits signing and reading. A compromised client can retain plaintext |
| Recovery writes fail halfway | Treat the destination as incomplete until independent verification succeeds | Some files or private temporary plaintext may remain |

A successful read is evidence about the bytes checked at that time. Keep independent copies and rehearse a restore. Physical retention, device independence and future availability are properties of the deployment.

## What has to be trusted?

The storage service may return arbitrary object bytes, omit data or replay old objects. The library checks the supplied owner secret, the signed publication chain and each authenticated reference. An attacker controlling every copy can prevent restoration. A successful readback cannot establish future retention, geographical placement, physical independence or the absence of other copies.

| Boundary | Caller obligation | Failure or residual exposure |
| --- | --- | --- |
| Publisher | Protect the process and the chosen password or key. Use a unique secret for each repository. | Anyone holding the owner seed can read everything and sign history. Writing to independent copies can create forks. A password permits offline guessing against the stored envelope. Use a strong password. |
| Reader | Authenticate the repository identity and recipient public keys out of band. Protect each private reader seed. | Swapped public keys can authorize the wrong party. Recipients can save plaintext or share capabilities. |
| Freshness | Ordinary operation discovers the visible history from the store. | A valid older copy remains authentic. A fully hidden suffix is undetectable in isolation. |
| Local host | Trust the OS, process memory, private directories and their ancestors, storage adapter code and location identity. | A compromised endpoint can disclose data. Best-effort zeroization cannot cover every copy, swap, dumps or kernel caches. |
| Persistence | Require durable exclusive creates, stable reads, complete discovery and an independent retention policy. | A provider may acknowledge and subsequently lose a write. File locks and sync calls depend on the underlying OS, filesystem and hardware. |

The storage observer learns object names, sizes, counts, publication order, timing and access patterns. Reused ciphertext and chosen-input measurements can reveal equality. Repository-wide deduplication shares the availability risk of a block across every referring version. A recipient can read shared bytes already present in an authorized version. Separate repositories are appropriate for unrelated trust domains.

## Authority and access

- Only `RepositoryWriter` holds the signing seed. A `ViewKey` reads all current and future owner data in its repository. It cannot authorize commits. A scoped reader obtains only the manifest capabilities in its own deliveries.
- The [key hierarchy](FORMAT.md#key-hierarchy) separates publishing, owner reads, anchors, deduplication, staging, reader encapsulation and delegation. X-Wing protects delivery secrets. Ed25519 authenticates publication and delegation. The system as a whole makes no post-quantum authenticity claim.
- Grants are read-only by default. Delegation requires an explicit mandate for each version, a request bound to the current snapshot and publisher acceptance. Delegation cannot transfer the mandate. Revocation prevents new decisions for that key. Previously committed decisions remain deliverable, including those whose first delivery attempt follows revocation.
- The publisher checks a new grant before binding its operation ID. A retry of an already committed decision recovers the original outcome even if the request has since become stale. The signed journal retains the encrypted delivery. Check the decision and delivery results separately.
- The publisher requires each immediately preceding envelope to match its recipient, ordinal and signed publication before delivering the next. Retry with the original operation ID or call `deliver_pending` to scan history and replay affected windows of up to 128 publications in order. A mailbox failure leaves later decisions for that recipient pending. Other recipients can still receive their grants. A store can hide previously delivered envelopes. An unavailable mailbox prevents a complete repository verification.

## Durability and recovery

1. Preserve an independent copy of the input until acceptance. Where truncation matters, supply a trusted length and digest. A plain stream ending early at EOF may be a valid shorter input.
2. Keep one active publishing location. Writers on the same store compete to create an immutable sequence. A conflict requires reopening. A completed copy with the original secret can be used independently. Divergent copies have no automatic merge.
3. Data, manifests and catalog pages precede the signed root. An interrupted writer may leave unreachable ciphertext. The prior snapshot stays visible. If the root was durably created but its acknowledgement was lost, rediscovery finds it. Only an identified retry can distinguish a repeat from a new request.
4. Save stable operation IDs before issuing retryable requests. Identical retries reconcile one outcome. Changing the intent under a bound ID fails. Concurrent producers have ordered, individually committed outputs. A single batch is atomic at its root. The format only appends objects, including immutable search checkpoints. It never reclaims superseded or abandoned objects in place. Offline compaction can omit them from a separate verified copy. Selective retention is a new history and requires new reader grants.
5. The local adapter checks directory and file identities, rejects unsafe links and uses exclusive publication. The optional HTTPS S3 adapter requires a dedicated prefix, conditional creation and readback. Enforce retention with provider policy. An honest backend must expose the existing genesis before any compatibility decision. V1, V2 and unknown records are rejected. There is no migration in place.
6. Rebuild derived search indexes from intact authenticated deltas. For damaged objects, reconstruct from independent sources and the same trusted pin. See [recovery modes](#recovery-modes). `copy_since` advances an existing copy along one authenticated history. Its result is a copied pin. The caller must verify the destination separately. No copy operation merges branches or transfers the writer lease.
7. For key replacement, reimport readable verified versions with fresh keys into a separate repository. Recreate permissions explicitly. This cannot revoke knowledge of the old data. Missing keys or a block absent from all copies can mean irreversible loss.

## Optional protection

See the [reconstruction procedure](READER.md#reconstruct-a-missing-object) and [space costs](ALGORITHMS.md#reedsolomon-groups). Protection is opt-in and the last committed preference is restored on open. A signed user snapshot can exist before its protection completes. A protection error identifies that committed snapshot and carries an authenticated retry request. A successful receipt covers the requested pin at finalization. An incremental operation inherits previously confirmed groups. It does not scrub all earlier packs or guarantee continued availability.

Loss tolerance is per group of stored bytes. Losing a parity position consumes one position of that group's budget. All objects bundled into one metadata unit share its recovery position. Substituted data, indexes, directories, pages and parity must pass their independent expected digest or authentication checks before use. The signed directory binds the exact repository and pin. Losing every required copy of the bootstrap, directory or a catalog page can prevent recovery. No parity scheme here tolerates total loss of the namespace.

The [parity proof](PARITY-PROOF.md) establishes when the remaining positions determine a missing byte uniquely. The proof requires correct inputs at distinct positions. At one position below the threshold two different answers can agree with every surviving observation.

Owner restores can recover in memory without modifying their source. A writer opened through journal recovery must recover to a new store before publishing. Scoped grants contain no owner-wide parity catalog key. Ordinary read sessions, virtual file operations and strict verification do not silently substitute repaired content. A full integrity report can describe successfully reconstructed data while still marking the source unhealthy. A failed or cancelled check gives an incomplete report. A successful diagnostic is distinct from a strict verification receipt.

Full inspection retains catalog descriptions and a map of covered objects. A targeted restore follows page addresses and tracks visited pages. The [writer index](PARITY.md#configure-the-writer-cache) has a separate allocation limit. A full traversal still uses working memory for cycle detection and the inventory of new objects. See [incremental protection costs](ALGORITHMS.md#incremental-protection).

## Recovery modes

[File salvage](SALVAGE.md) and repository recovery have different acceptance rules. Salvage checks a signed reference and all bytes of each selected version. It allows unrelated gaps and records provenance. A partial inventory cannot make a repository writable or justify discarding a source. Separate outputs by version ID even if two branches reuse a name or ordinal.

`recover_to` remains strict. Like `recover_with_options`, it starts with an empty destination. All modes require the signed chain to genesis, every journal delta, the pinned search indexes, the recorded packs and the information needed to reconstruct deliveries. Conflicting destination bytes and invalid authenticated structures abort recovery. The final verification reads the reconstructed copy independently.

- `RecoveryMode::Snapshot` is the default mode value. Only a superseded derived search index in an older view can be unavailable. If no source supplies an authentic copy, the report lists the affected sequences as inclusive ranges. This can include a temporary source outage. The requested snapshot still has to pass full verification.
- `RecoveryMode::FullHistory` also requires the search indexes for all historical views. It is the policy used by `recover_to`. The final receipt always describes the pinned view.

`recover_resumable` requires an exclusive, private [recovery record](FORMAT.md#optional-recovery-state) separate from the publishing anchor, starting on the first attempt. Protect it against replacement and rollback. Retries use the owner view key to authenticate the mode, location and snapshot, check the immutable marker, recheck reused objects and copy missing objects. If a partial recovery has left data without a matching record and marker, use a new destination. A crash before publishing the marker can leave such a target. Preserve partial copies for diagnosis. Recovery never overwrites or reclaims objects.

## Reading and acceptance

[Snapshot navigation](NAVIGATION.md) separates authenticated metadata from current data availability. A signed index is a publisher assertion covering every entry. A global reader holding the view key can decrypt the index but cannot sign a replacement. Restore checks membership and the complete V3 file independently. If a surviving manifest alone proves a name, the reader may offer its version for explicit recovery without claiming the name is unique. Neither a read-only traversal nor an index rebuild changes the signed history.

A virtual read authenticates the manifest, traversed reference pages and each intersecting full block. Direct reads retain no block cache. An explicit session can reuse previously authenticated data even if storage later fails. Set the session budget to zero to disable caching. In-flight data, open handles and codec workspaces are outside the budget. A partial read says nothing about unread blocks. Only full-file verification or a successful full restore checks the final ordered digest and length. Discard streamed output on any error. The optional explicit disk export may leave a temporary plaintext file after interruption. Native snapshot entries carry their own names. Applications implementing the optional virtual name adapter must scope directory names themselves.

For each required location, open the exact accepted snapshot and run `verify_all` separately. The verifier starts with an empty private cache, follows the signed chain to genesis, checks delivered envelopes, journal delta trees and complete recorded packs, walks current indexes, resolves each snapshot catalog against its manifests, validates block identities and references, and recomputes every logical version's size and digest. It checks the location again before returning. It excludes abandoned objects and obsolete derived search checkpoints outside the current view.

The strict verifier caches up to four full ciphertext packs and 128 small metadata pages. It reads shared content outside these packs by range and can promote a pack after repeated misses. The first 1,048,576 block rows use a sorted table of keyed IDs and reference digests with one coverage bit per row (64 MiB plus 128 KiB at capacity). A bit is set only after checking the plaintext identity and the exact reference digest. A separate cache keeps up to 16,384 exact matches from paged lookups beyond that prefix. Eviction can cost extra work. The final sweep checks every remaining row.

The verifier sorts versions by physical pack, joins catalog ranks with authenticated manifests and checks names and parent order. Each sort uses bounded batches and can spill encrypted runs outside the repository. Allow temporary disk space proportional to the rows being sorted as well as RAM for active sorts, pages, workers and decoders. If the sort fails, verification cannot issue a receipt. See [verification costs](INTEGRITY.md#time-memory-and-s3-requests) for the separate scoped audit cache, progress storage and measurements.

`verify_all` reports completed versions. `verify_with_progress` also reports history, index and remaining block work. A progress callback can cancel a scan. Only a successful return yields a `VerificationReceipt` covering the snapshot, location and counts. This is a process-local result. It carries no portable signature or promise of continued availability. A malicious backend can serve valid bytes during verification and withhold them later. Callers must decide how many independent locations to require and when to recheck them.

## What the reference page proof covers

Verus checks the page validator and the ordered assembly of a full restore. A separate induction over the validated tree shows that every saved byte position belongs to exactly one leaf. Under the block and output contracts, every successful assembly step extends the correct prefix. See [mathematical proofs](PROOFS.md) for the exact statements, assumptions, mutation results and source code.

Slice splitting, authentication, decoding, worker routing and the concrete writer remain trust boundaries. An interrupted stream may have delivered bytes even when verification fails.

## Advanced rollback checks

Suppose a provider shows Monday's complete repository on Wednesday and hides all of Tuesday's publications, including their parity. Monday's files can be authentic, internally consistent and fully restorable. Neither a timestamp nor a full scan reveals the missing suffix.

An application that needs a lower bound can independently retain the last verified journal position (`Snapshot::to_bytes()`), including the repository identity, sequence and digest. Protect the reference itself against substitution and rollback. Use `open_read_only_since` or `open_since` to check that exact boundary and all visible successors. Refuse an unavailable or different boundary. This does not revalidate the earlier prefix or prove that the supplier disclosed every successor. Use a fresh full verification for the complete selected history.

A recipient can independently retain the last expected grant ordinal and call `require_through`. This checks all deliveries up to that ordinal. Later withheld deliveries remain invisible. Protect the ordinal as carefully as the owner's reference.

The optional low-level anchored workflow also reserves the signed successor externally. An anchored writer checks the location and reconciles the exact pending bytes. Its lease coordinates only callers using the same anchor. It is never required by `Repository::open`. The anchor grants no read authority.

<!-- end of offline chapter -->

For repository-specific material see the [API guide](README.md), [parity guide](PARITY.md), [V3 qualification](QUALIFICATION-v3.md) and [historical v1 record](GUARANTEES-v1.md).

## Dependencies and review scope

The [offline manual](README.md#offline-v3-manual) generates its Dependencies page from the locked Cargo graph. It lists all targets, the S3 feature and test dependencies. [Package rationale](scripts/manual/dependencies.json) is maintained separately from the versions.

Counts below deduplicate package name and version from `cargo tree --locked --target TARGET --prefix none --format '{p}'` with the indicated edge sets. They exclude this library. Native libraries and operating system APIs have separate provenance requirements.

| Target and options | Normal | Normal plus build | Including development |
| --- | ---: | ---: | ---: |
| macOS ARM64 | 20 | 69 | 73 |
| macOS ARM64 with S3 | 92 | 126 | 130 |
| Windows x64 MSVC | 22 | 71 | 75 |
| Windows x64 MSVC with S3 | 84 | 122 | 126 |
| Linux x86-64 GNU | 20 | 69 | 73 |
| Linux x86-64 GNU with S3 | 88 | 125 | 129 |

Format 3 enables the existing libc dependency on Linux for exclusive rename. Verify dependency advisories, native artifacts and redistribution notices again before shipping. The 0.6.0 working tree passed `cargo check --locked --all-targets --features s3` on macOS ARM64 with Rust 1.90.0. CI also checks the minimum compiler on Linux and scans the lockfile with RustSec.

## Qualification record

**Historical V2 measurements only.** See the [0.6 test record](QUALIFICATION-0.6.md) for the current build.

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
