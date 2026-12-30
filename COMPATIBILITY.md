# Compatibility policy

**Format 3 uses v0.6.0 as its compatibility baseline.** The reference revision is `ca5246c76d0ba52f13f8c73ee9067db9c251460f`. This policy concerns the interpretation of stored V3 data. The library remains experimental. It has no independent security audit or production durability qualification.

## Two directions

For every pair of releases supporting V3 from v0.6.0 onward, either reader must restore valid V3 repositories written by the other. An incompatible change requires a new storage format number. This applies to every data path, including a repository that uses an optional feature.

| Writer | Reader | Expected behavior |
| --- | --- | --- |
| v0.6.0 | Current V3 | Restore the contents and supported metadata, honor grants and decode existing parity |
| Current V3 | v0.6.0 | Same results with the unmodified reference reader |
| v0.2.0 | Current V3 | Keep the historical Windows example readable and extensible |
| Current V3 with explicit parity configuration | Pre-0.3.0 V3 | Upgrade the reader first. Those readers cannot interpret kind 50 |
| V1, V2 or unknown | Current V3 | Refuse before preparing writes. No in-place upgrade |

An application API change, a faster index cache or a different valid Zstandard frame need not change the format. Adding a field to a fixed-size record, requiring a new decoder or using a larger accepted page size can break old readers. Test every emitted variant. A feature being optional for a writer does not make its stored representation optional for a reader.

The commitment is to valid records. Rejecting invalid encodings remains required. Treat any discrepancy between published rules, the reference reader and existing writer output as a compatibility issue. Preserve the failing example and resolve it before shipping.

## How to check a change

1. Keep the original [reference examples](VECTORS.md) immutable. Compare decoded values and the exact deterministic encodings. For randomly sealed objects, reuse frozen ciphertext and compare restored bytes.
2. Run `cargo test --locked --release --test v3`, then `sh scripts/check-v3.sh` in a checkout with the v0.6.0 commit available. The script extracts the pinned source from Git. It uses separate stores for both directions, restores trees and streams, verifies content, appends a backup and checks the original grant.
3. Keep the historical Windows fixture and original parity vectors. Exercise each supported rate and size, failure beyond the group's budget, malformed data and unauthorized reads. Maintain cross-platform restores for supported filesystems.
4. Review any new write path against the grammar even if the tests pass. A finite set of repositories cannot prove compatibility for every input or a future implementation.

## What to retain

Keep the original reader, an independent copy of the repository, the matching manual and the correct secret. Store real credentials separately from the copy. A repository with the same format number can still be unreadable after loss of its secret, data, or required recovery information. Compatibility cannot guarantee future operation of a particular operating system or storage service.
