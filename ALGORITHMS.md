# Algorithms and complexity

The number of files alone cannot predict the cost of a backup. A million references to one block require one indexed block but a million logical block visits during full restoration. The bounds below describe the V4 implementation on valid inputs and the stated failure scenarios. They separate format limits from implementation choices.

## Cost model

Count total CPU work, peak auxiliary memory, stored payload bytes and object operations separately. A byte copy, a fixed-width comparison and a GF(256) operation cost constant time per element. Use fixed algorithms and bounded codec settings. Include the bytes processed even when one object request suffices. Exclude network latency, external retries, provider replication, filesystem allocation and caller-owned input and output buffers. Treat a configured worker count as a multiplier on live buffers, not a guaranteed speedup.

| Symbol | Meaning within the operation |
| --- | --- |
| J, D | Journal publications and names visited during discovery |
| N, S | Entries in a selected backup and bytes of their retained names |
| B, C, U | Logical content bytes, block occurrences and distinct new blocks |
| R, h, f | Search runs in one table, maximum page height and maximum rows per page |
| P, E, K | Pages visited, physical rows scanned and distinct keys emitted |
| M, A | Maximum decoded block (4 MiB) and page payload limit (65,408 bytes) |
| W, d | Concurrent block slots and reference depth (0 through 8) |

When a bound uses a variable such as height, it shows the work up to the format limit. This makes the difference between one page and many pages visible. Add the cost of decoding the actual bytes of visited objects to counts of comparisons or I/O.

## Open and search

**Discovery.** An autonomous open on a healthy store enumerates names and validates J signed roots in sequence. It performs Θ(J) root validations and reads, plus discovery and a bounded number of bootstrap and successor checks. With T total bytes in those roots the work is O(D + J + T) for a linear listing. A disk scan visits directory entries. S3 uses paginated prefix listings. Count those requests separately. No historical root array is required. The preceding digest, one root, its parsed directory and a listing buffer suffice on a healthy store. Password unlock adds one fixed Argon2id invocation with a 64 MiB memory setting.

**Point lookup.** Search runs from newest to oldest. At most `R × (h + 1)` page reads are needed for a cold lookup. Binary search costs O(log(f + 1)) comparisons per visited page. On a miss in the page cache, hashing, decryption and validation also process the whole page. A tree with L leaves and balanced fanout F has height about log base F of L. The actual bound uses h because occupancy varies. V4 limits h to 15 and R to 7 × 22. A point lookup needs one descent path plus configured caches. Transaction-local negative filters can reduce reads.

**Range scan.** Merge one sorted cursor per run. Each emitted key requires scanning the heads to find the minimum and advancing all matching cursors. The newest run wins ties. Work is O(E + R × K) for row visits and head comparisons, plus page processing and initial seeks. Cursor state is O(R × (h + 1) × A) bytes in the worst case, plus caches and the consumer's retained output. A scan can read old occurrences of a key that it emits only once.

**Full validation by stream name.** `restore((id, name), writer)` validates every manifest before writing the first byte. Previously it built both the complete entry vector and an ordered name map. It now retains the map and one matching version ID. It avoids N entry copies and a second copy of S name bytes. Both paths take O(N + S) auxiliary space, N version lookups, N manifest decodes, a catalog range scan and O(N log(N + 1)) name comparisons. An unreadable unrelated manifest still prevents a complete validation. For indexed selection use [snapshot navigation](NAVIGATION.md). A known version ID bypasses enumeration.

## Restore planning

A [dry run](PREVIEW.md#costs-and-limits) adds O(n) allocation calculations and O(L) path processing for n prepared entries with L path bytes. Tree validation reuses the bounded sort below. Fast mode can replace the V4 manifest scan with authenticated index pages. A late index error can cost both scans. Full mode adds the decoding work of a restore. A resumed pass can repeat sorting and decoding even when it replays every previous response locally.

## Tree restore and name resolution

Let n count entries, f files, L UTF-8 path bytes and B logical file bytes. The earlier tree restore retained an ordered name map and a vector in O(n + L) memory. The public `entries` call still does. [Automatic restoration](NAMING.md) now reads every selected V4 manifest and sorts by parent components and basename, with an additional marker for each directory. It checks all ranks, membership, parent precedence, names and the total before creating the destination. Replaying the same ordered rows permits a depth-first walk with a stack limited by the V4 depth bound. Directory times are applied on exit.

- Sorting takes O(n log(n + 1)) comparisons under fixed V4 path limits. Encrypted runs occupy O(n + L) peak scratch space. Cumulative writes can span multiple merge passes. The sort, shared pending queues and active batch each have a separate accounting budget of `metadata_bytes` (default 16 MiB, minimum 16 KiB). Merge heads, per-level state, I/O, allocation overhead, cache pages, parity incidents and caller-owned results are separate. This is not a process memory cap.
- The normal path opens n manifests to prepare the catalog and another f to restore content. Extraction shares a pinned version index across files and checks each reopened manifest against the validated entry before decoding. Index reads, caches, damage and recovery affect request counts. The local S3 test observed 31 and 931 manifest ranges for snapshots of those sizes. Replaying the prepared catalog alone transferred zero bytes in both cases. In a separate three-file fixture, both the original spelling and an injected collision used four object reads and nine ranges, totaling 3,550 bytes in each run. File verification still costs O(B) decoding plus per-file work. A late exclusive-create refusal may require staging again.
- The name resolver makes O(n + A) local attempts for A additional candidates. It caps common suffix probes then uses an advancing counter. For r planned attempts and k entries per full batch, the report adds O(⌈r/k⌉) synchronization calls with full batches. Directory boundaries, retries and the byte limit can force smaller batches and up to O(r) calls. The report grows with the sum of attempted path lengths.
- If the sort cannot spill, the default is to stop. With `allow_rescans`, selecting m records per pass can take O(n × ⌈n/m⌉) visits for similarly sized records, for validation and again for installation. This can be very expensive on S3. An authentication failure always stops restoration. Pending local collisions and directory mappings cannot be recovered by scanning the source. If their queue cannot fit or spill, the operation stops safely.
- Two synthetic two-million-entry layouts exercised sorting and replay, without creating two million host files. The flat case used at most 4,194,242 accounted batch bytes and wrote 919,675,680 cumulative encrypted bytes. The 2,000-directory case reached 4,194,276 batch bytes and 1,117,959,993 cumulative bytes. The separate real snapshot test below exercises the manifest scan.

On the real two-million-entry V4 fixture, validation and replay of the tree catalog took one source scan. The largest accounted sort batch used 4,194,302 bytes under a 4 MiB limit. Temporary writes totaled 923,130,837 bytes including merges. This run used the default read cache. It verified the restore order and the 300,000 children in the large subdirectory without installing two million files on the host. A separate complete audit verified all 2,000,000 versions.

## Resuming a tree

For [resume_tree](RESTORE.md#resume-an-interrupted-tree), let n count selected entries, w the largest sibling group, m the files still to install, H the local bytes hashed including attempted aliases and D the bytes decoded for installation. A fresh restore decodes every file. Resume keeps the O(n log(n + 1)) catalog sort and adds O(H + D) byte work and expected O(n + A) local name and identity checks for A additional attempts. Every pass rechecks the selection and destination. Changed names can add local reads even on a complete tree.

With ordinary scratch storage and a healthy backend, preparation reads n manifests. Each private sort row and deferred entry carries an additional 32-byte digest. The writer normally reopens m manifests and fetches only their required content. Parity, explicit rescans and retries can add work. A repeated local S3 test with three files including a suffix collision needed three object reads and three manifest ranges (2,018 bytes) to reuse all files. The corresponding fresh restore used four object reads and nine ranges (3,550 bytes). Neither issued a LIST or a write. These are fixture observations, not billing bounds.

The local hash buffer uses 128 KiB. Sets of filesystem identities for current siblings and top-level directories take O(w) additional memory outside the sort budget. A single flat directory can therefore require O(n) identities. Resume synchronizes new renames one at a time to establish distinct destinations before testing the next candidate. The existing tree API retains its batching policy.

## Checking a restored tree

[Read-back verification](RESTORE.md#verify-a-restored-folder) reuses the authenticated restore sort, the external file reader and the file diff engine. Let n be the number of snapshot entries, d the number of observed disk entries, w the maximum directory width, r the number of confirmed renames, L the local bytes in paired files and B their saved plaintext bytes. With bounded path lengths and ordinary encrypted scratch, the catalog needs O(n log(n + 1)) comparisons. Exact sibling sets add O((n + d) log(w + 2)) comparisons. The plan handle adds O(n log(r + 2)) lookups. Blocked subtrees can add O(n log(n + 1)) work. A name is consumed once, so a filesystem alias cannot satisfy two entries.

Fast adds O(L) byte work with a reusable 64 KiB buffer. On a healthy repository this pass normally reads n manifest ranges plus index lookups and no file payloads. Verify adds O(L + B) byte work with bounded diff buffers. Each paired file starts a separate comparison, reopens its version and fetches required blocks. Deduplicated versions can repeat block reads. Both modes repeat catalog validation even after a successful installation. Recovery, explicit rescans, retries and backend caching change request counts.

Memory includes the catalog batch and merge buffers, O(w) sibling names, O(r) retained path pairs, pending inaccessible directory IDs, diagnostics and the active traversal of disk-only subtrees. In the worst case the local sets can use O(n + d) space. A flat folder with millions of files still needs one set of names. The catalog byte limit applies to sort batches only. Encrypted runs can require O(n) scratch space at fixed path bounds.

## Snapshot navigation

`snapshot_info` and the list of snapshot headers do not open entry manifests. The older `entries` API retains a vector and a separate ordered name map for one snapshot. It never needs all raw manifests in memory at once. For two million entries with 64-byte average names, two copies of the names and two 32-byte IDs already account for 384,000,000 bytes. Vector slots, timestamps, tree nodes, allocator overhead and caches add to that estimate. On a cold S3 view, the inventory alone needs two million manifest range reads, plus V4 index requests. A named stream restore opens the selected manifest again. Tree restore validates the full catalog using a bounded external sort. A previously known version has always bypassed the inventory.

For [snapshot navigation](NAVIGATION.md), let H be the page height including the leaf, L the number of pages covering a directory and k its returned children. Costs below assume a valid signed index, full rights, fixed page and path bounds, and an open view. Count journal authentication, V4 index probes, damage and recovery separately.

| Operation | Original inventory route | Authenticated path index |
| --- | --- | --- |
| Resolve one path | N version lookups, N manifests, O(N log(N + 1)) name comparisons | O(H) navigation pages, O(log(N + 1)) for a balanced tree |
| Restore B bytes | Inventory if selecting by name, then decode | O(H) pages, catalog and version lookups, one manifest and O(B) payload work at fixed codec limits |
| List k children | Inventory and filter | O(H + L) pages and O(k) results, zero manifest reads by default |
| Walk the snapshot | O(N + S) retained entry data and N manifests | O(N + S) work over the pages, one descent stack of at most 24 pages and bounded buffers |
| Check listed manifests | Global on the old route | k catalog and version probes and k manifest opens in addition to the selected pages |

The view authenticates the header, follows the journal back to the original publication when needed and probes at most 32 root slots. An older publication can require one journal read per intervening position plus its own. A healthy new index normally requires two root probes including the first empty slot. The view caches up to four decrypted pages. Each uncached page uses one ranged GET on S3. A custom store implementing `range` by whole-object reads may fetch up to 4 MiB per navigation page. A new request after a pause seeks again. Repeating very small pages adds O(H) work per request.

On ingest the writer passes metadata directly to the sorter. A directory contributes a parent marker that sorts immediately before its children. The merge checks that each required marker exists, that the parent rank precedes the child and that names are unique across runs. Repeated grants for a version are collapsed within the authorized view. The sorter uses O(N log(N + 1)) comparisons and O(N + S) temporary space. With R initial runs, groups of eight take O(1 + log₈ R) merge passes. At most eight input streams and one output are open during a merge. Each temporary run uses an independent random key and authenticated record positions. Record comparisons can examine long common prefixes.

With no scratch space, keep a bounded prefix in a maximum heap, advance by the full logical sort key including rank and repeat. For K comparable records per batch this can require O(N × ⌈N/K⌉) manifest reads and O(log(K + 1)) heap work per candidate. At two million entries and 100,000 per batch this can reach 40 million manifest reads. Rebuilding an absent index with scratch normally needs one manifest scan. A missing proof can also require a second, tolerant search for a recovery candidate. Each unindexed page request can repeat the scan. Restricted readers pay these costs over selected grant capabilities, retaining the selected delivery positions and at most one authenticated envelope per scan step.

The sort budget excludes fixed I/O buffers, merge heads, navigation pages, V4 caches, caller-owned results, incident reports and the existing backup source traversal. One snapshot's index occupies O(N + S) extra storage. Its version IDs alone cost 64,000,000 bytes at two million entries. New encrypted pages are grouped into create-only objects and read back. The root is published last. Neither parity generation nor a full integrity scan becomes sublinear.

### Navigation measurements

The S3 loopback test uses a folder of 30 three-byte files and either zero or 900 unrelated empty files. The counts below exclude repository opening and include cold snapshot selection. The new route includes a probe for the first unused root slot. These are HTTP response body bytes, excluding headers, in one local run. Page boundaries and cache state affect the figures.

| Snapshot entries | Original inventory GETs | Inventory bytes | Indexed folder GETs | Indexed folder bytes | Manifest reads for listing |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 31 | 34 | 17,688 | 4 | 5,426 | 0 |
| 931 | 938 | 423,415 | 6 | 154,235 | 0 |

For 931 entries, selection took three GETs. Listing then fetched three navigation ranges totaling 92,370 bytes. Optional checks read exactly 30 manifests. Restoring one of those files from a new view needed two pack ranges, one for its manifest and one for its block, plus navigation and V4 metadata. No measured query listed objects or wrote data. These figures do not predict provider latency or the bill for a larger repository.

Reproduce with `cargo test --release --locked --features s3 --lib navigation_request_bounds -- --nocapture`. Run `sh scripts/check-navigation-scale.sh` for a separate, local disk test. It creates a single snapshot of two million logical V4 entries and runs the reader in a fresh process. The test driver feeds tree entries directly to the real transaction to avoid creating two million host files. The older protected-history fixture creates twenty snapshots of 100,000 streams each and measures a different workload. Reduced tests run on pull requests. The full single-snapshot test runs on demand and is mandatory on the exact tagged commit before publication.

### Single-snapshot disk run

One release-profile run on macOS with Rust 1.95.0 wrote 2,000,000 logical tree entries, including one directory with 300,000 children. File payloads are eight bytes each with 1,024 possible values. The test visits files in reverse logical order after the parent and uses a 4 MiB sort budget. Parity is off. These timings describe one machine and its filesystem cache. They are separate from the S3 measurements.

| Stage | Observed result |
| --- | --- |
| Write the V4 transaction and navigation index | 327.65 s, 12,778 objects, 1,598,767,590 stored bytes including the V4 data |
| External metadata sort | 4,194,258 peak accounted batch bytes, 923,130,573 cumulative encrypted scratch bytes written, zero extra manifest scans |
| Fresh reader process | 9,535,488 bytes peak resident memory (9.09 MiB) from macOS `/usr/bin/time -l` |
| Indexed queries after reopening | 4.46 s for three complete sample file restores, an absent path, an ordered walk of all entries with a stop at 417 and a resumed walk, and the 300,000-child listing with a page size change |

The reader checks names and sizes against a generated oracle as they arrive. It does not collect the walk in a vector or read every file body. The time excludes initial opening and generating the data. A fresh process does not guarantee cold OS caches. The test exercises real manifests, encryption and storage. It does not time operating-system enumeration, two million unique payloads or a complete byte-level verification. The measured process peak and the earlier 384 MB estimate describe different workloads and are not a measured reduction ratio.

## Ingest and publish

FastCDC 2020 scans each input independently, using a seeded rolling gear hash and different cut masks around the target. Minimum, target and maximum sizes are 256 KiB, 1 MiB and 4 MiB. The last block can be smaller and an empty stream produces none. With fixed limits, splitting and computing the content digest take O(B) work. A reader follows stored boundaries and never has to rediscover cuts.

1. For C block occurrences compute keyed plaintext IDs and consult the block table. Charge up to C point lookups plus transaction-local map lookups. A hit requires reading, decoding and comparing the candidate byte for byte. Repeated content can still cost Θ(B) decoded bytes.
2. Compress only new data, keeping a frame only on savings, then encrypt each new segment. For fixed codec settings account for input and output bytes. The U newly stored blocks consume the sum of their encoded lengths plus 40 bytes per encrypted segment. Add manifests, reference pages, indexes, journal records and optional protection separately.
3. Each occurrence needs a 120-byte reference. A full reference level spills after 512 rows. With aligned full groups the successive page counts decrease geometrically. Construction uses O((d + 1) × 512 × 120) bytes of unfinished rows per stream. Include a pack buffer up to 16 MiB, O(W × M) for active blocks and separate codec workspaces.
4. Insert rows in ordered pending maps. A flush occurs at 32,768 keys or publication. For a flush of a rows, ordered insertion costs O(a log(a + 1)) comparisons. Encrypt the sorted pages and append a run. Publishing also writes and reads back the new dependencies, then the signed root.

Every eight runs of one generation merge into a new immutable run. With F flushes, a surviving row can pass through at most O(log base 8 of F) merge levels, bounded by the generation limit. For Q total rows flushed, aggregate merge work is O(Q × (1 + log base 8 of F)) row visits with fixed eight-way merging. A single carry through multiple levels can rewrite Θ(Q) rows. Old runs remain stored. A small late backup can therefore have high latency and high temporary storage growth.

Tree traversal also sorts children within each directory. A directory with a children takes O(a log(a + 1)) name comparisons. Lists of unvisited siblings on the active path remain in memory. An input stream set requires checking names for uniqueness. Peak memory for a full backup also includes pending index maps, caches, filters, directory changes and metadata. A bound on block buffers alone cannot bound the entire process.

## Source diagnostics

For n observed entries, L total path bytes and B bytes read, standalone [source diagnosis](ARCHITECTURE.md#diagnosing-a-source) takes O(n + L + B) work excluding filesystem latency and the callback. It opens each reachable regular file once and checks for EOF. Directory entries stream without sorting. The scanner keeps a 128 KiB read buffer, the active path and one directory iterator per active level. A descriptor limit can make a deep subtree unreadable. The library stores counters instead of a list of all problems.

Checked backup consumes the same reads for chunking and publication. Add the normal per-directory sort and backup costs for the processed prefix. After the first issue the remaining source is inspected locally. A rejected operation can have incurred storage and transfer costs for objects staged earlier. A separate diagnostic followed by backup costs two walks. The diagnostic alone issues zero S3 object requests.

## Restore and verify

For a known version, add one version lookup, the manifest, reference pages and C block visits. Traversal costs O(C + P + B) for valid reference rows, pages and decoded content at fixed codec limits, plus the actual encoded bytes fetched. A nonempty output requires Ω(B) work. Adjacent segments in one pack may share a range request. Stores implementing range reads via full fetches can transfer an entire pack each time.

A streaming decoder holds the descent stack, the current block stripe and the stripe being prepared. Working space is O((d + 1) × 512 × 120 + W × M) plus manifest metadata, index caches, I/O and codec buffers. A caller collecting the output adds B bytes. For a positional read replace C and B by the intersected blocks and their full decoded sizes, plus the selected tree paths. Even a one-byte read can require a full block.

**Restricted reads.** One delivery requires the mailbox and its signed publication. For G capabilities the payload is `112 × G` bytes with G at most 1,024. Decapsulation has fixed parameters. Listing or linearly selecting an ID costs O(G) and retaining the delivery costs O(G) space. Add the selected manifest and content costs. Requiring a prefix of t grants authenticates t deliveries.

**Strict verification.** Sum the journal walk, visits to every change tree and current index, all recorded pack bytes, all delivery checks, catalog resolution and complete restores of every version. Add the work for any remaining block rows. Reused content still contributes to the logical sum B. For each block occurrence the implementation searches a sorted proof table of at most 2^20 entries, then uses paged lookups for the tail. It can revisit packs. The count of distinct physical objects alone is insufficient.

The verifier caches up to four ciphertext packs. Its proof table retains two 32-byte values per row and one coverage bit per row (64 MiB plus 128 KiB at capacity, excluding allocation overhead). The overflow cache retains up to 16,384 additional exact proofs. A lookup can avoid a repeated probe only when the reference matches. The final sweep checks every remaining row. Add page caches, work queues and codec buffers.

A bounded sort groups the version index by physical manifest location. A second join matches catalog ranks to manifest membership using the full snapshot identity. The name sort checks duplicate names and parent order. For V versions and E entries these operations add O(V log(V + 1) + E log(E + 1)) comparisons at fixed name limits, with encrypted temporary runs above 16 MiB per batch. This removes the old per-entry version lookup and the second manifest decode. See [verification costs](INTEGRITY.md) for historical runs, recovery, sampling, scratch space and S3 traffic.

## Compare backups

The [comparison API](DIFF.md) reads existing V4 data. Indexes used to align files and group snapshots live only for the call.

**Files.** Compare n and m bytes from two forward-only streams. Skip equal prefixes. On a mismatch, search outward in two L-byte windows (currently 16 KiB). Try short shifts and use eight-byte sequences as anchors. Each side keeps one candidate position per bucket. Confirm the bytes of a candidate before accepting a match. Collisions can widen an edit. They cannot establish equality. Repeated bytes may admit several valid alignments.

Each search step tests a fixed number of bounded candidates. A hit at distance k consumes at least k bytes across the two inputs. If the windows fail to align, advance by half a window on the longer side, or finish the short tails after checking their common suffix. The windows slide without rescanning the underlying files. Total comparison work is O(n + m) for fixed L, including highly repetitive data. Two double buffers and two position tables take O(L) space. Add the two input pipelines, bounded transfer buffers, decoding, recovery reports and any data retained by the visitor. Storing K edit descriptors costs O(K). Retaining all changed bytes can cost O(n + m).

**Snapshots.** For N entries and S bytes of names across both inputs, scan catalog rows and resolve each manifest. Ordered maps for exact names, content counts and changed paths use O(N log(N + 1)) key comparisons and O(N + S) working space. Add index probes, string comparisons and metadata hashing. Fast mode skips file payloads on healthy stores. Verification adds a complete restore to a sink for each entry, including unmatched entries.

**Histories.** Compute an in-memory digest per snapshot in name order. Include snapshot kind, entry kind, length-delimited UTF-8 name, logical size and manifest digest. Compare timestamps and metadata outside that grouping. For H snapshots add O(H log(H + 1)) comparisons and O(H) group and rank storage to the sum of the inventory costs. Owner views retain one snapshot inventory at a time. Scoped readers group entries across their selected deliveries and retain those visible entries and IDs. A damaged catalog can require scanning surviving branches and tracking visited pages. Count diagnostics, caches, repair work and actual bytes read separately.

## Reed–Solomon groups

Consider a new group of k data units of lengths `s[i]`, with `1 <= k <= 20`. Let `L = max(s[i])`, `Bgroup = sum(s[i])` and `r = ceil(k × p / 100)` for an active percentage p. Count positions in a group, including bundled metadata. The [wire format](FORMAT.md#optional-protection-records) defines the matrix.

| Quantity | Bound or exact value |
| --- | --- |
| Additional check payload | `r × L` bytes, before catalog and bootstrap copies |
| Extra fraction for this group | `r × L / Bgroup` |
| Encoding work on payload | Θ(r × Bgroup) for the incremental column loop, plus zeroing r × L bytes |
| Encoding buffers | r × L output bytes plus one input object and coefficient tables |
| Recover one data unit | Validate survivors, then O(k × L) byte operations for one decoded row |
| Recoverable identified erasures | At most r missing or unusable positions among data **and** checks |

The earlier implementation used the codec to reconstruct basis vectors. Dense inversion costs O(k³) field operations and O(k²) space. The [verified interpolation algorithm](PARITY-PROOF.md) now constructs one row in Θ(k²) field operations and O(k) coefficient space. Setting up r encoding rows takes Θ(r × k²) work and O(r × k) coefficient space. The format bounds k at 20 and r at four. Generation and recovery share a single read-only 64 KiB multiplication table computed at compile time. Each input byte costs one table lookup and one XOR.

The reader first validates candidate objects, then rereads the selected contributors. For U objects in other units, this costs at most 2U object loads in one group, excluding retries, replicas and catalog discovery. A load can involve more than one storage request. One output unit, input buffers, the extracted object and the row suffice for that step. Multiple damaged objects can cause repeated passes.

At 10 percent, one data unit requires one equally long check. Twenty equal data units require two. Unequal lengths increase the relative overhead. For multiple groups divide the sum of check bytes by the sum of data bytes. Do not average percentages. Retained stronger protection, immutable prior pages, catalog copies and abandoned writes all affect occupied space.

Finding a group can cost more than decoding it. A targeted lookup may scan every protection page, retaining visited IDs for cycle detection. For Z pages and T descriptor bytes this costs O(T + Z log(Z + 1)) work with an ordered set, and O(Z) IDs plus one decoded page. A complete catalog also holds a map of protected members, with O(n log(n + 1)) insertion work and O(n) entries for n objects. Constructing new groups sorts units by length. A backup with no damage need not decode the entire protection catalog to restore a healthy file.

## Historical protection search

Consider one damaged object, J journal positions and Z distinct protection pages on an authenticated history. A position has four rates and five directory replicas per rate. Try at most 20 directory names per position. Each page has five replicas. The reader remembers page IDs by rate to avoid revisiting shared suffixes while enforcing the correct threshold.

For an intact journal, the main backward search takes O(J + Z) logical discovery reads, excluding object reconstruction and auxiliary listing operations. Retaining visited IDs costs O(Z) space. Ordered sets add logarithmic lookup work. Add the bytes parsed, the cost of proving any later catalog covers an older pin, prior incidents and any recovery needed for the journal itself. Searching for multiple damaged objects can repeat the walk. The default has no arbitrary depth limit.

## Inventory and extraction

Let V count distinct candidate versions, P authenticated index pages, E visited index rows and S retained metadata bytes. The inventory stores O(V + P) entries plus S, capabilities, position hints, provenance and diagnostics. With ordered maps the row work is O(E log(V + P + 2)) plus page decoding, manifest reads, journal discovery and reconstruction. Missing pages or links can cause repeated searches. A scoped inventory through position J probes at most J mailbox names, including holes, plus the checks on delivered capabilities.

For selected versions with total logical size B, successful extraction writes B bytes and requires at least Ω(B) work. Add the restore cost of each version, including repeated decoding of shared blocks. A single file is staged at a time. Installed files still occupy their full individual lengths. Do not size the destination from the compressed or deduplicated repository size.

## Incremental protection

Assume one new protection page per backup, a stable rate, no retries and an intact history. Count only successful reads of pre-existing protection pages. A complete walk before each of n appends reads 0 + 1 + … + (n − 1) = n(n − 1)/2 pages. A complete warm index checks the previous tail once per append after the first.

![Ten protected appends read 45 old pages with full rescans and nine with a complete warm index.](scripts/manual/figures/algorithms.svg "Cumulative reads of old pages at a stable rate.")

| Protected appends | Full walks | Complete warm index |
| ---: | ---: | ---: |
| 10 | 45 | 9 |
| 1,000 | 499,500 | 999 |
| 10,000 | 49,995,000 | 9,999 |

These are theoretical counts. They exclude directory probes, journal reads, listing, fresh page publication and readback, retries, local cache I/O, data processing and parity encoding. The reduction from Θ(n²) to Θ(n) applies to these historical page reads. Reopening from scratch after each backup can still cost Θ(n²) cumulative journal validations.

The index retains one fixed-size row per protected object and a summary of costs, genesis and signed directory identity. For U protected objects it needs O(U) slots. Hash lookup is expected constant time under uniform hashing. Resizing reindexes existing rows and counts both arrays against the configured allocation limit. If the limit precludes a complete index, scan all Z historical pages once for the pending set of new objects. Count the O(Z) visited IDs and the new inventory separately from the index budget.

An explicitly enabled local cache can serve encrypted historical pages during a rebuild. A cold process may still read O(Z) local pages. Rechecking a tail, changing rates or retrying a prior position can require repository reads. A higher rate can also require encoding more checks for old groups. See [writer configuration](PARITY.md#configure-the-writer-cache) and [inspection scope](PARITY.md#inspect-physical-protection).
