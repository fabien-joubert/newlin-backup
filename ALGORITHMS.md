# Algorithms and complexity

The number of files alone cannot predict the cost of a backup. A million references to one block require one indexed block but a million logical block visits during full restoration. The bounds below describe the V3 implementation on valid inputs and the stated failure scenarios. They separate format limits from implementation choices.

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

**Point lookup.** Search runs from newest to oldest. At most `R × (h + 1)` page reads are needed for a cold lookup. Binary search costs O(log(f + 1)) comparisons per visited page. On a miss in the page cache, hashing, decryption and validation also process the whole page. A tree with L leaves and balanced fanout F has height about log base F of L. The actual bound uses h because occupancy varies. V3 limits h to 15 and R to 7 × 22. A point lookup needs one descent path plus configured caches. Transaction-local negative filters can reduce reads.

**Range scan.** Merge one sorted cursor per run. Each emitted key requires scanning the heads to find the minimum and advancing all matching cursors. The newest run wins ties. Work is O(E + R × K) for row visits and head comparisons, plus page processing and initial seeks. Cursor state is O(R × (h + 1) × A) bytes in the worst case, plus caches and the consumer's retained output. A scan can read old occurrences of a key that it emits only once.

**Lookup by name.** The current stream API materializes N entries, even if the first matches. Add N version lookups, N manifest decodes, the catalog range scan and O(N log(N + 1)) ordered-map comparisons for names. Each string comparison can inspect a common prefix. Entry storage takes O(N + S) in addition to the session. A known version ID bypasses that enumeration. Consequently one unreadable unrelated manifest can block a by-name restore.

## Ingest and publish

FastCDC 2020 scans each input independently, using a seeded rolling gear hash and different cut masks around the target. Minimum, target and maximum sizes are 256 KiB, 1 MiB and 4 MiB. The last block can be smaller and an empty stream produces none. With fixed limits, splitting and computing the content digest take O(B) work. A reader follows stored boundaries and never has to rediscover cuts.

1. For C block occurrences compute keyed plaintext IDs and consult the block table. Charge up to C point lookups plus transaction-local map lookups. A hit requires reading, decoding and comparing the candidate byte for byte. Repeated content can still cost Θ(B) decoded bytes.
2. Compress only new data, keeping a frame only on savings, then encrypt each new segment. For fixed codec settings account for input and output bytes. The U newly stored blocks consume the sum of their encoded lengths plus 40 bytes per encrypted segment. Add manifests, reference pages, indexes, journal records and optional protection separately.
3. Each occurrence needs a 120-byte reference. A full reference level spills after 512 rows. With aligned full groups the successive page counts decrease geometrically. Construction uses O((d + 1) × 512 × 120) bytes of unfinished rows per stream. Include a pack buffer up to 16 MiB, O(W × M) for active blocks and separate codec workspaces.
4. Insert rows in ordered pending maps. A flush occurs at 32,768 keys or publication. For a flush of a rows, ordered insertion costs O(a log(a + 1)) comparisons. Encrypt the sorted pages and append a run. Publishing also writes and reads back the new dependencies, then the signed root.

Every eight runs of one generation merge into a new immutable run. With F flushes, a surviving row can pass through at most O(log base 8 of F) merge levels, bounded by the generation limit. For Q total rows flushed, aggregate merge work is O(Q × (1 + log base 8 of F)) row visits with fixed eight-way merging. A single carry through multiple levels can rewrite Θ(Q) rows. Old runs remain stored. A small late backup can therefore have high latency and high temporary storage growth.

Tree traversal also sorts children within each directory. A directory with a children takes O(a log(a + 1)) name comparisons. Lists of unvisited siblings on the active path remain in memory. An input stream set requires checking names for uniqueness. Peak memory for a full backup also includes pending index maps, caches, filters, directory changes and metadata. A bound on block buffers alone cannot bound the entire process.

## Restore and verify

For a known version, add one version lookup, the manifest, reference pages and C block visits. Traversal costs O(C + P + B) for valid reference rows, pages and decoded content at fixed codec limits, plus the actual encoded bytes fetched. A nonempty output requires Ω(B) work. Adjacent segments in one pack may share a range request. Stores implementing range reads via full fetches can transfer an entire pack each time.

A streaming decoder holds the descent stack, the current block stripe and the stripe being prepared. Working space is O((d + 1) × 512 × 120 + W × M) plus manifest metadata, index caches, I/O and codec buffers. A caller collecting the output adds B bytes. For a positional read replace C and B by the intersected blocks and their full decoded sizes, plus the selected tree paths. Even a one-byte read can require a full block.

**Restricted reads.** One delivery requires the mailbox and its signed publication. For G capabilities the payload is `112 × G` bytes with G at most 1,024. Decapsulation has fixed parameters. Listing or linearly selecting an ID costs O(G) and retaining the delivery costs O(G) space. Add the selected manifest and content costs. Requiring a prefix of t grants authenticates t deliveries.

**Strict verification.** Sum the journal walk, visits to every change tree and current index, all recorded pack bytes, all delivery checks, catalog resolution and complete restores of every version. Add the work for any remaining block rows. Reused content still contributes to the logical sum B. For each block occurrence the implementation searches a sorted proof table of at most 2^20 entries, then uses paged lookups for the tail. It can revisit packs. The count of distinct physical objects alone is insufficient.

The verifier caches up to four ciphertext packs. Its proof table retains two 32-byte values per row and one coverage bit per row (64 MiB plus 128 KiB at capacity, excluding allocation overhead). Add pending snapshot headers, names for the current snapshot, page caches, work queues and codec buffers. Repair and strict verification have different costs and success conditions.

## Compare backups

The [comparison API](DIFF.md) reads existing V3 data. Indexes used to align files and group snapshots live only for the call.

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

A dense construction or inversion of a k by k matrix costs O(k³) field operations and O(k²) space using elimination. With r additional rows, generator setup also costs O(r × k²). The implementation reconstructs basis vectors to obtain the desired coefficients. Its dimensions are bounded by 20 inputs and four check rows. It first validates candidate objects, then rereads the selected contributors. One output unit, input buffers, the extracted object and small coefficient tables suffice for that step. Multiple damaged objects can cause repeated passes.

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
