# Architecture and integrity

A V5 repository is a collection of immutable objects. Publication order comes from a signed journal. A user snapshot selects an ordered set of file or stream versions. A new journal entry can also change permissions or indexes without creating a user snapshot.

## Recover every verifiable file

The architectural goal is to recover every accessible, authorized file version whose complete contents can still be authenticated. Damage to one manifest, catalog row or journal link should have the smallest possible effect on unrelated files. Keep the source immutable throughout diagnosis and recovery.

| Operation | Evidence required | Result |
| --- | --- | --- |
| Ordinary restore | A trusted view, an exact version and all its authenticated references | Verified bytes in the selected view |
| [Historical recovery](PARITY.md#search-older-protection) | A signed protection directory on the selected history and a matching object | Reconstructed bytes without moving the selected position |
| [Salvage](SALVAGE.md) | An independently verified publication or grant, the exact capability and all content checks | A separate file per selected version, with journal gaps recorded |
| Resume publication | The normal writer checks and exclusive authority | A new signed decision. Salvage results confer no authority |

A normal reader can use an older directory to reconstruct a shared block while preserving the metadata of the requested version. A salvage reader can verify a disconnected publication and its supporting protection separately. Neither can prove that a provider disclosed the latest backup.

## Diagnosing a source

All directory backups use the same path rules, source checks and publication boundary. Choose the operation according to whether the pass should save data.

| Operation | Source walk | Repository effects |
| --- | --- | --- |
| `diagnose_tree(path, on_issue)` | Stream problems in filesystem enumeration order. No repository needed. | None |
| `repo.diagnose_tree(path, on_issue)` | Also reject local repository overlap. | No object requests, including on S3 |
| `repo.backup_tree_checked(path, on_issue)` | Ingest in ordinary V5 order until a source problem occurs. Continue inspecting accessible entries. | Publish only on a clean walk. Earlier staged objects can remain unreferenced. |
| `repo.backup_tree(path)` | Stop at the first error. | Same publication boundary |

Inspect `BackupDiagnostics::is_clean()` after a standalone check. A successful call can return a list of problems through the callback. Counters exclude the implicit root. `bytes_read` includes readable prefixes. `issues` counts observations, so a link with an invalid name can contribute twice. Retain the native `PathBuf` when two invalid names could have the same lossy display. Callbacks receive local plaintext paths.

- Symbolic links, including cycles and dangling links, and Windows reparse points are reported without following them. Special files are never opened as ordinary files.
- The scanner reports non-UTF-8 names, reserved devices, invalid components and V5 length or depth violations. Accessible children of an incompatible directory are still inspected. Case and Unicode distinctions remain valid.
- Read errors include the affected path, operation and I/O error kind. An enumeration error can identify only its parent. Inaccessible descendants cannot be listed. A size change or a failed stability check blocks publication.
- A callback error stops the scan. A storage error during ingestion also stops it. A source issue makes checked backup return `BackupError::Failed` before signing a snapshot. Later publication uncertainty and protection failures retain the ordinary backup semantics.

Keep the source and its ancestors stable. A scan can detect many changes during a read but cannot freeze concurrent writers or detect a directory entry silently omitted by the filesystem. Use a filesystem snapshot for a point-in-time view. A clean standalone check never exempts a later backup from checking the source again. See [the example](../guide/backup.md#check-a-folder-first) and [costs](ALGORITHMS.md#source-diagnostics).

## From input to publication

The [atomic publication proof](PUBLICATION-PROOF.md) covers competing writers, lost replies and replay of identified backups in one retained namespace.

![The input A, B, A, C stores A once. Four references preserve the order. The private directory commits with the signed journal entry before optional protection.](../figures/architecture.svg "Deduplication preserves the logical order of a file.")

The writer splits a file or stream into ordered blocks and compares duplicate candidates byte for byte. It compresses a new block only if doing so saves space, then seals it in a pack. The manifest references both reused and new segments. The signed journal commits the private directory and any delivery. Optional protection follows publication.

A pack contains ciphertext segments. A capability identifies an exact interval, its digest and its independent decryption key. Each manifest describes one logical version, binds its ordered content and metadata, and points to blocks directly or through reference pages. Deduplication shares blocks across versions in the repository. It also shares their exposure to loss.

The directory contains five tables. Versions resolve handles to manifests. Blocks enable exact reuse. Rights record decisions. Operations bind retry IDs to outcomes. The catalog links user backups to versions. Each table carries searchable roots and the changes published at that position. Replaying authenticated changes can rebuild derived search indexes. That cannot recreate missing file bytes.

## Streaming backup and restore

Within V5 limits, `Stream` accepts a non-seekable Rust `Read` with no known length. The writer processes blocks incrementally and uploads packs of at most 16 MiB. Supply an expected size or digest when an early end of input must be detected.

When you set `Stream::size`, Newlin checks for an early end and stops at the first excess byte, including when it rereads a snapshot for an identified retry. The [read bound](PROOFS.md#checking-a-known-input-length) also applies to `Batch::add_checked` and parallel inputs. A failure prevents publication of the affected input. Packs already staged for a valid prefix can remain in storage.

Given a version ID, `Repository::restore` sends verified blocks in order to a `Write` destination. On healthy S3 storage the reader fetches metadata and byte ranges for the selected version. Neither direction requires a local repository mirror or a whole-file staging buffer. Accept the complete output only after success, since the final length and digest checks can fail after bytes have been emitted.

For a [snapshot walk](NAVIGATION.md), the writer signs a separate ordered index. Its root binds the original publication and the complete snapshot ID. A reader can authenticate a branch without reading other manifests. The signed V5 catalog, the authorized version and its content checks remain essential to a targeted restore. A restricted reader derives its visible names from grants alone. A missing index cannot invalidate a committed backup.

For random access, `VirtualFile::read_at` checks the blocks it touches. Even a one-byte read can require a full block. Content buffers are bounded independently of file length. Journal discovery, catalog entries, caches and parity recovery can add memory use and storage requests.

## What a successful operation establishes

| Event | Evidence | What may still fail |
| --- | --- | --- |
| Data written before publication | Individual objects read back | A crash can strand unreachable ciphertext |
| Journal root durably created | One signed decision includes content, indexes, catalog and any operation outcome | A lost response can leave the caller uncertain |
| Protection requested | The selected level is recorded | Parity can still be incomplete |
| Protection finalized | A signed directory binds the exact journal position and check data | Later loss or corruption can exhaust a group |
| File restored | The selected content passed the final checks | Other files or the source store can still be damaged |
| Copy strictly verified | A fresh scan succeeded for this location and position | The provider can lose or withhold data later |

Publish dependencies first, then exclusively create the next root. The prior published state remains usable after an interrupted preparation. Reopen after an uncertain result. An operation ID saved before a retryable request lets the publisher distinguish a retry with identical input from a new request. An ordinary new backup expresses new intent.

A protection failure after commit leaves a real snapshot. With a returned retry request, `resume_protection` can finish that step without reading the original input. Never infer coverage from the configured percentage alone. A grant likewise has two separate outcomes, the signed decision and delivery to a mailbox.

A receipt identifies what was published. A [physical inspection](PARITY.md#inspect-physical-protection) measures the remaining tolerance of the groups actually read. Reusing an old descriptor or an authenticated writer cache cannot establish the continued presence of the referenced object.

## Bitwise restoration

Let X be the sequence of bytes actually accepted from a stable input for one committed version. A successful full restore must produce X, in order, even after reconstruction. This statement assumes a trusted publisher and reader, correct cryptographic and codec implementations, intact secrets, the usual digest and authentication assumptions, and an output sink that faithfully stores the bytes it accepts.

1. Splitting partitions X into consecutive pieces. The writer accumulates a digest and length over the original ordered bytes. Reusing an existing block requires comparing the entire decoded candidate with the input piece.
2. Each stored block is raw or losslessly compressed. Authentication binds its ciphertext to the capability and segment context. A replacement recovered by parity must pass the original length and digest checks before normal processing.
3. The authenticated manifest fixes the total length, digest and ordered references. Each reference page partitions its parent's interval into strictly increasing, contiguous subintervals ending exactly at the parent limit. Induction over the depth gives complete coverage without a gap or duplicate interval.
4. Every decoded piece must have the declared extent length. Concatenation in reference order yields the original byte sequence under the assumptions above. The reader independently checks the total length and full ordered plaintext digest and propagates write and flush failures.

A zero-byte file has no blocks. Its digest still has to match. Two fresh backups of X may have different ciphertext, IDs and layout because the writer uses fresh randomness. A repaired immutable object, by contrast, must match the original stored bytes.

## Where the guarantee ends

- A stream ending early can look complete. Supply a trusted length or digest when that matters. Correct restoration of the accepted prefix cannot recover bytes that never reached the writer.
- A live directory walk cannot freeze concurrent changes across files. Use a stable source or filesystem snapshot for point-in-time consistency.
- A portable tree preserves ordinary file bytes, relative names, empty subdirectories and modification times subject to destination precision. Permissions, ownership, extended attributes and hard-link relationships are outside V5. Symbolic links and special files abort capture. A tree restore [adapts colliding names](NAMING.md) locally and records the mapping outside the repository.
- A reader can deliver a valid prefix before discovering a later error. Reject the entire failed stream. A process crash can leave private temporary plaintext. Atomic publication of one output file does not make a whole tree restore atomic.
- Content integrity, availability and freshness are separate properties. See the [threat scenarios](GUARANTEES.md#threat-scenarios) and the [algorithmic costs](ALGORITHMS.md).
