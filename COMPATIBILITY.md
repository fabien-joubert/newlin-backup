# Protocol V4 compatibility

**V4 is the first protocol proposed for stabilization through human review.** Library versions 0.7.0 and 0.7.1 implement this specification. Independent security review and production durability qualification remain outstanding.

## One encoding

The library exposes `PROTOCOL = 4`. No version selector or migration is needed. V4 adopts the exact [record grammar](FORMAT.md) of the experimental V3 writer in library 0.6.0 at `ca5246c76d0ba52f13f8c73ee9067db9c251460f`. Keep the CBOR tag `03`, the authenticated strings `steady-anchor-v3` and `steady-recovery-v3`, and the S3 probe prefix `v3t` exactly as specified. These are byte constants. Substituting the protocol number would break interoperability. The [reference vectors](VECTORS.md) use the original bytes.

## Two directions

For every pair of supported releases from v0.6.0 onward, either reader must restore valid repositories written by the other. Either writer must also be able to continue a healthy repository after the other writer closes. There is one active publisher at a time. Neither handoff requires migration, a cache or the previous process's private state. An incompatible change requires a new protocol and an unambiguous wire discriminator. This applies to every data path, including a repository that uses an optional feature.

| Writer | Reader | Expected behavior |
| --- | --- | --- |
| v0.6.0 | V4 | Restore the contents and supported metadata, honor grants and decode existing parity |
| V4 | v0.6.0 | Same results with the unmodified reference reader |
| v0.2.0 | V4 | Keep the historical Windows example readable and extensible |
| V4 with explicit parity configuration | Pre-0.3.0 V3 | Upgrade the reader first. Those readers cannot interpret kind 50 |
| V1, V2 or unknown | V4 | Refuse before preparing writes. No in-place upgrade |

[Navigation](NAVIGATION.md) adds only independent `i` and `j` objects. Old readers ignore them and old writers can append unindexed snapshots. An authorized new publisher can add missing indexes later. The compatibility suite alternates writes on disk and on a loopback S3 server, then exercises the new view and a separate disk copy containing only original objects. The frozen S3 driver runs in the release's unit-test module to use its existing loopback exception. Production HTTPS checks are unchanged.

The compatibility guarantee covers the stored representation. The 0.6.0 reader can restore the valid bytes written here. It does not acquire the new salvage, inspection or historical search APIs. In this revision `IntegrityReport::healthy()` requires repository scope. Use `scope_clean()` for an individual file or tree. Consumers matching public events or constructing reports should review the added variants and fields.

An application API change, a faster index cache or a different valid Zstandard frame need not change the format. Adding a field to a fixed-size record, requiring a new decoder or using a larger accepted page size can break old readers. Test every emitted variant. A feature being optional for a writer does not make its stored representation optional for a reader.

The commitment is to valid records. Rejecting invalid encodings remains required. Treat any discrepancy between published rules, the reference reader and existing writer output as a compatibility issue. Preserve the failing example and resolve it before shipping.

## How to check a change

1. Keep the original [reference examples](VECTORS.md) immutable. Compare decoded values and the exact deterministic encodings. For randomly sealed objects, reuse frozen ciphertext and compare restored bytes.
2. Run `cargo test --locked --release --test v3`, then `sh scripts/check-v3.sh` in a checkout containing the v0.6.0 and v0.7.0 commits. The script extracts each pinned release and compiles the same disposable test driver against both libraries. It runs the original tree and stream checks and alternates A → B → A → B → A → B on a single store. It repeats with reversed roles and both unlock methods. Each process checks existing IDs, bytes, metadata, access and saved policy. The final process also reads through a simulated pack loss. The suite expects unindexed snapshots from 0.6.0 and indexed snapshots from 0.7.0 on both disk and loopback S3.
3. Keep the historical Windows fixture and original parity vectors. Exercise each supported rate and size, failure beyond the group's budget, malformed data and unauthorized reads. Maintain cross-platform restores for supported filesystems.
4. Review any new write path against the grammar even if the tests pass. A finite set of repositories cannot prove compatibility for every input or a future implementation.

Keep the release commit list in `scripts/check-v3.sh` current. Cross each new candidate directly with every supported release. Compatibility of A with B and B with C is insufficient evidence for A with C. CI runs the matrix on the checkout. Release publication requires a successful main build and a successful [single-snapshot qualification](ALGORITHMS.md#navigation-measurements) on the exact tagged commit. Both tag pushes and manual releases perform this check.

![A and B take turns on one store at 5%, 20%, Off, 10% and 15%. The sixth process reads with a simulated pack loss. Repeat with roles reversed.](scripts/manual/figures/compatibility.svg "The cross-release test alternates writers on one repository.")

## What to retain

Keep the original reader, an independent copy of the repository, the matching manual and the correct secret. Store real credentials separately from the copy. A repository with the same format number can still be unreadable after loss of its secret, data, or required recovery information. Compatibility cannot guarantee future operation of a particular operating system or storage service.
