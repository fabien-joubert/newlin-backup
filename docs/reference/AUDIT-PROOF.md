# Integrity verdicts and resume

**Can I trust a file if the audit stopped at its last byte?** Wait for the final file check. The cursor tells you how far staging got. Only a successful replay checks the length and digest of the complete file. Even then, the report describes the selected scope and the observations made during that campaign.

![A nine-byte file pauses at byte six. The second pass stages the last three bytes and rechecks all nine.](../figures/audit-proof.svg "The first two blocks can come from the encrypted log. The final check still covers A, B and C in order.")


## Three independent questions

Read [Verify integrity](INTEGRITY.md) for the targets and examples. A finished check can still report damage. If parity recovers a missing block and the file passes verification, the report can say `Complete`, `Damaged` and `Verified` at the same time.

| Question | What the decision rules establish |
| --- | --- |
| Did the requested work finish? | `Complete` requires success without a budget stop. A budget stop yields `Paused` after a request, or `BudgetTooSmall` before any request. An independent failure yields `Incomplete`. |
| What did we learn about the originals? | Confirmed damage takes precedence. `Checked` requires completion without damage, uncertainty, incidents, ongoing searches or recovery evidence in scope. All other cases are `Inconclusive`. |
| Did recovery work? | `Verified` requires recovery mode, a completed check, coverage of the target, an incident with a successful resolution and no unfinished search. A reread or replica can also resolve an incident. Inspect individual resolutions for each object. |

A failed parity phase can follow a successful logical scan. The report keeps `logical_complete` but withholds `Verified`. A confirmed corrupt block also counts when an earlier read was denied. `first_damage` still identifies that first failure.

## Who can issue a receipt?

A strict scan reads original data with internal repair hooks disabled. Its caller must finish the authenticated traversal. The [decision module](../../src/audit/decision.rs) then permits a strict receipt exactly when the caller selected strict mode, the location stayed the same, the publication count matches the pinned sequence and the block count matches the expected count. An audit that passes the same count checks can return counts only. There is no conversion from an audit report to a receipt.

Verus checks the final decision given those inputs. The Rust integration supplies the mode, location and counts. Count equality alone cannot establish that the right objects were visited. The traversal, backend responses, signed history, keys and authentication remain assumptions of the proof.

## What survives a restart?

1. **Find the last checkpoint.** Given a stable, gap-free prefix of authenticated records, exponential search followed by binary search returns the last offset and the next free record number on success. An empty log starts at byte zero. Verus also proves success when every read succeeds and the log contains fewer than 2⁶³ records. A read error or a doubling overflow stops the search.
2. **Advance by whole blocks.** For a file of length L, accept a block only if it starts at the current position p, ends at q with p < q ≤ L, and decodes to exactly q − p bytes. The next position is q.
3. **Check the whole file.** The verified controller propagates a staging error and requires one successful final verification call for success, even at offset L. The Rust adapter runs the [ordered restore checks](PROOFS.md) against a sink. Empty files also undergo the final check.

For any contiguous trace of accepted blocks, `resume_suffix` proves that the starting offset plus the sum of decoded lengths equals the ending offset. By `split_pass`, splitting at any block boundary preserves that sum. Repeated application covers multiple pauses. This is a result about logical progress on a stable trace. It says nothing about how many times a byte crosses the network.

The file controller assumes its staging and verification callbacks report failures faithfully. Tests exercise the actual callbacks and the binding to the owner, source, progress directory, signed position, target and options. Restricted readers have no owner progress API. A deleted checkpoint can hide a later record from the search. A missing observation may require a new read. A changed record that is read must authenticate. A fresh campaign is necessary to observe changes since an earlier successful read.

## How likely is a sample to find damage?

With one bad block among a million distinct blocks, drawing 100 finds it with probability **0.01%** under uniform sampling. Replaying a campaign repeats the selection. It adds no independent chance of finding that block.

The [sampling module](../../src/audit/sampling.rs) checks two parts of the argument.

- **Remove modulo bias.** For a population n, discard words below `2^64 mod n`. The remaining interval consists of whole bands of n consecutive integers. Each residue occurs exactly once per band. Verus also checks that the executable replacement changes only the selected slot, or leaves every slot intact when the draw is outside the reservoir.
- **Count choices.** Start with k distinct items. For n > k, a target subset excluding the newest item has n − k possible draws that preserve it. A subset including it has n − k possible displaced items, each with a unique slot in its predecessor. Induction on this recurrence gives `(n − k)!` histories for every k-subset, out of `(k + 1) × … × n` equally likely histories.

Thus each subset has probability `1 / C(n,k)`. For d fixed damaged items the probability of missing them all is `C(n − d,k) / C(n,k)`, taking an impossible numerator as zero. A request above the population selects everything eligible. An empty population yields an empty selection. A sample size of zero is rejected. Failed selections are never replaced with easier items.

The probability calculation assumes independent uniform input words, one visit per eligible identity, complete selection and damage fixed before the draw. Verus proves the counting recurrence and the local operations separately. The connection to the real index traversal and deterministic seed stream is tested. The random generator, independence and resistance to adaptive damage are outside the proof.

## Cost and limits

| Operation | Time and space |
| --- | --- |
| Decide a verdict | O(1) after collecting evidence in O(incidents) time with O(1) additional space. |
| Reserve a read | O(1). Checked subtraction implements the exact request and byte inequalities including outstanding reservations at 64-bit limits. Provider retries and listings are outside this budget. |
| Find progress | O(log(P + 2)) local probes for P checkpoints, O(1) working space. No S3 requests for the search. |
| Complete one file | O(L) byte processing for the final replay with bounded read buffers. Staging and repeated traversal add work. Encrypted scratch space grows with stored responses and record count. |
| Select k items | Expected O(n) draw work and O(min(k,n)) identities, plus index and manifest reads and the cost of checking selected content. |

The proof code adds no repository objects or format requirements. Progress is disposable. A campaign reports observations over an interval and cannot establish simultaneous availability or freshness of an entire repository.

## Reproduce the checks

Use the [pinned Verus toolchain](PROOFS.md#reproduce-the-checks). The [run record](../evidence/audit-run.txt) includes the outcomes of 14 decision mutations and four sampling mutations. Both the tests and Verus detected all 18 injected faults. Both accepted two equivalent edits. This measures sensitivity to those specific mistakes.

```sh
"$VERUS" --crate-type=lib src/audit/decision.rs
"$VERUS" --crate-type=lib src/audit/sampling.rs
python3 scripts/check-entries.py --module decision --mutations
python3 scripts/check-entries.py --module sampling --mutations
cargo test --locked --release --lib audit::
cargo test --locked --release --test integrity
```

The [decision tests](../../src/audit/decision_tests.rs) cover all 1,024 combinations of ten Boolean inputs. The [sampling tests](../../src/audit/sampling_tests.rs) enumerate all draw histories through eight items. The [restart test](../../src/audit/resume_tests.rs) cuts a disk-backed campaign at every request count with caching enabled and with immediate eviction. It checks every block boundary, compares the final verdict with an uninterrupted audit and corrupts the first logged block after the last checkpoint. Integration tests move the marker to another directory, vary the copy, pin, version, offset, level and sample size, and confirm that a restricted reader still needs a grant for the requested version.
