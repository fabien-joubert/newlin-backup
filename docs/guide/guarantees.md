# Guarantees

These guarantees assume a trusted computer, a protected secret and a storage service that honors its write contract. They apply to the data the library actually reads and checks. V5 awaits human review before stabilization. The [guarantee matrix](../reference/GUARANTEES.md#guarantee-matrix) shows which claims are proved, tested or outside the proof model.

| No. | Guarantee | What it means |
| --- | --- | --- |
| 01 | Independent restore | An intact repository and its owner secret are enough to reopen it. The original machine and cache are optional. |
| 02 | [Exact file contents](../reference/PROOFS.md) | A successful full restore reproduces the saved bytes in order, bit for bit. A range read checks only the blocks it touches. |
| 03 | Confidentiality | Files and paths are encrypted. Storage can still reveal sizes, timing and reuse. |
| 04 | Integrity | Readers check signatures and authenticated data. A complete older copy can still look valid. |
| 05 | [Append-only history](../reference/PUBLICATION-PROOF.md) | Publishing adds a signed record and leaves previous snapshots intact. An interrupted write can leave unused objects. |
| 06 | Write checks | New objects are read back. A successful backup does not prove that older objects still exist. |
| 07 | [Optional parity](../reference/PARITY-PROOF.md) | A protected group with two check units can lose up to two units in total, including checks, if the necessary metadata survives. Parity is off by default. |
| 08 | Limited access | A restricted reader can restore versions granted to it. Revocation stops future grants and cannot erase past access. |
| 09 | File recovery | Salvage can recover complete, verifiable files across gaps. A recovered file proves neither the completeness nor the date of the backup. |
| 10 | Initialization | Only an empty destination can be initialized. A lost response can leave a valid signed first publication. |
| 11 | [Streaming backup and restore](../reference/ARCHITECTURE.md#streaming-backup-and-restore) | Back up a stream directly to S3 and restore a file to a stream without downloading the whole repository or staging the entire file locally. |
| 12 | [Read-only comparison](../reference/DIFF.md) | Compare files in one logical pass. A fast inventory compares recorded content. Full verification checks whether the selected bytes can still be read. |
| 13 | [Path lookup](../reference/NAVIGATION.md) | A signed index can locate a file without opening its neighbors. Restore verifies the selected version and all its bytes. A gap cannot prove that a path is absent. |
| 14 | [Scoped verification](../reference/INTEGRITY.md) | Choose one block, a file or a larger scope. A successful reconstruction keeps the original damage visible. A sample covers only the selected items. [Resuming a file](../reference/AUDIT-PROOF.md) still requires a complete file check. |
| 15 | [Retry an identified backup](../reference/PUBLICATION-PROOF.md) | Save the operation ID before starting. After a lost reply, reopen and retry with the same ID and identical input to avoid a duplicate snapshot. |
| 16 | [Distinct restored names](../reference/NAMING.md) | A tree restore keeps colliding entries separate and reports changes. The destination must support exclusive creation. A crash can leave an unfinished batch. |
| 17 | [Preview a restore](../reference/PREVIEW.md) | See proposed paths and space before writing. The default preview leaves the destination untouched. Strict execution stops if a planned file needs a different path. |
| 18 | [Resume a tree](../reference/RESTORE.md#resume-an-interrupted-tree) | Recheck existing files against the chosen snapshot. Keep local edits and restore missing content under available names. |
| 19 | [Check before backup](backup.md#check-a-folder-first) | List reachable source problems in one walk. Checked backup refuses to publish a partial snapshot. |
| 20 | [Check a restored folder](restore.md#check-the-restored-folder) | Reopen the folder and compare names and contents. Missing, different, extra or unreadable entries prevent a match. |
