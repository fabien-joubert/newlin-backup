# How parity reconstructs missing bytes

**Any n correct positions recover the data in a group of n data units and m checks.** The group tolerates up to m losses in total, counting data and check positions together. Losses can occur anywhere in the group. Two replicas of the same position supply only one equation.

This is a guarantee about stored bytes. It requires the authenticated group description and enough correct survivors. After reconstruction the reader still verifies the extracted object and runs the normal [file restore checks](PROOFS.md).

![The first unit is missing. The second unit and a check supply three columns. The decoder recovers the first unit and splits it into two objects.](../figures/parity-proof.svg "Two data units and one check. The last zero in B exists only for the calculation.")

## A three-byte example

Unit A contains two objects, `01` and `02 03`. Unit B contains `04 05`. The [V5 check](VECTORS.md#recover-a-missing-pack) is `0B 0C 05`. For each column, multiplication uses the byte arithmetic defined in the [format](FORMAT.md#optional-protection-records), and addition is XOR.

```text
check = (03 × A) XOR (02 × B)
A     = (F5 × B) XOR (F4 × check)
```

Only A is missing. The two remaining positions recover `01 02 03`. The reader uses the recorded boundaries to extract each requested object and checks its length and digest. The virtual zero in B never becomes part of that object. If the check also disappears, B alone leaves several possible values for A.

## What Verus proves

Each byte offset is a separate problem. Write `D` for the n original bytes at that offset, including virtual zeros. A position is a row label from 0 through `n + m − 1`. The first n positions hold D unchanged. Each later position holds a check.

| Statement | How it is checked |
| --- | --- |
| Byte arithmetic | `multiply` implements polynomial multiplication modulo `0x11d`. Verus proves the algebra used below from shifts and XOR. The labels fit in five bits. Every nonzero difference lies in 1 through 31 and the verifier evaluates all 31 inverse products. |
| Multiplication table | `products` computes all 256 entries for one coefficient. `products_table` constructs all 256 rows. A type invariant on `Products` requires each entry to equal the field product of its indices. |
| Applying a coefficient | For equal-length slices, `mul_slice_xor` returns success and every output byte equals its previous value XOR the product of the coefficient and the corresponding input byte. It rejects different lengths without modifying the destination. |
| Any n distinct rows suffice | `vandermonde` constructs a unique polynomial of degree below n for any n byte values at distinct labels. This proves that the selected evaluation matrix is invertible. |
| Normalization preserves recovery | `systematic` binds the polynomial to D at labels 0 through n−1. Every check evaluates that same polynomial. Normalizing the Vandermonde matrix on the right by the inverse of its first n rows gives exactly these evaluations. |
| The executable coefficients work | `valid_positions` checks the dimensions, number of inputs, distinct labels, bounds and exclusion of the requested position. `row` succeeds exactly for valid selections. Verus proves its coefficients compute the requested symbol for **every** D, in any survivor order. |
| Objects have exact boundaries | `exact_recovery` gives the missing byte. `exact_object` extends this result to any in-bounds slice of a concatenated unit with virtual right padding, assuming the supplied columns match the codeword. |
| One more loss can matter | `one_short` constructs two possible data columns with identical values at n−1 observed positions and different values at the missing data position. Those observations alone cannot guarantee a unique answer. A different group or a replica can supply more information. |

### Why the interpolation is unique

Choose the final observed point `(a, b)`. Every candidate polynomial passing through it has the form `P(X) = b + (X + a) Q(X)`. For each remaining point `(x, y)`, compute `Q(x) = (y + b) / (x + a)`. Distinct labels make the divisor nonzero. This removes one point and one coefficient. Repeating leaves the empty coefficient sequence. Reversing the steps constructs P, and every solution must follow those same steps. In this arithmetic addition and subtraction both mean XOR.

### How the running code uses the proof

The reader chooses the first n complete survivor positions in descriptor order. For target t, adding label a to the current selection multiplies each prior weight at x by `(t + a) / (x + a)`. The new weight is one XOR the updated weights. The `reconstruct` lemma proves by induction that the weighted sum evaluates P at t. The writer uses the same verified function with the n data labels as inputs and a check label as target.

The codec computes the 64 KiB table once at compile time. Generation and recovery use the same slice operation. Its loop invariant describes the updated prefix and the unchanged suffix. The proof covers arbitrary initial destination bytes, so it applies to both the first contribution and later accumulations. A short unit needs no extra writes because the remaining columns contribute zero.

Setting up one row takes Θ(n²) byte operations and O(n) coefficient space. The previous decoder reconstructed basis vectors using a dense matrix. Applying one row to width L takes O(n × L) work with an output unit and one input object at a time. The coefficient calculation issues no storage requests. The reader still probes the other units and rereads the selected contributors. See [costs and storage reads](ALGORITHMS.md).

## Evidence from the implementation

| Check | Result and scope |
| --- | --- |
| Verus | Verus checks the [production arithmetic and slice operations](../../src/parity/weights.rs) without admitted lemmas. The proof covers all byte columns under the stated assumptions. |
| Independent arithmetic | [Unit tests](../../src/parity/weights_tests.rs) use polynomial long division and direct Lagrange products. Scalar multiplication and the bulk XOR kernel each agree on all 65,536 byte pairs. The independent computation and current writer match all 13,450 [historical check bytes](VECTORS.md#original-parity-vectors). |
| Loss patterns | The [codec tests](../../src/parity/erasure_tests.rs) enumerate all 50 group sizes and check counts produced by the four V5 rates. All 60,391 patterns with zero through m erasures pass, including 49,196 with exactly m. Each missing unit is checked against its original bytes and an independent column-by-column dot product using direct Lagrange coefficients. Each missing data object is also recovered separately. |
| Beyond the budget | For all 189,167 patterns with m+1 losses the first missing data object is refused in an isolated group. The fixture supplies no alternative copy. |
| Storage boundary | An in-memory store loses two members of one unit, corrupts a member of another and truncates a check. Three checks suffice. Recovery preserves the damage report. One more lost unit causes failure on a fresh read. |

The counts sum `C(n + m, k)` over distinct group dimensions and the stated values of k. They cover positions on specific payloads, including identity columns, unequal lengths, nonadjacent erasures and bundles of up to eight objects. The [run record](../evidence/parity-run.txt) gives the counts by group and loss count.

**Mutation tests.** The Rust unit tests and Verus each rejected all 17 selected faults in the field arithmetic, table, slice loop and coefficient code. Both accepted an equivalent change. The faults include accepting duplicate positions, using the wrong polynomial, repeating a table row, overwriting an accumulated byte, reusing the first input byte and dropping the last position. These examples measure sensitivity to the selected faults.

**Verification cost.** On macOS ARM64, five Verus runs during local builds took a median of 3.215 seconds and used up to 258 MiB of resident memory. Normal builds omit the mathematical sequences and lemmas.

## Searching later protection

Suppose the reader selects publication A. B protects A, then C adds another
protection directory. If C is still listed but unreadable, stopping at C can
miss the usable directory at B. The [search](PARITY.md#search-older-protection)
can use B to recover an object while keeping A as the selected publication.

The same traversal also checks earlier protections during repository repair.
When the initial catalog cannot supply the requested bytes, the search starts
at the requested head, even if a listing suggested an older catalog. It follows
authenticated predecessor links and stops if a link cannot be established.

Verus checks two functions in the [production traversal](../../src/parity/positions.rs).
For a selected sequence `floor` and an advertised upper bound `upper`,
`descend` visits a prefix of `upper, upper − 1, …, floor + 1`. Returning
`Ok(None)` requires visiting exactly `max(0, upper − floor)` positions, in
order, with no gaps or repeats. An empty interval needs no probe. The loop
uses constant counter space and at most one probe per position in the interval.
`charge` increments the visit count exactly once if the increment fits in
`u64` and the optional position limit allows it. Otherwise it refuses the visit.

The proof assumes each callback records the requested position. It does
not establish that an adapter advertises the right bound, charges every
lookup, authenticates the right journal pin or returns every usable object.
A position can require multiple S3 requests. The [unit tests](../../src/parity/positions_tests.rs)
check stopping on success or error, exhaustion and arithmetic boundaries.
Both Verus and the tests rejected five selected mutations and accepted an
equivalent comparison. Reproduce the checks with the pinned Verus toolchain.

```sh
python3 scripts/check-entries.py --module positions --mutations
cargo test --locked --release --test parity intermediate_protection
```

## What still needs to hold

- The authenticated directory must identify the intended group, member order, sizes and digests. One missing member makes its entire input unit unavailable to this decoder. Losing several members in one unit still costs one position.
- The [storage and codec adapter](../../src/parity/codec.rs) must obtain the right bytes on both passes, apply the coefficients to matching offsets and select the correct slice. The choice of slices and call order, I/O, digest implementation and authentication are tested outside Verus.
- This proof covers identified erasures. It does not locate arbitrary wrong symbols. A failed authentication, a changed source or insufficient evidence can prevent a restore. Successful recovery leaves the original damage in place.
- Verus, its solver, Rust and the machine are trusted. The proof gives no availability, freshness or durability guarantee. See [protection and inspection](PARITY.md) and [threat scenarios](GUARANTEES.md#threat-scenarios).

## Reproduce the checks

Use Rust 1.95.0 and set `VERUS` to the executable from Verus `0.2026.06.07.cd03505`. Run these commands in a checkout. Cargo builds and backups require no verifier.

```sh
"$VERUS" --crate-type=lib src/parity/weights.rs
python3 scripts/check-entries.py --module weights --mutations
cargo test --locked --release --lib parity::
cargo test --locked --release --lib parity::codec::erasure_tests:: -- --ignored --nocapture
```
