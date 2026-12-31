# Verify integrity

Start with the question you need to answer. If you have a version ID, checking that file avoids scanning unrelated manifests. If you need evidence about every saved version, select the repository. Open a read-only view with the usual credentials. No service, external checkpoint or format change is required.

![A missing middle block is reconstructed and the ordered file is authenticated while the source stays damaged.](scripts/manual/figures/integrity.svg "Three checks of the same file. Each answers a different question.")

## Check one file

```rust,no_run
use steady_backup::{audit::*, *};
use std::io::Result;

fn check(repo: &Repository<Disk>, version: Id) -> Result<()> {
    let report = repo.audit(AuditTarget::File(version), AuditOptions::default())?;
    println!("{:?}  {:?}  {} bytes",
        report.status, report.originals, report.logical_bytes);
    if report.status != AuditStatus::Complete {
        let options = AuditOptions {
            level: AuditLevel::Recoverability,
            ..Default::default()
        };
        let retry = repo.audit(AuditTarget::File(version), options)?;
        println!("{:?}  {:?}  {:?}",
            retry.status, retry.originals, retry.restoration);
    }
    Ok(())
}
```

An outer error rejects the request or the evidence context, for example a mismatched progress directory. A returned report can be incomplete. Read `status` first, then `originals`, `opening`, `first_damage`, `recovery` and `parity`. The signed position and storage identity limit every conclusion to the selected view and copy.

| Example for a nine-byte file | Status | Originals | Recovery | Completed bytes |
| --- | --- | --- | --- | --- |
| Structure, missing data outside the manifest | Complete | Checked | NotAttempted | 0 |
| Integrity, missing pack | Incomplete | Damaged | NotAttempted | 0 |
| Recoverability, missing pack rebuilt and verified | Complete | Damaged | Verified | 9 |
| Recoverability, access denied | Incomplete | Inconclusive | SearchIncomplete | 0 |
| Progress saved before the final digest | Paused | Inconclusive | NotAttempted | 0 |

`Checked` applies to the evidence selected by the target and level. `Complete` means the traversal finished. A parity inspection can finish with damaged units or a protection gap. `logical_complete` separates successful logical verification from a subsequent failed parity inspection. A failed parity phase withholds `Verified` even when `logical_complete` is true. Follow the individual incidents to distinguish a reread, a replica and a reconstruction. An unsuccessful search covers only accessible sources. Permission and transport failures leave the affected evidence unresolved.

Only a successful call to `verify_all` or `verify_with_progress` returns a strict `VerificationReceipt` for the original V3 data at that location. An audit, including one that completes after reconstruction, returns a diagnostic report. Neither operation modifies the source. See the [proofs for verdicts, resume and sampling](AUDIT-PROOF.md).

## Choose a level and a target

**Structure** checks authenticated descriptions, bounds and links. A bit flip confined to payload bytes can pass. **Integrity** is the default. It checks the original evidence described below. An unavailable original leaves recovery undecided. **Recoverability** also uses authorized protection when necessary and reapplies the target's validation. It cannot cover missing keys, excessive losses or unexamined dependencies.

| Target | Structure | Integrity adds |
| --- | --- | --- |
| `Block(id)` | Resolve one distinct block index row and its physical extent. `visit_blocks` enumerates IDs. | Authenticate, decompress and check the keyed identity. Adjacent bytes in the pack remain outside scope. |
| `FileBlock { version, offset }` | Resolve one manifest and the reference path containing this zero-based byte. EOF and empty files have no such block. | Check the complete touched block and its logical length. An owner also checks its exact deduplication reference. |
| `File(version)` | Validate the version capability, manifest, metadata and every reference page and extent. | Decode every block in order. Match each length, the total length and the final V3 file digest. A successful full check establishes bit-for-bit recoverability of the saved bytes at inspection time. |
| `Snapshot(id)` | Check the full ID, catalog ranks, membership, types, unique names, earlier parents and references. | Verify every member's complete stream. Other snapshots and standalone versions remain outside scope. |
| `Metadata` | Match every catalog rank to an authenticated manifest, including the inverse membership check. Validate the reference trees of standalone versions too. | Cross-check current indexes, historical pages, journal changes, inventories and grant deliveries. File payloads remain outside scope. |
| `Indexes` | Traverse the five V3 search tables, including superseded run roots. Check page authentication, bounds, order and record shapes. | Compare every current row to the latest signed change in publication and delta order. Reject missing, extra or divergent rows. Historical checkpoints are checked for readability and structure. The equality join is at the selected head. |
| `Navigation(id)` | Check the selected optional navigation generation, its signature, page tree and count. | Resolve ranks and compare manifest entries. A missing optional projection does not invalidate V3. Rebuild it separately if needed. |
| `Journal` | Walk backwards from the exact selected digest to genesis. Check signatures, predecessor links, sequences and private roots. | Check change trees, inventory pages and committed deliveries. Pack payloads require a separate check. |
| `Parity` | Discover a signed directory, follow its page chain, reject duplicate members and check group geometry, head binding and policy coverage. | Inspect redundant copies, object lengths, digests and surviving units. Inspect the selected directory, including stronger inherited groups. |
| `Repository` | Cover the signed history, historical views, current metadata and declared protection through the selected publication. | Combine journal, index and physical pack checks with every version, standalone data, grants, ordered file digests, remaining block rows and a separate parity inspection. Optional navigation and physical listing have independent targets. |

A restricted `Reader::audit(ordinal, target, level)` checks the signed grant first. The reader can check an authorized file, a block by file offset or the metadata of that grant. Global deduplication IDs, owner indexes, ungranted names and owner parity remain unavailable. A missing grant cannot prove that no later grant exists.

## Verify the protection itself

For each group let m be the number of valid check units and e the number of unavailable data units. The reported margin is m − e. A virtual unit can pack several metadata objects. Losing two objects in one unit costs one unit. Losing the same number in separate units can exhaust protection. A nonnegative margin still requires usable descriptions, keys and a working decoder.

For `Parity` and unsampled `Repository`, `Recoverability` recomputes **every** declared Reed–Solomon check, including additional checks retained from an older, stronger policy. The encoder streams authenticated objects in the declared order with V3 padding. It attempts to reconstruct missing inputs. It compares generated lengths, digests and available check bytes. This detects a wrong check whose recorded digest matches its stored bytes. Missing checks remain incidents even when regenerated in memory. An unavailable input can leave the recalculation incomplete.

Set `simulate_loss` at this level to hide the first data unit of each intact group from the decoder. The test rejects a request for any hidden member and compares the decoded bytes with the authenticated original. The source remains untouched. `simulated_groups` counts successful exercises. Real damage and skipped groups are separate from synthetic losses. Other erasure patterns and simultaneous outages remain untested.

## Spread reads across runs

```rust,no_run
use steady_backup::{audit::*, store::*, *};
use std::{io::Result, path::Path};

fn next_pass<S: ReadStore>(repo: &Repository<S>, version: Id, dir: &Path)
    -> Result<AuditStatus>
{
    let budget = AuditBudget { requests: 128, bytes: 256 << 20 };
    let report = repo.audit_pass(AuditTarget::File(version),
        AuditOptions::default(), dir, budget)?;
    println!("{} staged, {} verified, {} received",
        report.staged_bytes, report.logical_bytes, report.traffic.bytes);
    Ok(report.status)
}
```

Use one existing private empty directory outside the repository per campaign and a single writer. After `Paused`, reopen the same view and call again with that directory. A later publication changes the pin. Use the original signed position with `open_at` to finish the old campaign, or start a fresh campaign to include new backups. The report identifies the covered head. A later backup remains outside that position.

The budget limits new object and range requests and successful payload bytes per pass. A full GET reserves 16 MiB before issue, then releases the unused allowance. A range reserves its length. Increase the budget after `BudgetTooSmall`. Discovery, protection listings, internal provider retries, local work and the time required to finish an in-flight read have separate costs.

Progress is local and disposable. A dedicated derived key seals the seed, start time, observations and file checkpoints. The scope binds the owner view, repository, source and progress locations, exact journal pin, target, level, sampling and simulation options. Object names and extents are bound to their encrypted responses. A lost observation must be fetched again. Altered records fail authentication. A new empty directory starts a new campaign. Losing the directory cannot prevent normal V3 restore.

A single-file pass resumes at an authenticated block boundary and skips finished subtrees. It stages authenticated blocks, then checks the entire ordered stream locally against the original length and digest. A saved offset alone can never certify a prefix. A crash before a checkpoint can repeat local work. For other scopes the verifier traverses the proof again using sealed observations for requests it has already answered. This trades disk and CPU for less repeated network traffic. An identical request can be replayed locally. Overlapping ranges, different request boundaries and new protection searches can still cause extra reads.

`started` and `ended` describe the observation interval. A replayed observation proves what was served then. Even a complete campaign cannot prove simultaneous availability, prevent rollback of a whole local campaign, or detect deletion after a read. Use a fresh directory or `audit` to measure the source again.

## Draw a sample

```rust,no_run
use steady_backup::{audit::*, store::*, *};
fn inspect<S: ReadStore>(repo: &Repository<S>) -> std::io::Result<()> {
    let blocks = repo.audit(AuditTarget::Repository, AuditOptions::sample(100))?;
    let files = repo.audit(AuditTarget::Repository, AuditOptions {
        sample: Some(AuditSample::Versions(20)),
        ..Default::default()
    })?;
    for report in [blocks, files] {
        println!("{:?} of {} selected, {} unreadable, {:?}",
            report.selected.len(), report.population, report.unreadable, report.status);
    }
    Ok(())
}
```

Sampling replaces the global traversal. The default helper draws distinct block IDs. The other unit is a full file or stream version, including empty and standalone versions, excluding directories. A uniform reservoir uses rejection sampling to avoid modulo bias. It retains at most k identities and never substitutes another item for a failed draw. The same campaign seed reproduces the selection after restart. Zero is rejected. A request larger than the population selects every eligible item. An unreadable manifest during version selection can prevent establishing the population. Treat the partial reservoir as provisional.

For N eligible items, d damaged items and k draws without replacement, the chance of missing all damage is C(N−d,k) / C(N,k) under a fixed population. With 999 one-block versions sharing A and one using B, a single draw encounters a damaged B with probability 0.1% by version or 50% by distinct block. Sampling gives no assurance about hidden history or corruption chosen after the draw.

## Inventory visible objects

`audit_inventory()` compares the listed namespace with journal, change, historical index, mailbox and pack names derived from the signed history. It reads no pack bodies. Inspect `incomplete` before using differences. A missing reference page can prevent constructing the expected set. An interrupted LIST returns a partial count. A withheld or concurrent listing can mislead even when pagination finishes.

`matched` counts referenced names seen in the listing. `missing_from_listing` needs investigation by direct read. `unreferenced` can include aborted or concurrent writes and newer publications. `auxiliary` counts protection and navigation names separately. `unknown` covers other names. **Never delete an object on the strength of this comparison.** Intact older history can be served with a newer suffix hidden. V3 alone cannot prove freshness against a withholding provider.


## Time, memory and S3 requests

Measure opening separately. Autonomous discovery scans the visible publications and listing pages. An already trusted exact position can be opened with a bounded number of healthy reads. A correct signature does not establish that the provider showed the latest publication. Budgets start after opening.

Let J be the publication count, V the version count, N the number of catalog entries, E the historical index rows visited, C the block occurrences, U the distinct block IDs, B the decoded logical bytes and P the pack bytes in signed inventories. Let h be page height and R the number of search runs. Bounds assume fixed V3 limits. Add input and output sizes, actual storage latency and any reconstruction work. Distinct content, byte volume and request count can grow at different rates.

| Operation | Earlier behavior | Scoped implementation |
| --- | --- | --- |
| One version or block | A direct version check was already available. Global verification walked every version. | O(R(h+1)) cold page probes per index lookup. One block adds its decoded bytes and reference path. A file adds O(C + B + reference pages) and bounded decode buffers. |
| One snapshot | Catalog resolution kept names for the snapshot. | O(N log(N+1)) name comparisons plus N lookups and manifest reads for its own N entries. The content pass uses each resolved manifest directly. Large sorts spill encrypted runs. |
| Catalog and versions in strict verification | Catalog resolution could load N manifests before the V version restores. A random version order could reload a whole pack per version. Headers and names could take O(J + N) memory. | Sort versions by manifest pack and offset. Decode each manifest once. Join ranks and membership, then check names and parents. O(V log(V+1) + N log(N+1)) comparisons. Explicit manifest prefetch groups adjacent rows. Data reads can still evict a pack. |
| Block proofs | A shared ID beyond the 2²⁰ prefix could require one paged lookup per occurrence and another decode in the final sweep. | O(C log(min(U,2²⁰)+1)) prefix probes. Keep 16,384 exact overflow proofs. A hit checks the reference digest. Eviction restores the old worst case. The final sweep still covers every row. |
| Journal and indexes | Strict verification checked signed changes and current runs. A superseded search checkpoint could remain unread. | O(J) signed roots plus historical pages and O(E log(E+1)) comparisons for the newest-change join. Skip runs shared by adjacent roots. Each merged index adds its cursor comparisons. Full audits also execute the strict logical traversal. |
| Parity and incidents | Whole inspection materialized an O(objects) membership map. Repeated incident matching could take O(I²) for I distinct incidents. | A scoped scan decodes one page at a time, keeps visited page IDs, sorts member names externally and retains output margins. Incident lookup takes O(log(I+1)). Two recent reconstructions can be reused after digest checks within an observer. The legacy `check` still builds its catalog map. Checking policy gaps can retain O(snapshots) headers. |
| Physical listing | Usage counted entries and sizes. | O(K log(K+1)) comparisons for K reference and visible names, plus listing pages and history reads. S3 retains continuation-token hashes for cycle detection. |
| Uniform sampling | No rank index is stored in V3. | O(U) block rows or O(V) version rows plus manifest reads for version eligibility. O(k) selected IDs. Add only the verification work for drawn items. `selection_traffic` is included in `traffic`. |

Every whole integrity pass reads at least the recorded pack bytes P and processes at least B logical bytes on an intact repository. A shared block can save transfers while still contributing repeatedly to ordered file digests. The theoretical lower bound excludes journal, index and parity data. A group of n data units, m check units and padded width w takes O(nmw) byte work for systematic encoding plus small coefficient matrices. Live outputs take O(mw) space. A decoder exercise adds the surviving inputs and a decode per hidden object. Protection discovery on damage can scan earlier publications and many catalog pages. An unsuccessful search can cost more than an intact restore.

The scoped read cache admits 4,096 responses or about 48 MiB, whichever fills first. Strict verification adds up to four 16 MiB packs, 128 small pages, a 64 MiB sorted proof prefix at capacity, a coverage bitmap, the overflow table and bounded in-flight operations. These limits are additive. They exclude allocator cost, sort runs, active readers, codec buffers and the returned evidence. Output grows with selected IDs, group margins, gaps and incidents. Fixed-size sort batches use up to 16 MiB each. Encrypted runs require local space proportional to the rows and extra read/write passes as the merge depth grows. A scratch failure can interrupt the audit.

A progressive campaign requires O(D) local space for D bytes of recorded responses plus one sealed record per request identity and file checkpoint. A single-file pass finds the last committed checkpoint in O(log(passes+1)) probes. Final authentication costs O(B) local processing even after the last remote read. General campaigns can revisit the prefix on each pass. With L passes the worst-case local work is O(L times the one-pass work). Fewer, larger passes reduce this overhead.


## Measurements and repeatable checks

The loopback S3 fixture stores 256 named nine-byte streams sharing one block in one pack, with 10% parity. These are individual release-build observations on an open view. The baseline uses revision `9f32e76`. The strict comparison uses the same receipt conditions and the inspection comparison uses the same physical checks. Times include local HTTP and can vary with CPU load. They do not predict cloud latency.

| Check | Full GET | Range GET | Response body bytes | Elapsed |
| --- | ---: | ---: | ---: | ---: |
| Strict, before | 10 | 256 | 286,375 | 40.78 ms |
| Strict, after | 6 | 0 | 124,922 | 3.21 ms |
| `check()`, before | 48 | 0 | 558,718 | about 10 ms |
| `check()`, after | 33 | 0 | 237,336 | 7.02 ms |
| New repository integrity audit | 33 | 0 | 237,336 | — |
| One version | 1 | 2 | 37,759 | — |

A dash indicates that elapsed time was not recorded for that operation. The strict fixture reads 2,304 logical bytes. Its distinct required physical responses total 124,922 bytes. Earlier overlapping reads raised the response amplification to 2.29×. Grouping by pack and sharing authenticated inputs brought it to 1× here. The ratio for `check()` moved from 2.35× to 1×. The table counts attempts, including ten absent protection probes for the protected inspection. All rows used zero HEAD, LIST and write requests. Autonomous opening separately used four LIST and 25 GET requests, including 21 misses. There is no global one-read guarantee when the working set exceeds the caches.

In a separate one-file test, a missing pack took one metadata GET and one failed range request to detect. Successful reconstruction took 16 attempts including the original range and ten missing higher-rate probes. Permission denial and a service error each stopped after two attempts. A short HTTP body illustrates why adapter bytes can undercount transport costs. `traffic.bytes` counts successful responses, `failed` counts adapter errors and `absent` counts full reads returning no object. The HTTP fixture separately counts response bodies, attempts, errors, HEAD and LIST. Measure provider retries and billing at the service boundary.

**Large local fixture.** A separate process verified 2,000,000 versions in a single tree, including one directory and 1,999,999 eight-byte files sharing 1,024 block identities. The 1,598,767,590-byte local namespace included the optional navigation index. Parity was disabled. The repository integrity pass took 146.54 s after opening, with 99.33 s user CPU, 16.90 s system CPU and a process high-water mark of 801.125 MiB. The adapter returned 3,241,121,528 bytes across 32,597 full reads and seven ranges. That total includes repeated metadata and pack visits. Namespace size includes objects outside the audit, so it is unsuitable as the denominator of a distinct-read amplification ratio. These are development measurements taken before the final metadata-cache and reporting adjustments. They describe this workload. They are neither an RSS cap nor a remote S3 benchmark.

Run these checks from the checkout.

| Command | Evidence |
| --- | --- |
| `cargo test --locked --release --test integrity` | Independent targets, reader limits, old roots, missing optional pages, source immutability, sampling and restart in a separate process. Includes a damaged last block, manifest corruption after cache eviction, foreign storage, a changed pin, a tampered marker and an insufficient budget. |
| `cargo test --locked --release --features s3 --lib audit -- --nocapture` | HTTP traffic, a forced proof-cache overflow, 403, 404, 416, 503, truncated ranges and denied listing. |
| `sh scripts/check.sh` | Both feature sets, strict receipts, cancellation, parity vectors, inconsistent check bytes, lint and Rust documentation. |
| `sh scripts/check-v3.sh` | Frozen 0.6.0 readers and writers, alternating appends, read-only S3 checks on loopback, restoration with optional projections removed and documentation examples. |
| `sh scripts/check-navigation-scale.sh` | On demand and before release. Generate the two-million-entry fixture, then measure navigation and integrity in separate reader processes. Allow several GiB for disposable files. |

Before sizing a remote sweep, repeat on the intended storage with representative latency, cardinality, sharing and pack sizes. Record cold and repeated timings, peak process memory, scratch use and provider counters. Test denied listing independently of direct reads. Include a lost check, several missing units in one group, simultaneous appends and failure after the last block. Never infer the health of a second copy from the first report.
