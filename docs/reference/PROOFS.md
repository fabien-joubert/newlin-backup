# Mathematical proofs

Start with the [guarantee matrix](GUARANTEES.md#guarantee-matrix) to see the evidence for each guarantee. The [publication proof](PUBLICATION-PROOF.md) explains what survives a crash or a race between writers.

The [tree naming proof](NAMING.md#what-verus-verifies) covers name conflicts and confirmations after a batch of changes.

The [restore preview proofs](PREVIEW.md#what-verus-checks) cover the decision to release a list, readiness for execution and strict path equality.

This chapter covers assembling decoded blocks into a file. The [parity proof](PARITY-PROOF.md) explains how surviving units reconstruct a missing stored object. The [integrity and resume proofs](AUDIT-PROOF.md) explain what an audit can conclude after a pause, a reconstruction or a sample.

**What does a successful full restore give you?** The same bytes in the same order as the saved version, including every zero byte and every repeated block. The proof concerns the bytes accepted by the destination during this restore. It assumes that each authenticated decode returns the saved bytes for its assigned interval and the destination honors its write contract.

![Eight bytes span two pages. The first and third blocks refer to the same stored content at different offsets.](../figures/proofs.svg "A is stored once and appears twice. Offset 5 starts the second page and the second occurrence of A.")

## Checking a known input length

For a stream of declared length `L`, let `r` be the bytes still expected. Initially `r = L`. Verus checks two [functions used by the readers](../../src/length.rs).

- `limit` requests at most `min(buffer capacity, r + 1)` bytes without overflowing, even at the largest `u64` length.
- For a nonempty buffer, `advance` accepts a read of `n` bytes exactly when `n ≤ r` and either `n > 0` or `r = 0`. It returns a new remainder satisfying `r′ + n = r`.

After each accepted read, the total accepted is therefore `L − r`. The next read can reach at most `L + 1` bytes in total. The extra byte exposes an overlong input and is never accepted. An early end fails, and a successful end requires exactly `L` bytes.

This reasoning assumes the input honors the Rust `Read` contract and the adapter stops on a length error. It bounds bytes returned to Newlin. A buffered source may fetch more bytes internally. The [boundary tests](../../src/length_tests.rs) accompany the proof. To check both and run the mutations, use `python3 scripts/check-entries.py --module length --mutations` with `VERUS` configured.

## A file with eight bytes

An interval `[a, b)` begins at byte `a` and stops just before `b`. In the example, the first page supplies five bytes and the second supplies three. Blocks A and B have already written `00 FF 41 42 43` when the next A arrives. The cursor is at 5. The second A must cover `[5, 7)`. Writing it again at offset 0, skipping it or inserting a gap would violate the cursor check.

A **stripe** is a batch of blocks decoded together. Stripe boundaries may fall anywhere between blocks, including in the middle of a page. Workers may finish at different times. One consumer processes the results in reference order.

## The exact statement

Let `S` be the bytes saved for a file of length `L`. Let `W` be the sequence accepted by the output for this restore, starting empty. Under the assumptions below, a successful full restore satisfies both of these conditions.

```text
length(W) = L
for every i with 0 ≤ i < L, W[i] = S[i]
```

Equality of every byte gives equality of every bit. For an empty file, `L = 0` and `W` must be empty. A range read, an interrupted operation or a successful sample has no such whole-file result.

## How the proof works

Verus checks executable Rust functions and mathematical lemmas. The lemmas use sequences that disappear at compilation. The restore process never needs to hold a second copy of the complete file.

| Step | What Verus checks |
| --- | --- |
| 1. Read a page | `end` decodes eight big-endian bytes. `check` accepts exactly the permitted layout and returns the same rows. The [format](FORMAT.md) limits depth to 8, rows per page to 512 and each leaf interval to 4 MiB. |
| 2. Partition the tree | `tree_partition` proves that in a complete validated tree, each position inside `[0, L)` belongs to exactly one leaf and each position outside belongs to none. Each child is checked against its parent’s interval. |
| 3. Assemble a stripe | `consume` requires one block per reference. Each block must start at the current cursor, advance it, stay within the file and contain exactly the promised number of bytes. A well-formed stripe succeeds if every output call succeeds. The destination receives those bytes in order. |
| 4. Extend the prefix | `stripe_prefix` and `stream_prefix` prove the rule below by induction over blocks and then over stripes. `exact_restore` derives the two equalities above when the cursor reaches `L` and flushing preserves the bytes. |
| 5. Accept completion | `matches_file` checks the final length and all 32 digest bytes. `finish` succeeds exactly when the checks pass and flushing the destination succeeds. |

**The page rule.** Each 120-byte row begins with a 64-bit exclusive end. The verifier compares the executable shifts with a base-256 definition. The first interval begins at the parent’s lower bound. Every end must strictly advance and the last must match the upper bound. Partial rows are invalid. An empty page is valid only at depth zero with both bounds zero. The layout check leaves the 112 reference bytes in each row untouched. Authentication happens separately.

**The induction step.** Suppose `W = S[0..p)`. A block assigned to `[p, q)` supplies `S[p..q)`. Appending it gives `S[0..q)`. Every successful step preserves the prefix. This starts with an empty prefix and works for any number of stripes. The file digest is an additional runtime check. The mathematical argument does not infer byte equality from two equal digests.

## Where the proof stops

| Boundary | What still has to hold |
| --- | --- |
| Saved version | The selected manifest and child pages belong to the intended version. The writer captured the intended input. Files modified during backup can yield a different view from the live filesystem. |
| Rust adapters | Slice splitting, the tree walker, worker routing and the caller must supply the actual rows, intervals, decoded blocks, digest and successful results to the checked functions. The tree proof models the validated hierarchy. It does not verify the storage calls or thread scheduler. |
| Authentication and decoding | Each block, including one recovered by [parity](PARITY-PROOF.md), must yield the correct bytes for its interval. The proofs rely on the cryptographic and compression implementations and their bindings. |
| Output | A successful write appends exactly the supplied bytes. A successful flush preserves them. The proof models each error returned by the observer, writer or flush as a failed output call. A writer that silently drops data violates the contract. A failed operation may leave a prefix or even all the bytes at a streaming destination. |
| Tools and platform | The specifications, Verus, its solver and library models, the compiler and the host must behave as intended. A proof of restore order provides no guarantee about storage durability, freshness or availability. |

Use [file restoration](NAVIGATION.md#restore-one-file) to install a verified file at a new path. For streaming output, act on the final result before using any bytes.

## Tests against the proof

The unit tests and Verus run against the same production modules. Each mutation changes one expression in a temporary copy. These counts apply to the selected faults. They are not a coverage percentage for the library.

| Injected changes | Rejected by unit tests | Rejected by Verus |
| --- | ---: | ---: |
| 11 page validation faults | 11 | 11 |
| 12 restore assembly faults, including rejection of all nonempty stripes | 12 | 12 |
| Discard the partial row before validation | 1 | 0 |
| Two equivalent edits | 0 | 0 |

The partial row is lost before the checked code runs. Only the Rust test sees the real input. Our first proof also allowed a function to reject every nonempty stripe because it only described successful output. The stronger contract now requires acceptance when the stripe is valid and the output calls succeed.

Verus exposed two gaps in the initial tests. Truncating a length to 32 bits made a 4 GiB + 1 byte leaf look like one byte. Removing the start check allowed a reference for `[3, 4)` to deliver two bytes when the cursor was at 2. Both injected faults now have dedicated regression tests. See the [results for each mutation](../evidence/proof-run.txt).

A separate Rust test sends 513 logical blocks through two reference pages and a destination that accepts at most 137 bytes per write. It exercises sequential and parallel decoding, repeated references, a mismatched last digest byte and a failing flush. The last two cases must return errors even when the destination already received all the bytes.

## Reproduce the checks

Read the source for [page validation and tree partition](../../src/pack/layout.rs) and [stream assembly and byte equality](../../src/assembly.rs). Compare the [page tests](../../src/pack/layout_tests.rs) and [assembly tests](../../src/assembly_tests.rs). All four files are included in the offline edition.

Use Rust 1.95.0 and Verus `0.2026.06.07.cd03505` in a source checkout. Set `VERUS` to the executable. Ordinary Cargo builds and restores need no Verus installation.

```sh
cargo test --locked --release --lib assembly::
cargo test --locked --release --lib pack::
"$VERUS" --crate-type=lib src/pack/layout.rs
"$VERUS" --crate-type=lib src/assembly.rs
python3 scripts/check-entries.py --mutations
```

The campaign checks all registered modules, including [parity coefficients and byte operations](PARITY-PROOF.md), [audit decisions and sampling](AUDIT-PROOF.md) and [atomic publication](PUBLICATION-PROOF.md). It requires the named proof tasks and fails on unexpected results or tool errors. A `FAIL` in a mutation row means that check rejected the edit. A dedicated Linux CI job runs Verus and the mutations separately from the cross-platform Rust tests.

## Cost

**During development.** On macOS ARM64, median verification time over five runs was 0.55 seconds for the layout and 0.49 seconds for assembly. Separate runs reported maximum resident sizes of about 233 and 237 MiB respectively. The [run record](../evidence/proof-run.txt) includes the raw measurements.

**During restore.** Validation takes O(rows) time. Assembly checks take O(1) time per block plus the cost of processing its bytes. Each pending reference keeps two 64-bit bounds, eight bytes more than storing only its length. The cursor and final comparison use O(1) extra space. The new checks add no storage requests. See [algorithms and costs](ALGORITHMS.md) and [threats and guarantees](GUARANTEES.md).
