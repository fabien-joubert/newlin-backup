# Atomic publication

**Two writers can both report an error even when a backup was saved.** Writer A creates the signed record and loses the reply. Writer B tries to create a different record at the same position. Storage refuses B. After reopening, both can discover A's record. Retrying A with the same operation ID and identical input returns the recorded result.

![Two writers race for journal position two. The first reply is lost. After reopening, the winner is visible and the second writer can retry at position three.](../figures/publication-proof.svg "One shared store, two positions. A lost reply leaves the published record in place.")

## First publication

Let H(i) be the retained journal just before attempt i in one namespace. Initialization proposes a signed root G with sequence 1, a zero predecessor, empty indexes and no operation row. The [Verus lemma `genesis_cut`](../../src/publication.rs) specializes the journal transition to this case.

- If H(i) is empty and the attempt reaches its exclusive installation point, H(i+1) = [G].
- Otherwise H(i+1) = H(i). This also covers a stale initializer that observed an empty listing before another writer won.
- For every later cut j ≥ i+1, an installed G remains H(j)[0]. The retained-prefix lemma preserves every earlier element. As the prefix now has length at least one, no later attempt based on zero can append a second genesis.

The executable `install` checks the sequence and predecessor, then `publish` requires a successful create and byte-for-byte readback. A lost acknowledgement permits two outcomes, absence or durable installation. No caller can infer absence from the error alone. Reopen with the saved key before deciding how to proceed.

The model assumes atomic exclusive creation and retention of published bytes. The encoding of G, signature verification, hardware flushes, namespace listings and refusal of preparation remnants are outside this lemma. Tests exercise those boundaries with store faults, process exits, S3 loopback and concurrent writers. They cannot establish physical power-loss behavior on arbitrary hardware.

## Where the backup becomes visible

A V5 writer prepares the data, manifests and index pages first. It signs a root containing the next sequence number, the previous root digest and the new index roots. For an identified backup, those indexes include the operation result. **Exclusive creation of that signed root publishes the decision.** The writer reads the root back before reporting success.

A reader following the journal sees the old prefix or that prefix extended by one whole decision at this step. Several writers can prepare objects at once. Only one byte string can occupy a given journal key in one retained namespace. A losing writer can leave unused encrypted objects.

| Interruption | What a fresh reader can see | What to do |
| --- | --- | --- |
| Before the create | No root from this attempt. Another writer may already have won. | Reopen and check the recorded operation. |
| After creation, before confirmation | The signed root can already be visible. | Reopen before retrying. Keep the same ID and stable input. |
| Readback denied, missing, short or changed | The writer cannot confirm the root. The stored outcome may still exist. | Resolve the read problem. An unconfirmed write gives no evidence of absence. |
| After the root, during protection or path indexing | The snapshot exists. Its extra protection or navigation index may be incomplete. | [Resume protection](PARITY.md#resume-after-a-protection-failure) or [rebuild the index](NAVIGATION.md#build-or-repair-the-index). |

For a retryable backup, save an `OperationId` before the first call to `backup_once`. A committed ID with a different input fingerprint is rejected. An ordinary backup without that ID can add a second snapshot. An error on replay can still occur if the source changed or the stored data became unreadable.

## What Verus checks in Rust

The [production module](../../src/publication.rs) contains the rules used by the autonomous writer. The storage adapter presents a single journal key. Its contract allows an error both before and after the key becomes occupied. It even allows a successful create reply without matching contents. The readback must still succeed and match.

| Function | Verified result |
| --- | --- |
| `next` | Advance by one, refusing the maximum 64-bit position without wrapping. |
| `install` | A wrong sequence or predecessor triggers zero create calls. On a returned error the local head stays unchanged and the writer is marked uncertain. Success installs the candidate as the local head and clears uncertainty. |
| `publish` and `exact` | Make one create attempt. Success requires a successful readback of exactly the supplied bytes, including length and last byte. An occupied key retains its value across the operation under the storage contract. |
| `classify` | A missing operation row permits a new intent. A matching fingerprint returns the exact recorded result. A conflicting fingerprint is rejected. |

The storage key, signed bytes, parsed predecessor, candidate head and operation row must correspond to each other. The Rust adapters establish those connections. Tests exercise them. The proof does not verify signature code, encoding, database traversal, the operating system or HTTP.

## What follows for concurrent writers

The proof separates a key's contents from the reply a client receives. In the model an exclusive create is one indivisible event. Other clients can run between any two events. A crash can prevent a create or lose its reply. Recovery uses the retained history.

1. **One successor.** `one_successor` proves by induction that an occupied slot keeps the same bytes across any finite sequence of observations satisfying the create-only contract.
2. **Crash and reopen.** The journal model orders attempts at their create event. An attempt can append a complete record only at the current tip. An earlier base addresses an occupied position. `crash_cut`, `retained_prefix` and `after_restart` establish that an attempt preserves the old prefix and that a winning record remains at its original position after any number of further attempts.
3. **At most one publication per identified operation.** The model looks up the operation in the preceding history. A new append requires an absent row. `at_most_once` proves that two successful appends use distinct positions and, when identified, distinct operation IDs. `replay_outcome` proves that later attempts preserve the original fingerprint and result.

These are two connected arguments with an explicit boundary. Verus checks the executable decisions and a mathematical history model. Applying the latter to the repository assumes that the authenticated operation index represents all committed rows, that writers follow the protocol and that dependencies are complete before publication. The proof does not establish that the real backend implements the model.

## Unix directory synchronization

On Unix, a storage shard is a directory named by the last two characters of an object key. A failed synchronization of the repository root can leave a newly created shard visible. Another writer can also observe the directory before its creator synchronizes the root. Either way, seeing the directory alone gives no evidence that the root entry will survive a crash.

Before staging an object, [Disk](../../src/disk.rs) checks the shard type, device and inode. Each instance synchronizes its open root directory on first write to a shard, even when the directory already exists. The instance can reuse its own successful confirmation only for the same shard name and identity. Creating a directory always forces synchronization, even if its inode number was recycled. A synchronization error stops this write and clears the confirmation. The next attempt must retry. File and shard synchronization still run for each published object.

Verus checks the production [prepare function](../../src/durability.rs) for one cache entry. It proves exactly when the function makes zero or one synchronization call, that a failed call prevents success and that the cache records the current identity only on success. The [unit tests](../../src/durability_tests.rs) cover changed identities, creation and retries. The disk regression injects persistent root synchronization errors on two instances, then checks successful reuse and directory replacement. See the [mutation results](../evidence/durability-run.txt).

The proof assumes the adapter locks and selects the right entry, supplies accurate creation and identity observations, and propagates errors before staging. The root and shard namespace must remain private and stable. External replacement with a recycled identity cannot be distinguished by device and inode alone. The tests simulate synchronization errors. They cannot establish physical persistence after power loss. Actual persistence depends on the operating system, filesystem and device honoring successful synchronization.

For S distinct shard names, each instance uses O(S) memory and O(log(S + 1)) lookup work per write. S is at most 1,296. With stable directories and no errors, each instance needs one root synchronization per shard for this check. Confirmation of existing objects has its own synchronization rules. Read-only calls do not populate this cache. The check changes no V5 bytes.

```sh
"$VERUS" --crate-type=lib src/durability.rs
python3 scripts/check-entries.py --module durability --mutations
cargo test --locked --release --lib disk::durability
```

## Where the guarantee ends

- The disk or S3-compatible store must create atomically and exclusively, retain existing objects and return faithful reads. A reader must have access to the relevant history. A provider can hide a valid suffix. Two independent writable copies can diverge.
- This result covers journal visibility. It does not freeze a changing input directory, ensure continued readability of old blocks, guarantee delivery of a reply or guarantee that any particular writer eventually wins.
- The autonomous V5 path requires no external coordinator. The optional anchor has a separate pending-record protocol outside this proof. Parity, path indexes and mailbox delivery have their own completion conditions.
- An ID protects only the intent it identifies. Losing it, retrying with a fresh ID or repeating external side effects falls outside the at-most-once result.

## Cost and reproduction

For a signed root of R bytes, the decision uses O(R) comparison time, one bounded O(R) readback buffer and O(1) control state. The journal layer requests one exclusive create and, on success, one readback. The S3 adapter can perform its own confirmation read. Opening, preparing data, checking the tip, indexing and replaying input add separate costs. No extra storage operations or V5 fields are introduced by the proofs. The history sequences exist only in Verus.

The [unit tests](../../src/publication_tests.rs) cover sequence exhaustion, divergent parents, replay identity and failed confirmation. The [two-writer tests](../../src/publication_races.rs) stop both clients just before creating the same root. They exercise an open race, a cut before creation, a lost reply, a denied read and a changed last byte on disk and through a local S3 HTTP server. The fault injection wraps the backend. The existing crash suite also terminates a real child process around writes. Neither test simulates a physical power failure.

Use the [pinned Verus toolchain](PROOFS.md#reproduce-the-checks). The [run record](../evidence/publication-run.txt) shows each fault and its result.

```sh
"$VERUS" --crate-type=lib src/publication.rs
python3 scripts/check-entries.py --module publication --mutations
cargo test --locked --release --lib publication::
cargo test --locked --release --features s3 --lib writers_and_retry
cargo test --locked --release --features s3 --lib publication_response_loss_and_conflict
cargo test --locked --release --test crash
```

See the [guarantee matrix](GUARANTEES.md#guarantee-matrix) for the scope of each result.
