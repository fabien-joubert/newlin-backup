# Protocol V4 storage specification

V4 freezes the encoding used by [library 0.6.0](COMPATIBILITY.md). The first integer in every record is the fixed tag `03`. Writing `04` would change authenticated data, including key derivation inputs. Reject it. For an ordered procedure use [Implementing a reader](READER.md). Compare intermediate results with the [reference vectors](VECTORS.md). The reference writer uses binary CBOR and encrypted manifests. Hex in this document is a display convention.

A repository is one object namespace. The journal includes both the unlock record and the encrypted snapshot catalog. No external pin, cache, index or publication state is needed for normal use. Reject V1, V2, unknown formats and occupied incomplete namespaces before preparing writes. There is no conversion path. Numbers below are decimal unless stated otherwise.

## Encoding and addressing

Write `R(k, ...)` for a definite CBOR array containing the unsigned integers 3 and k followed by definite byte strings in the given order. Use the shortest possible headers. Nested records are encoded into byte strings first. No additional fields, trailing data, indefinite lengths or platform-sized integers are accepted. Integers inside strings are big-endian. Sequence numbers, offsets, logical ends and lengths occupy eight bytes unless a field explicitly specifies another width. The object and record bound is 16 MiB.

In each CBOR header the high three bits select the major type. Only types 4 (array), 0 (unsigned integer) and 2 (byte string) occur in the positions above. The low five bits encode 0 through 23 directly, or select 24, 25 or 26 for the next 1, 2 or 4 big-endian bytes. Reject other values, overlong encodings, wrong counts or widths, arithmetic overflow and reads beyond the enclosing slice. The two discriminants are unsigned 16-bit values encoded at shortest width. Fixed-width integers *inside* strings include leading zeros. Signed values use two's complement.

```text
R(50, u64(2), u8(10)) = 84 03 18 32 48 0000000000000002 41 0a
```

![The four array items are tag 3, kind 50, publication 2 in eight bytes and parity 10 in one byte. The array and string headers are shown in dark green.](scripts/manual/figures/format.svg "A parity policy record with zero-based byte offsets.")

`H(value)` is BLAKE2b-256. A keyed invocation uses a separate 32-byte key. IDs and digests occupy 32 bytes. Stored ciphertext consists of a fresh 24-byte nonce followed by libsodium XChaCha20-Poly1305-IETF combined output, including its 16-byte authentication tag. `Seal(key, aad, bytes)` denotes this layout. A signed container is `R(2, body, signature)`, with a detached 64-byte Ed25519 signature on the encoded body.

A record number identifies a layout in context. Some encodings exist only as hash inputs or authenticated associated data (AAD). Kinds 7, 8 and 11 select segment AAD, for example. A pack itself has no CBOR wrapper. Do not assign semantics to unlisted kinds or guess a trailing field.

Storage keys use lowercase hex. Disk objects use a directory named by the last two characters of the key. S3 keys use the configured prefix followed by the key. No filesystem layout is required for a custom store.

| Prefix | Remaining characters | Meaning |
| --- | --- | --- |
| `c` | 16 hex digits | Signed publication sequence starting at 1 |
| `p` | 64 hex digits | Random pack ID |
| `o` | 64 hex digits | Digest of index ciphertext or a linked inventory page |
| `g` | 64 hex digits | Digest of the grant mailbox locator |
| `b` | 16 hex digits | Copy number 0 through 4 of the exact signed genesis |
| `y` | 64 hex digits | Digest of a raw Reed-Solomon parity object |
| `k` | 64 hex digits | Locator for a copy of an encrypted parity catalog page |
| `q` | 64 hex digits | Signed protection directory, keyed by journal sequence (16), percentage (46) and copy number (2), all zero-padded hex |
| `r` | 64 hex digits | Private keyed operation or attempt locator, or a recovery marker |
| `i` | 64 hex digits | Optional signed navigation root, located with a view key |
| `j` | 64 hex digits | Random object holding independently authenticated navigation ranges |
| `v3t` | 62 hex digits | Reserved S3 probe outside signed history |

The genesis key is `c0000000000000001`. Read and validate this key before any write probe. The public header selects one unlock method. A new namespace must be empty apart from recognized S3 probes. Directory contents and object listings are never proof of a complete history.

## Unlock record and discovery

The key mode uses the single byte `00` as the unlock record. The caller supplies the random 32-byte owner seed. The password mode generates a fresh random owner seed and stores `R(39, salt, envelope)` with a random 16-byte salt. Derive a 32-byte wrapping key using libsodium Argon2id v1.3, opslimit 3 and memlimit 67,108,864 bytes (65,536 KiB, one lane, three passes, no extra secret or associated data). These parameters are fixed for this format. Passwords are nonempty byte strings. The 72-byte envelope is `Seal(wrapping_key, R(39, public_key, salt), owner_seed)`. Compare the derived owner identity to the public key before accepting either mode.

Discovery obtains the highest visible publication from disk shards or a paginated S3 list. For protected stores it also checks the separate `q` prefix. A signed protection directory can identify a missing tip. When primary genesis is absent or damaged, read the `b` copies before password unlock. Reject contradictory valid bootstrap copies. Apply the same signature, unlock and identity checks. Never store plaintext credentials in protection objects.

Verify the signed and encrypted roots at every sequence from one to the discovered bound. Check the origin, predecessor digests and the absence of an unlisted immediate successor. A gap requires an authenticated reconstruction. An inconclusive read, invalid chain or unresolved gap fails. A completely hidden suffix is undetectable on a fresh machine. Journal order determines the latest backup.

## Key hierarchy

Use independent random 32-byte seeds for each owner and each reader. The libsodium KDF derives 32 bytes with subkey number 1 and the eight ASCII bytes shown below. The contexts have no terminating zero. Equivalently, use keyed BLAKE2b with 32-byte output, empty message, parent seed as key, salt `LE64(1) || zero[8]` and personalization `context || zero[8]`. This little-endian subkey number belongs to the libsodium KDF only. Use Ed25519 seed key generation for signing identities and verify detached signatures on the exact bytes without prehashing. Never reuse an owner seed for another repository.

| Parent | Context | Role |
| --- | --- | --- |
| Owner | `SIGKEY01` | Ed25519 publishing seed. Its public key is the repository identity. |
| Owner | `VIEWKEY2` | Owner-wide read seed |
| Owner | `ANCHOR02` | External state encryption |
| Owner | `PRTYRQ01` | Binding for an application-held protection retry token |
| View | `PRTYID01`, `PRTYPG01` | Keyed parity catalog page address and page encryption |
| View | `ROOTKEY1`, `INDEX002` | Private root and index encryption |
| View | `DEDUP001`, `GEARSEED` | Keyed plaintext lookup and the FastCDC seed (first eight derived bytes as a big-endian u64) |
| View | `IDENTITY`, `OPNAMES1`, `PROGRESS` | Operation intent, staging locator and staging encryption |
| View | `RECVRY02` | Optional external recovery record encryption |
| Reader | `READER01` | X-Wing key-pair seed |
| Reader | `DELEGSIG` | Separate signing seed, followed by the `SIGKEY01` derivation for requests |

Every new manifest, reference page and block gets an independent random key. Possession of an object ID or a version handle alone does not grant access.

## Publication and replay

A journal position is `R(1, public_key, sequence, H(signed_root))`. The signed root body is `R(3, header, encrypted_private)`. The header is `R(4, public_key, sequence, previous_digest, H(delivery), unlock_record)`. Genesis has an all-zero previous digest and the unlock record. Later roots use an empty unlock field. The private payload is `Seal(ROOTKEY1, header, R(14, directory, delivery))`. An empty delivery is a zero-length byte string. For genesis, both fields of `R(14)` have zero length. Its plaintext is `84 03 0e 40 40`. The previous digest of publication `i > 1` is `H` of the entire stored `R(2)` at `i - 1`, including the signature. For no grant, the decision digest is `H(empty)`.

A directory is `R(5, versions, blocks, rights, operations, catalog, pack_inventory)`. Each table is `R(37, search_runs, journal_changes)`. Search runs are oldest first, each a one-byte generation and a 32-byte root ID. Generations run from 0 to 21, in non-increasing order with at most seven occurrences of any generation per table. Changes contain consecutive 32-byte delta roots from this publication only. Empty runs and changes are zero-length strings. Rebuilding the indexes replays deltas in publication order and publishes fresh search checkpoints without inventing new logical rows.

| Table | Number | Leaf key (32 bytes) | Leaf value |
| --- | --- | --- | --- |
| Versions | 0 | Manifest version handle | 112-byte manifest capability |
| Blocks | 1 | BLAKE2b-256 of decoded block keyed by `DEDUP001` | 112-byte block capability |
| Rights | 2 | Recipient ID or marker digest | Last positive grant ordinal (u64) or marker `01` |
| Operations | 3 | Operation ID or batch child key | `R(30, intent, outcome)` |
| Catalog | 4 | Two u64 values then 16 zeros | Policy, snapshot header or version handle |

A run comprises encrypted B+ tree pages. For each page ID read `o` plus its hex digits. Check that the entire value hashes to that ID and is at most 65,536 bytes. Decrypt with `INDEX002`. The AAD is `R(12, public_key, table_number_u8)` using table numbers 0 through 4 in directory order. Page plaintext is `R(13, height_u8, rows)`. Each strictly sorted row contains a 32-byte key, two-byte value length and 1 to 4,096 value bytes. Height zero is a leaf. In a branch the key is the inclusive upper bound and the value is the child ID. Validate child height, upper bound and leaf order. Maximum height is 15. The row payload limit is 65,408 bytes.

Each table flushes at 32,768 pending keys or publication. Eight runs of the same generation produce an additional immutable search checkpoint. The latest row for a key wins. Earlier runs remain in storage. A lookup checks newer runs first. Transaction-local negative filters can skip a run only after observing all its keys. Hits still require authenticated reads and exact comparison.

The private pack inventory covers this publication. It is empty or starts with a 32-byte predecessor ID followed by entries of 72 bytes. Each entry consists of the pack ID, complete ciphertext digest and byte length. An all-zero predecessor terminates the chain. Overflow pages are addressed by their digest through `o` keys. Each nonempty inventory slice, including the inline one, must contain 32 bytes and at least one complete entry, at most 65,608 bytes total. Pack sizes range from 1 byte to 16 MiB. Verify the digest at each link. The overflow pages contain opaque physical descriptors and are authenticated through the private directory. They are not encrypted separately.

## Snapshot catalog

Every user backup publishes one ordered set of entries in the same root as its content, catalog and optional operation outcome. A rights decision, a low-level version and an index rebuild leave the set of user backups unchanged. A snapshot ID has the publication sequence in its first eight bytes and 24 random bytes. Always compare the complete ID.

Starting with 0.3.0, an optional reserved catalog key of 32 zero bytes stores `R(50, sequence, rate)`. The sequence is the explicit configuration publication and the one-byte rate is 0, 5, 10, 15 or 20. This row contributes no user snapshot. The newest user header or explicit setting selects the policy. Without either, the setting is off. Existing repositories need no rewrite. Readers predating this extension cannot interpret the explicit configuration row, so upgrade all readers before using `configure_parity`.

Catalog keys concatenate two unsigned 64-bit integers and 16 zero bytes. A header at `(0, sequence)` stores `R(43, snapshot_id, flags, created_unix_seconds, entry_count)`. The first byte of flags is 1 for a directory tree and 2 for streams. A protected backup appends exactly one byte containing 5, 10, 15 or 20. A single byte of flags requests no parity. This recorded intent lets a replay finish protection after losing the commit response. Only the signed protection directory confirms coverage.

Catalog rows at `(sequence, ordinal)` hold version IDs, with contiguous ordinals starting at one. Rows are encrypted with the catalog table's index context. Full verification checks membership, names, counts, parent directories, manifests and content.

Each member manifest carries context `R(40, snapshot_id, descriptor)`. The descriptor is `R(41, entry_kind_u8, name_utf8, timestamp)`. Kinds 1, 2 and 3 mean directory, regular file and application stream. Directories have zero length. File and directory timestamps are signed 128-bit nanoseconds since the Unix epoch. Streams have an empty timestamp field and an opaque identifier. A low-level version has an empty context field.

Trees list parents before descendants and store relative paths with slash separators. The root is implicit. Names are unique within a snapshot. A grant exposes the name and metadata in each authorized manifest, including ancestor names in its path. It gives no catalog key.

Header and policy sequences are in `[2, journal_head]`. Stream backups require at least one entry. A directory tree can be empty. Every entry name is valid UTF-8 of length 1 through 4,096 bytes with no NUL. For time fields a reader converting to native timestamps must check representability, including negative values. See [path checks](READER.md#restore-the-file) before extraction.

## Optional navigation index

Navigation indexes never modify a signed publication. A reader can ignore every `i` and `j` object. These objects are outside the journal, the recovery inventory and the parity groups. Losing them costs performance. They cannot grant access, change a snapshot or establish freshness. Full verification of V4 data does not certify their availability.

### Binding and publication

Obtain the exact publication `P` of the snapshot by following authenticated predecessors from the selected head. Use the canonical `R(1, repository, sequence, digest)` for P. Match the entire snapshot ID and read the header from the selected V4 catalog. Derive two subkeys from the wide view seed by the same KDF rule as `INDEX002`. The eight ASCII bytes `PATHIDX1` derive the encryption key E and `PATHLOC1` derive the locator key L.

1. Form the private binding `A = R(1003, P, snapshot_id, u64(count), u8(kind))`. The kind is 1 for a tree and 2 for streams. Never publish A in clear.
2. For each one-byte slot t from 0 through 31, the key is `i` followed by the lowercase hex of keyed BLAKE2b-256 over `R(1004, A, u8(t))` using L. Probe in order to the first missing key. Keep the highest verified root encountered. Invalid occupied slots can be skipped. An inconclusive read or no usable root permits fallback to V4.
3. At this key check the repository signature in `R(2, body, signature)`. Require `body = R(1005, ASCII(storage_key), u8(t), ciphertext)`. Decrypt the ciphertext with E and A to get `R(1006, u8(level), link)`. The level is at most 23. An empty tree has count zero, level zero and a zero-length link. Every other root references a page.
4. Sign only after complete membership, ordinal, descriptor, parent and uniqueness checks. Ingest can use the rows the publisher itself just committed. A rebuild resolves V4 catalog ordinals 1 through count and authenticates each manifest. Read back newly created objects, then publish the root last. A replacement takes the next free slot. If none remains, signal failure and retain V4 access. A lost create response is accepted only after exact readback and durability confirmation.

### Navigation pages

A link is `R(1002, object_id, u32(offset), u32(length), digest)`. The object name is `j` followed by the lowercase hex of its random 32-byte ID. Each object holds at most 4 MiB of concatenated independent ciphertexts. Reject any range outside this bound. Check the exact length and unkeyed BLAKE2b-256 of the referenced ciphertext against the parent link before opening it with E and A. An owner-wide view key alone cannot replace a page under the signed root.

A page is `R(1007, u8(level), records)` of at most 65,536 plaintext bytes. Concatenate a two-byte big-endian length and that many bytes for each record. Require at least one record and no trailing data. The level must decrease by one on every edge.

- Level zero holds `R(1001, u64(ordinal), version_id, u64(size), descriptor)`. Use the exact `R(41, kind, name, timestamp)` descriptor and all validation rules from the V4 manifest. Ordinals must be positive and within count. Derive the path key from the entry.
- An internal record is `R(1008, inclusive_upper_key, link)`. The last key of each child must match its upper key. Its lower boundary is exclusive and comes from the previous child or inherited lower boundary. A reader may skip subtrees whose certified intervals cannot intersect the query.
- A tree key consists of parent path bytes, one zero byte and basename bytes. The implicit root has an empty parent path. A stream key consists of one zero byte and the complete stream name. Require strictly increasing unsigned byte order. No normalization or case folding occurs. For a directory seek its parent-prefix bytes including the separator, stopping before the prefix followed by `ff`. Validate the final count on a full walk.

The signed projection proves names at publication time. For a restore, independently compare the V4 catalog row and version handle, open the authorized manifest, compare the snapshot, name, type, timestamp and size, then verify every content block, total length and final digest. An inaccessible neighboring manifest cannot change the signed path proof. Without a usable proof, authenticate the catalog or return uncertainty.

### Resume tokens

These are application-held opaque values. They are never required in the repository. Derive `PATHCUR1` from the view seed or `GRNTCUR1` from the restricted reader seed. For a global view the scope digest is `H(P)`. For a restricted view start with `H(R(1010, repository, recipient_id))` and fold each distinct selected ordinal in ascending order as `H(R(1011, previous_digest, u64(ordinal), signed_delivery_position))`. Each position is an encoded `R(1, ...)`. Reauthenticate the grants.

Use `R(1012, scope_digest, snapshot_id, flags, directory)` as AAD. Flags contain three bytes for directory mode (0 or 1), requested manifest checking (0 or 1) and ordering version (1). Directory is empty for a full walk or the root. Seal the last accepted path key and resume strictly after that key. A rebuild changes physical page boundaries without changing this order. A valid older cursor can be replayed.

## Optional protection records

The protection catalog is separate from the user snapshot catalog. Its inputs are the authenticated physical objects from the complete history up to a pin, deduplicated by name and checked for consistent size and digest. They include publications, all five index trees and changes, inventory spill pages, grant mailboxes and packs with encrypted blocks, reference pages and manifests. Exclude temporary objects, abandoned data, retry staging and protection records themselves.

The codec identifier is ASCII `rs8-v1`. Each group uses the systematic GF(256) Vandermonde code of `reed-solomon-erasure` 6.0.0, with 1 to 20 data positions and up to four check positions. The format identifier describes the stored bytes. The current implementation uses [verified interpolation](PARITY-PROOF.md) for the coefficients and `tape-reed-solomon` 0.2.4 for bulk byte operations. Tests compare [reference parity bytes](VECTORS.md#original-parity-vectors) generated by the original implementation for every size and rate. Rows 0 to n−1 form the identity after normalization. The first `ceil(n × percentage / 100)` recovery positions immediately follow them. Appending later positions leaves earlier rows unchanged. Pack units and metadata units form separate groups. A unit concatenates its member bytes in descriptor order. Right-pad to the longest unit with virtual zeroes. A whole pack occupies one unit. Metadata units hold at most eight objects and no object crosses a boundary. Check objects are bare parity over the stored bytes, bounded by 16 MiB. Validate each original and each check against its expected length and digest before decoding. Verify every extracted object again, then apply the regular record and file checks.

For a byte-compatible generator, label GF(256) elements by their polynomial coefficients, bit 0 for the constant term. Addition is XOR. Multiply modulo `x^8 + x^4 + x^3 + x^2 + 1` (0x11d). For `n` inputs and `m` check rows, form `V[i,j] = i^j` in this field, with rows `0..n+m-1` and columns `0..n-1`, including `0^0 = 1`. Multiply V on the right by the inverse of its top n rows. Use the resulting rows n through n+m-1 in order. Apply the same coefficients independently at every byte position. See the [worked erasure](VECTORS.md#recover-a-missing-pack).

1. A page is `R(47, previous_id, groups)`. A zero previous ID terminates the chain. The group stream is nonempty and at most 256 KiB. Each row begins with a one-byte data count and a one-byte parity count. Each data unit starts with a one-byte member count. Only `c`, `g`, `o` and `p` objects can appear. Each member stores a one-byte name length, the ASCII storage key, a 32-byte digest and an unsigned four-byte byte count. The row ends with the ordered 32-byte parity digests.
2. The encrypted page is at most 262,272 bytes. The page ID is the keyed hash of the encoded page under `PRTYID01`. Store `Seal(PRTYPG01, R(46, public_key, page_id), page)` under each `k` locator. The suffix is `H(R(45, page_id, copy_u8))` in hex. Authenticate an existing copy before reusing its randomized ciphertext. Reject cycles, overlapping descriptors, invalid names and oversized units.
3. After writing and reading back the payloads and bootstrap copies, sign `R(44, journal_position, level_u8, codec, tail_id)` in a standard signed container. Store this under `q`. Copies are numbered 0 through 4 for each page, signed directory and bootstrap. Any intact authenticated copy is usable. Look for higher levels first within a sequence. Complete all copies before returning a successful receipt.
4. An ordinary append links the prior tail. When a higher level changes group descriptors, publish a new page chain, preserving old group membership and earlier parity positions. All objects remain immutable.
5. To persist a retry request, use `R(49, body, binding)`. The body is `R(48, journal_position, snapshot_id_or_empty, level_u8)`. The binding is the keyed hash of the body under `PRTYRQ01`. Verify it and the exact pin in the writer's history before resuming.

For each group require 1 to 20 data units, `ceil(n × level / 100) <= m <= ceil(n / 5)` checks, 1 to 8 objects per data unit, and a nonzero length per object and unit up to 16 MiB. For an `o` object the suffix must equal its digest in hex. The catalog must include the signed directory’s publication with the exact digest named in the position.

## Data and random access

FastCDC 2020 uses normalization level 1 with minimum, target and maximum sizes of 256 KiB, 1 MiB and 4 MiB. Start a new stream per file. Use the keyed plaintext digest to locate a duplicate and compare the entire decoded block before reuse. An empty file has no blocks.

Each pack concatenates ciphertext segments. Segment AAD is `R(kind, public_key)`. A capability has the following fixed layout.

| Offset | Bytes | Value |
| --- | --- | --- |
| 0 | 32 | Digest of the encrypted segment |
| 32 | 32 | Pack ID |
| 64 | 8 | Byte offset |
| 72 | 8 | Ciphertext length |
| 80 | 32 | Secret segment key |

The version handle replaces the first four bytes of the manifest segment digest with the pack ID prefix to improve locality. Always verify the full digest in the independently authenticated capability.

- **Kind 7** carries `R(10, codec_u8, raw_length, payload)`. Codec 0 is raw and codec 1 is one Zstandard frame without a dictionary. The writer skips compression for eight bytes or fewer and falls back to raw if compression saves nothing. Readers accept a larger valid frame. Require 1 to 4,194,304 decoded bytes. Raw length must match exactly. Bound payload, window and output each to 4 MiB. Require a zero dictionary ID, a matching content size if present, one complete frame consuming the payload, and exactly the declared output length.
- **Kind 8** carries `R(9, metadata, context, total_length, H(plaintext), depth_u8, entries)`. Metadata is at most 32 KiB.
- **Kind 11** carries reference entries directly. Each 120-byte entry holds an absolute exclusive logical end and a 112-byte capability. Depth zero points to content. Greater depths point to kind 11 pages. Every page has at most 512 entries. Depth is bounded by eight. Each subtree exactly covers its parent range with strictly increasing ends.

The manifest itself follows the same 512-entry limit. The writer emits a page as soon as the 512th entry fills a level. The reader also accepts exactly 512 inline entries. A zero-length file has depth zero, no references and the digest of the empty string. All other ranges require at least one entry. A leaf extent is at most 4 MiB. Check that a ciphertext length is at least 40 bytes and the sum of offset and length is at most 16 MiB before a range request.

Positional reads search cumulative ends and authenticate the complete selected blocks before exposing bytes. A full restore additionally checks the ordered plaintext digest and length.

## Access and operations

Use the libsodium `crypto_kem_xwing` seeded construction. The seed and shared secret are each 32 bytes, the public key is 1,216 bytes and the encapsulation is 1,120 bytes. Repository IDs, recipient IDs and request verification keys are 32 bytes each. The [reader procedure](READER.md#read-a-restricted-grant) gives the exact key schedule and checks.

A public recipient descriptor is `R(20, public_key, kem_public, request_verifier)`. The recipient ID is its digest. The mailbox name hashes `R(21, recipient_id, ordinal)`. A grant header is `R(22, public_key, recipient_id, ordinal, decision_sequence)`. A delivery is `R(23, grant_header, encapsulation, encrypted_capabilities)`. The X-Wing shared secret encrypts the concatenated selected manifest capabilities with AAD `R(24, grant_header, encapsulation)`. The signed publication commits to the complete delivery bytes. Only after durable publication can the writer release those bytes. For ordinals greater than one, the publisher first authenticates the preceding mailbox entry against its signed publication and confirms its durability.

The rights table uses recipient IDs for last ordinals, digests of `R(25, public_key, kem_public)` for revocation and digests of `R(26, recipient_id, version)` for explicit delegation mandates. Marker values are one byte with value 1. A delegation request signs `R(27, snapshot, sender, target, concatenated_version_ids)`. A recipient cannot delegate by default.

Operation IDs are caller-retained 32-byte values. An intent hashes `R(31, public_key, operation_id, domain_u8, parameters)` with the identity key. Domains 1 through 5 distinguish one stream, an ordered batch, a grant, a revocation and a signed delegation request. Single-stream parameters are `R(34, digest, length, metadata, compression_i32)`. Batch parameters hash the compression level and ordered `R(33, length, digest, metadata)` entries. Direct grants use `R(35, recipient, versions, delegable_u8)`. Revocation uses the recipient descriptor. Delegation binds the signed request.

Staging locators use keyed hashes of `R(28, public_key, operation_id)` and `R(29, intent, attempt, group)`. Use the same records as AAD. Each group holds at most 16 capabilities. The operations table stores `R(30, intent, outcome)` with a 32-byte outcome. It is the version ID, a batch count digest, an individual batch version or the decision sequence and ordinal padded with zeros. The reservation payload is the 32-byte intent. Each staging group stores 1 through 16 concatenated 112-byte block capabilities. Encrypt both forms with `PROGRESS` and derive their storage names with `OPNAMES1`. Group numbering starts at zero. Batch child keys use keyed BLAKE2b-256 with intent as key and the zero-based big-endian u64 item number as input. The batch count digest hashes the u64 count. Decision outcomes concatenate the u64 sequence, u64 ordinal (zero on revocation) and 16 zero bytes. Requests are at most 65,536 bytes and grant selections contain 1 to 1,024 distinct versions.

Domain 6 binds a snapshot retry to the hash of the snapshot kind byte, signed 32-bit compression level and ordered `R(42, descriptor, metadata, actual_length, actual_digest)` records. The outcome is the snapshot ID. This works for non-seekable inputs because the writer binds the operation only after consuming all entries. A retry of a committed operation checks the source again without uploading new packs.

## Publication protocol

Write and read back packs and index pages before creating the signed sequence object exclusively. A competing writer cannot replace an existing sequence. On conflict or uncertain publication, reopen and inspect the visible journal before proceeding. A failed operation may leave unreferenced immutable objects. Durable creation of the signed root publishes the snapshot even if the acknowledgement is lost.

## Optional anchored publication state

The low-level anchored writer additionally stores `Seal(ANCHOR02, "steady-anchor-v3", R(32, location, snapshot, pending_signed_root))`. The ASCII AAD is literal. Local location identity hashes `R(36, canonical_path_bytes, device_or_volume_u64, file_id_u64)`. S3 identity hashes the bucket base URL, a vertical bar and the prefix. This identity belongs to the publisher host and is deliberately separate from portable object data.

For this optional workflow, publish and read back dependencies first. Persist the exact next signed root in the exclusive external anchor. Create the sequence object exclusively and read it back. Advance and read back the external anchor with an empty pending field. Recovery can only finish the exact reserved root. A conflicting successor, wrong location or missing trusted state prevents writable reopening. This protocol requires a trusted non-rollback anchor. It does not elect writers or reconcile separate offline histories.

## Optional recovery state

`recover_resumable` uses its own exclusive external record. The ticket is `Seal(RECVRY02, "steady-recovery-v3", R(38, snapshot, location, mode_u8))` where the snapshot is the encoded trusted pin, the location identifies the destination, and mode is 0 for `Snapshot` or 1 for `FullHistory`. Use the literal ASCII AAD. Authenticate the requested head before preparing the destination. On first use, require an empty destination, persist the ticket separately and compare its readback before enabling writes.

Set `digest = H(ticket)`. Create one immutable marker containing the 32 digest bytes at the key `r` followed by lowercase hex of `H(digest)`. This marker is outside signed history and is never needed for ordinary reads or replication. It carries no writer authority. A nonempty destination requires the authenticated ticket and its matching marker. Check the destination identity again when preparing a retry. The default `WriteStore::prepare_resume` calls `prepare`. An adapter with a special probe for partial namespaces must first call `RecoveryPermit::check`. The S3 adapter also checks the genesis if present and repeats the conditional create probe.

Traverse the signed chain backwards from the pin. Authenticate reused objects, confirm their durability and create missing ones exclusively. Keep the existing bytes on conflict and return an error. Recreate mailbox objects from the signed history. Copy genesis last among journal publications. Complete any applicable protection transfer, reopen the exact snapshot and verify the destination independently. There is no mutable transfer cursor. Each retry walks the chain again.
