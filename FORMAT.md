# Steady Backup storage format 2

This document describes the package at `0c59a74`. Its signed history and repository objects retain the v2 encoding documented at `632fe4f`. Optional recovery state lives outside that history. V1 and unknown records are rejected. There is no in-place conversion or compatibility writer. Numbers below are decimal unless stated otherwise.

## Encoding and addressing

Write `R(k, ...)` for a definite CBOR array containing the unsigned integers 2 and k followed by definite byte strings in the given order. Use the shortest possible headers. Nested records are encoded into byte strings first. No additional fields, trailing data, indefinite lengths or platform-sized integers are accepted. Integers inside strings are big-endian. Sequence numbers, offsets, logical ends and lengths occupy eight bytes unless a field explicitly specifies another width. The object and record bound is 16 MiB.

`H(value)` is BLAKE2b-256. A keyed invocation uses a separate 32-byte key. IDs and digests occupy 32 bytes. Stored ciphertext consists of a fresh 24-byte nonce followed by libsodium XChaCha20-Poly1305-IETF combined output, including its 16-byte authentication tag. `Seal(key, aad, bytes)` denotes this layout. A signed container is `R(2, body, signature)`, with a detached 64-byte Ed25519 signature on the encoded body.

Storage keys use lowercase hex. Disk objects use a directory named by the last two characters of the key. S3 keys use the configured prefix followed by the key. No filesystem layout is required for a custom store.

| Prefix | Remaining characters | Meaning |
| --- | --- | --- |
| `c` | 16 hex digits | Signed publication sequence starting at 1 |
| `p` | 64 hex digits | Random pack ID |
| `o` | 64 hex digits | Digest of index ciphertext or a linked inventory page |
| `g` | 64 hex digits | Digest of the grant mailbox locator |
| `r` | 64 hex digits | Private keyed operation or attempt locator, or a recovery marker |
| `v2t` | 62 hex digits | Reserved S3 probe outside signed history |

The genesis key is `c0000000000000001`. Opening a writer probes this key and checks the owner identity and trusted anchor. A new namespace must be empty apart from recognized S3 probes. Directory contents and object listings are never proof of a complete history.

## Key hierarchy

Use independent random 32-byte seeds for each owner and each reader. The libsodium KDF derives 32 bytes with subkey number 1 and the eight ASCII bytes shown below. Never reuse an owner seed for another repository.

| Parent | Context | Role |
| --- | --- | --- |
| Owner | `SIGKEY01` | Ed25519 publishing seed. Its public key is the repository identity. |
| Owner | `VIEWKEY2` | Owner-wide read seed |
| Owner | `ANCHOR02` | External state encryption |
| View | `ROOTKEY1`, `INDEX002` | Private root and index encryption |
| View | `DEDUP001`, `GEARSEED` | Keyed plaintext lookup and the first eight bytes of the FastCDC seed |
| View | `IDENTITY`, `OPNAMES1`, `PROGRESS` | Operation intent, staging locator and staging encryption |
| View | `RECVRY02` | Optional external recovery record encryption |
| Reader | `READER01` | X-Wing key-pair seed |
| Reader | `DELEGSIG` | Separate signing seed, followed by the `SIGKEY01` derivation for requests |

Every new manifest, reference page and block gets an independent random key. Possession of an object ID or a version handle alone does not grant access.

## Publication and replay

A snapshot is `R(1, public_key, sequence, H(signed_root))`. The signed root body is `R(3, header, encrypted_private)`. The header is `R(4, public_key, sequence, previous_digest, H(delivery))`. Genesis has an all-zero previous digest. The private payload is `Seal(ROOTKEY1, header, R(14, directory, delivery))`. An empty delivery is a zero-length byte string. Genesis uses an empty directory.

A directory is `R(5, versions, blocks, rights, operations, pack_inventory)`. Each table is `R(37, search_runs, journal_changes)`. Search runs are oldest first, each a one-byte generation and a 32-byte root ID. Changes contain consecutive 32-byte delta roots from this publication only. Rebuilding the indexes replays deltas in publication order and publishes fresh search checkpoints without inventing new logical rows.

A run comprises encrypted B+ tree pages. The AAD is `R(12, public_key, table_number_u8)` using table numbers 0 through 3 in directory order. Page plaintext is `R(13, height_u8, rows)`. Each strictly sorted row contains a 32-byte key, two-byte value length and 1 to 4,096 value bytes. Height zero is a leaf. In a branch the key is the inclusive upper bound and the value is the child ID. Validate child height, upper bound and leaf order. Maximum height is 15. The row payload limit is 65,408 bytes.

Each table flushes at 32,768 pending keys or publication. Eight runs of the same generation produce an additional immutable search checkpoint. The latest row for a key wins. Earlier runs remain in storage. A lookup checks newer runs first. Transaction-local negative filters can skip a run only after observing all its keys. Hits still require authenticated reads and exact comparison.

The private pack inventory is empty or starts with a 32-byte predecessor ID followed by entries of 72 bytes. Each entry consists of the pack ID, complete ciphertext digest and byte length. An all-zero predecessor terminates the chain. Overflow pages are addressed by their digest through `o` keys. These auxiliary pages contain opaque physical descriptors and are authenticated through the private directory. They are not encrypted separately.

## Data and random access

FastCDC 2020 uses normalization level 1 with minimum, target and maximum sizes of 256 KiB, 1 MiB and 4 MiB. Start a new stream per file. Use the keyed plaintext digest to locate a duplicate and compare the entire decoded block before reuse. An empty file has no blocks.

Each pack concatenates ciphertext segments. Segment AAD is `R(kind, public_key)`. A capability has the following fixed layout.

| Offset | Bytes | Value |
| --- | ---: | --- |
| 0 | 32 | Digest of the encrypted segment |
| 32 | 32 | Pack ID |
| 64 | 8 | Byte offset |
| 72 | 8 | Ciphertext length |
| 80 | 32 | Secret segment key |

The version handle replaces the first four bytes of the manifest segment digest with the pack ID prefix to improve locality. Always verify the full digest in the independently authenticated capability.

- **Kind 7** carries `R(10, codec_u8, raw_length, payload)`. Codec 0 is raw and codec 1 is one Zstandard frame without a dictionary. Compression falls back to raw when the frame is at least as large as its input. Bound both window and decompressed output to 4 MiB.
- **Kind 8** carries `R(9, metadata, total_length, H(plaintext), depth_u8, entries)`. Metadata is at most 32 KiB.
- **Kind 11** carries reference entries directly. Each 120-byte entry holds an absolute exclusive logical end and a 112-byte capability. Depth zero points to content. Greater depths point to kind 11 pages. Every page has at most 512 entries. Depth is bounded by eight. Each subtree exactly covers its parent range with strictly increasing ends.

Positional reads search cumulative ends and authenticate the complete selected blocks before exposing bytes. A full restore additionally checks the ordered plaintext digest and length.

## Access and operations

A public recipient descriptor is `R(20, public_key, kem_public, request_verifier)`. The recipient ID is its digest. The mailbox name hashes `R(21, recipient_id, ordinal)`. A grant header is `R(22, public_key, recipient_id, ordinal, decision_sequence)`. A delivery is `R(23, grant_header, encapsulation, encrypted_capabilities)`. The X-Wing shared secret encrypts the concatenated selected manifest capabilities with AAD `R(24, grant_header, encapsulation)`. The signed publication commits to the complete delivery bytes. Only after durable publication can the writer release those bytes. For ordinals greater than one, the publisher first authenticates the preceding mailbox entry against its signed publication and confirms its durability.

The rights table uses recipient IDs for last ordinals, digests of `R(25, public_key, kem_public)` for revocation and digests of `R(26, recipient_id, version)` for explicit delegation mandates. Marker values are one byte with value 1. A delegation request signs `R(27, snapshot, sender, target, concatenated_version_ids)`. A recipient cannot delegate by default.

Operation IDs are caller-retained 32-byte values. An intent hashes `R(31, public_key, operation_id, domain_u8, parameters)` with the identity key. Domains 1 through 5 distinguish one stream, an ordered batch, a grant, a revocation and a signed delegation request. Single-stream parameters are `R(34, digest, length, metadata, compression_i32)`. Batch parameters hash the compression level and ordered `R(33, length, digest, metadata)` entries. Direct grants use `R(35, recipient, versions, delegable_u8)`. Revocation uses the recipient descriptor. Delegation binds the signed request.

Staging locators use keyed hashes of `R(28, public_key, operation_id)` and `R(29, intent, attempt, group)`. Use the same records as AAD. Each group holds at most 16 capabilities. The operations table stores `R(30, intent, outcome)` with a 32-byte outcome. It is the version ID, a batch count digest, an individual batch version or the decision sequence and ordinal padded with zeros. Batch child keys use the intent as key and the item number as input.

## External publication state

The anchor stores `Seal(ANCHOR02, "steady-anchor-v2", R(32, location, snapshot, pending_signed_root))`. The ASCII AAD is literal. Local location identity hashes `R(36, canonical_path_bytes, device_or_volume_u64, file_id_u64)`. S3 identity hashes the bucket base URL, a vertical bar and the prefix. This identity belongs to the publisher host and is deliberately separate from portable object data.

Publish and read back dependencies first. Persist the exact next signed root in the exclusive external anchor. Create the sequence object exclusively and read it back. Advance and read back the external anchor with an empty pending field. Recovery can only finish the exact reserved root. A conflicting successor, wrong location or missing trusted state prevents writable reopening. This protocol requires a trusted non-rollback anchor. It does not elect writers or reconcile separate offline histories.

## Optional recovery state

`recover_resumable` uses its own exclusive external record. The ticket is `Seal(RECVRY02, "steady-recovery-v2", R(38, snapshot, location, mode_u8))` where the snapshot is the encoded trusted pin, the location identifies the destination, and mode is 0 for `Snapshot` or 1 for `FullHistory`. Use the literal ASCII AAD. Authenticate the requested head before preparing the destination. On first use, require an empty destination, persist the ticket separately and compare its readback before enabling writes.

Set `digest = H(ticket)`. Create one immutable marker containing the 32 digest bytes at the key `r` followed by lowercase hex of `H(digest)`. This marker is outside signed history and is never needed for ordinary reads or replication. It carries no writer authority. A nonempty destination requires the authenticated ticket and its matching marker. Check the destination identity again when preparing a retry. The default `WriteStore::prepare_resume` calls `prepare`. An adapter with a special probe for partial namespaces must first call `RecoveryPermit::check`. The S3 adapter also checks the genesis if present and repeats the conditional create probe.

Traverse the signed chain backwards from the pin. Authenticate reused objects, confirm their durability and create missing ones exclusively. Keep the existing bytes on conflict and return an error. Recreate mailbox objects from the signed history. Publish genesis last, reopen the exact snapshot and verify the destination independently. There is no mutable transfer cursor. Each retry walks the chain again.
