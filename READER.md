# Implementing a reader

Start with read-only access to the objects. This procedure uses the [wire layouts and key contexts](FORMAT.md) and the [public example](VECTORS.md). It requires CBOR, libsodium-compatible primitives and Zstandard. An owner can restore with a password or raw owner key. A recipient holding a scoped secret starts at [Read a restricted grant](#read-a-restricted-grant). Both paths end at the same manifest decoder.

![The owner resolves a manifest capability through private indexes. A recipient obtains one from a verified delivery. Both check the same ordered file bytes.](scripts/manual/figures/reader.svg "Two access paths converge at the manifest capability.")

Here `ci` means `c` followed by i as 16 lowercase hex digits. Treat `get(name)` as returning bytes, confirmed absence, or an error. A denied request or network timeout is an error. A range must yield the entire requested extent. Refuse oversize objects, checked-arithmetic failures, malformed records and unknown discriminants. Do not write to the source during discovery or recovery.

## Open as owner

1. Read `c1`. Parse the outer `R(2)`, `R(3)` and `R(4)` just far enough to obtain a candidate verification key. Authenticate the exact body in `R(2)`, verify the embedded key, sequence 1, all-zero predecessor and valid unlock structure. If the primary is missing, corrupt or locally unreadable, try the five `b` copies. Require a valid candidate and reject conflicting valid fallback bytes.
2. Follow the [unlock record](FORMAT.md#unlock-record-and-discovery). For `00` use the supplied 32-byte owner seed. For a password derive the wrapping key, authenticate the envelope with the specified `R(39)` AAD and take its 32-byte plaintext. Derive `SIGKEY01`, generate the Ed25519 public key and compare it with genesis. On mismatch or authentication failure stop. Derive `VIEWKEY2`. A read-only process can discard the owner seed now. An existing view seed paired with a trusted repository key can start here.
3. Enumerate the highest visible `c` sequence, at least 1 once genesis is verified. For each listing exhaust pagination. Check the highest advertised protection sequence (`q`) as well. If it is higher, validate its signed directory and extend the bound. With bootstrap copies but no useful protection listing, check the immediate next sequence for a signed directory. A listed but unverifiable later directory is an error.
4. Starting at genesis, authenticate **every** publication through this bound. For recoverable storage damage try [parity](#reconstruct-a-missing-object) and recheck the result. A missing middle publication cannot be skipped. Check for an unlisted immediate successor at the end. If one exists, reopen against a consistent listing. A completely hidden suffix can leave a valid older view.
5. Keep the final directory for lookup. A journal position identifies a publication, including maintenance operations. Choose the most recent *user backup* by catalog sequence, or match the entire requested snapshot ID.

```text
previous = 32 zero bytes
for i in 1 through bound:
    raw = complete signed publication i
    body, signature = parse R(2) from raw
    verify Ed25519(repository, body, signature)
    header, ciphertext = parse R(3) from body
    key, seq, prior, decision, unlock = parse R(4) from header
    require (key, seq, prior) == (repository, BE64(i), previous)
    require genesis unlock at i == 1, otherwise empty unlock
    state, delivery = parse R(14) from Open(ROOTKEY1, header, ciphertext)
    require H(delivery) == decision
    directory = five empty tables if state is empty, else parse R(5)
    previous = H(raw)
```

Here `Open` uses the nonce prefix and authenticates the ciphertext and AAD before releasing plaintext. Names such as `ROOTKEY1` stand for derived keys. Never serialize a parsed structure again to obtain signature input or AAD.

## Find a snapshot path

An owner or repository-wide reader can scan the catalog and validate its manifests. To avoid the scan, follow the [optional navigation format](FORMAT.md#optional-navigation-index). Select the first child whose upper key covers the requested key. Check the matching leaf and its boundaries. Validate the resulting rank in the V4 catalog before restoring. A failed page read cannot prove an absent path. A restricted reader derives its projection exclusively from its [signed deliveries](#read-a-restricted-grant).

## Look up a version

For each table in the current directory parse `R(37)`. A run is one immutable search tree. A journal change is an input to replay. Search only the runs for a current lookup. For each root, newest first, perform this descent.

1. Fetch `o + hex(page_id)`. Check the full digest, decrypt with the table number in `R(12)`, then parse a nonempty `R(13)` page using the [page bounds](FORMAT.md#publication-and-replay). Compare 32-byte keys lexicographically as unsigned bytes.
2. Choose the first key greater than or equal to the sought key. If absent, try the next run. At height zero return the value only on exact equality. Otherwise try the next run.
3. At a branch, the value is a child ID. Require child height exactly one lower and final key equal to the parent's inclusive upper bound. Continue until a leaf. Abort on corruption even if another run contains an older value.
4. For enumeration, walk leaves in key order and require strict increase across pages of each run. Merge sorted runs by smallest key, emitting only the newest occurrence of each key. Advance every cursor at that key.

In table 4 consume the optional all-zero policy row and the headers at `(0, sequence)`. The last policy or header by publication sequence determines the saved parity setting. For a header, check the ID prefix against the key, type, flags and count. Resolve exactly the rows `(sequence, 1)` through `(sequence, count)`. Reject gaps, extras, unmatched rows and wrong snapshot membership.

Each member value is a **version ID**. Use it as the key in table 0. Its value is the 112-byte capability of a manifest segment. The manifest contains the name. Matching a stream by name can therefore require opening every manifest. Standalone low-level versions are accessible by ID without a catalog entry.

**Complete catalog validation.** Walk the members of one snapshot in ordinal order. Check that each manifest names the exact snapshot and matches its tree or stream kind. Reject repeated names. In a tree, require each non-root parent to have appeared earlier as a directory. The root is implicit. These ordering and completeness checks require the full catalog.

## Restore the file

For a capability `C` and segment kind `t`, check the [offsets and widths](FORMAT.md#data-and-random-access). Read from `p + hex(C.pack_id)` the half-open interval `[offset, offset + length)`. Require exactly `length` bytes and match their full digest to `C.digest`. Return `Open(C.key, R(t, repository), bytes)`. Recover a damaged pack as a whole before slicing it again.

For a manifest require `version == C.pack_id[0:4] || C.digest[4:32]`. Read kind 8, decode `R(9)` and validate the metadata size and depth. Decode any nonempty `R(40)` context and its `R(41)` descriptor. For a lookup by snapshot and path, require the exact snapshot ID, name and entry kind. A zero-byte directory has no file content.

```text
walk(rows, depth, start, limit):
    validate the count, depth and complete 120-byte rows
    cursor = start
    for (end, capability) in order:
        require cursor < end <= limit
        if depth > 0:
            page = segment(capability, 11)
            walk(page, depth - 1, cursor, end)
        else:
            require end - cursor <= 4 MiB
            codec, size, payload = parse R(10) from segment(capability, 7)
            require size == end - cursor
            block = decode exactly size bytes with the declared codec
            hash and emit block in this order
        cursor = end
    require cursor == limit
```

Start at `[0, total_length)`. Ends are absolute, even inside child pages. A manifest and each page accept at most 512 entries. Only an empty file at depth zero can have an empty table. Reference pages are raw rows. Parse no extra record around them. Apply the raw or single-frame Zstandard checks in the format. A positional reader can skip disjoint extents, but must authenticate every intersecting block in full.

**Accept only after completion.** Check the total emitted length and the unkeyed BLAKE2b-256 digest of all plaintext in order against the authenticated manifest. Check output errors, including the final flush. Discard any partial stream on error. Keep filesystem output private until successful validation. A complete tree restore can leave completed files behind on interruption.

**Path checks.** A stream name is an opaque identifier. Never treat it as a path. Tree entries use relative slash-separated UTF-8 paths, at most 256 components of 1–255 bytes each, with at most 4,096 bytes overall. Reject empty components, control characters, trailing dots or spaces, and `\ : * ? " < > |`. This also rejects `.` and `..`. Before the first dot, trim trailing whitespace and compare without ASCII case. Reject CON, PRN, AUX, NUL, CONIN$, CONOUT$, and COM or LPT followed by one digit 0–9 or ¹, ², ³.

Use an empty, private destination outside the repository. Refuse links, reparse points and overwrites. Never merge directories. Try original components first, then [resolve collisions](NAMING.md) with exclusive alternatives and report changed paths. An independent reader without this policy must fail safely on a collision. Preserve modification times to the precision the destination permits. Apply directory times after children. The source root is implicit.

## Verify the repository

A strict check uses fresh reads and fails on damaged required originals. A recovery report can describe a successful reconstruction while the source still fails this check.

1. Follow the exact selected signed root back to genesis. Authenticate every predecessor. Compare each nonempty delivery with its mailbox bytes. Walk every change tree in its own table context. Follow the inventory links, verify every recorded pack's exact size and full ciphertext digest.
2. Walk the five current indexes. Validate catalog membership, names, order and counts. Check rights values and both 32-byte fields of each operations value. Validate each block capability.
3. Restore every version to a verifying sink. For every decoded block, compute the BLAKE2b-256 digest keyed with `DEDUP001`. Its table 1 entry must match the exact capability used. Check every remaining block independently, including unreferenced rows. Check the count of manifests with snapshot contexts against catalog membership.
4. Only report completion after all checks succeed against the same location and position. Report the scope. Superseded search checkpoints, abandoned objects, retained provider versions and parity health require separate consideration. Verify each replica independently.

## Reconstruct a missing object

Use owner-wide view credentials. The [protection layout](FORMAT.md#optional-protection-records) defines the byte fields and arithmetic. Recovery applies to missing, corrupt, truncated or locally unreadable objects. Propagate access and transport failures. For missing genesis, start with bootstrap copies. A password alone cannot open a parity catalog without its unlock information.

1. At a candidate sequence try `q` rates 20, 15, 10, 5 in order, copies 0 through 4 at each rate. For a targeted recovery, record damaged replicas and continue to the remaining eligible rates and positions. A complete inspection or publication still has to account for the selected directory. Verify the signed `R(44)` body, repository, position, rate, codec and nonzero tail. At the requested position require an exact digest match.
2. Prefer exact coverage. For a damaged or exhausted candidate, walk the selected journal backward. Match every signed predecessor digest, repository and sequence before accepting an older directory. Try all eligible protection records until the exact object verifies or the search is exhausted. An interrupted or unprovable walk is incomplete. Earlier protection may cover unchanged objects. For a missing journal root look for a directory from the discovered bound down to that root. Later parity can serve an older selected position only if the catalog includes its exact publication digest. Never move the selected view forward during reconstruction.
3. Compute each `k` name from the tail ID and copy number. Try copies until one decrypts with `PRTYPG01` and the expected AAD. Recompute the keyed page ID. Follow `previous_id` to zero, rejecting cycles. Validate all group dimensions, lengths, member names and digests. A complete catalog must have unique member names and contain the signed directory's own publication with the correct digest.
4. Find the object's group. In descriptor order concatenate the member bytes of each data unit. Mark the entire unit missing if any member fails length or digest verification. Right-pad shorter units with zeroes to group width. For each check digest read `y + hex(digest)` and require that width and digest. Treat a failed check as a lost position as well.
5. For `k` inputs choose any `k` authenticated surviving rows from the systematic generator, including checks. With fewer, report insufficient coverage. Invert this selected square matrix over GF(256). Multiply the row for the wanted data unit **of the inverse** by the surviving units in the same order, byte by byte. Remove padding and use the recorded lengths to extract member boundaries.
6. Match the recovered object's length and digest and repeat the normal checks for its kind. Report the incident. Restoring in memory leaves the original store untouched. A repaired repository needs an independent verification in a separate location.

## Inventory after a gap

Use this separate read-only procedure when normal discovery, listing or name resolution cannot complete. Preserve independent evidence for each version and record holes. Never use an isolated position to authorize appends.

1. Establish the repository identity from the available credentials. Enumerate visible journal and protection positions even across gaps. Treat object names as hints. Report partial listings and keep independent hints from readable directories and validated listing pages. Discard a malformed page and stop following its pagination tokens. Confirm an upper bound with a signed publication or protection directory before expanding a sparse listing.
2. For each visible position, verify its own signature, identity, sequence and private directory. Try journal reconstruction where available. Record a missing or inconsistent predecessor separately. Keep looking at the next position.
3. Walk table 0 through both the original deltas and the search runs. Authenticate and bounds-check every page and parent link. Skip an unreadable child while retaining independent siblings. For each row, check that the full 112-byte reference produces the recorded version ID. Reject a conflicting binding rather than choosing an arbitrary occurrence.
4. Authenticate the manifest. Retain its exact version and metadata separately from any table 4 header and original ordinal that can also be verified. Missing catalog context cannot supply a trusted path. A manifest alone leaves content verification pending.
5. For each selected version follow [the complete restore algorithm](#restore-the-file). A global reader may try surviving signed directories from the same repository independently after a gap. Validate the reconstructed object against its descriptor and the exact segment against its capability. Never import another branch's version or rights. Only install a file after its final checks succeed.

A scoped reader instead probes its own delivery names through the highest verifiable signed publication it finds. If a candidate publication cannot be read, record the failure and try the next lower candidate. There can be at most one such delivery per publication. Continue after a gap and run the [grant checks](#read-a-restricted-grant) on each candidate. Report unexamined ranges when discovery is limited. Never infer the absence of a hidden suffix.

## Read a restricted grant

Inputs are the authenticated 32-byte repository public key and the recipient's private 32-byte reader seed. These are separate from the owner password and from store credentials. Ordinary opening requires the primary signed genesis for this repository. Scoped salvage can instead check individual signed decisions against the repository identity in the reader key.

1. From the reader seed derive `READER01`. Run libsodium `crypto_kem_xwing_seed_keypair` on the result. From the same reader seed derive `DELEGSIG`, then derive `SIGKEY01` from that subkey and generate the Ed25519 public key. Compute `rid = H(R(20, repository, xwing_public, ed_public))`.
2. Starting at ordinal 1 read `g + hex(H(R(21, rid, BE64(ordinal))))`. Parse `R(23)`, then its `R(22)` header. Check the repository, recipient ID and exact ordinal. Fetch `c` at the header's decision sequence. Check its signature, public key and sequence. Its decision digest must equal `H` of the complete delivery bytes. A mailbox alone gives no authority.
3. Decapsulate with `crypto_kem_xwing_dec` and the reader's X-Wing secret key. Use the resulting 32-byte shared secret directly to open the ciphertext with `R(24, header_bytes, encapsulation)` as AAD. Require 1 through 1,024 complete 112-byte capabilities and no remainder.
4. Derive each version ID from its manifest capability. Use only a capability present in the selected grant. Follow [Restore the file](#restore-the-file) directly, without a private catalog or version index. A missing grant ends ordinary enumeration. A malformed grant fails. The recipient cannot independently reconstruct a damaged pack from owner parity.

**A grant can contain a child alone.** If the only granted version names `photos/photo-01`, validate its entire relative path and restore its bytes without requiring a manifest for `photos`. The path reveals the parent name but grants no access to the parent or to `photos/photo-00`. A path lookup must resolve uniquely within the selected grants for the requested snapshot. Absence from that selection says nothing about other entries in the snapshot.

The publishing process may authorize future grants or reject them. A recipient who already has a capability can keep it. See [trust boundaries](GUARANTEES.md#authority-and-access) and the [grant example](VECTORS.md#open-a-grant).
