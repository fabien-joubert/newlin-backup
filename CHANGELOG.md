# Change log

## 0.8.1

### Backup and restore fixes

- Full repair can use an earlier parity catalog from the same signed history when the latest catalog is damaged. The recovery report records how far the restored parity protection extends.
- Single-file restores now reject plaintext destinations inside the local backup repository, including exports by scoped readers.
- Recovery and compaction reject overlapping source and destination directories or S3 prefixes before writing to the destination.
- Backups reject streams that end early or exceed their declared length. Reading stops at the first excess byte, including during parallel ingestion.

### Upgrading from 0.8.0

- Steady Backup is now **Newlin**. The GitHub repository is `newlin-backup` and the Cargo package and Rust crate are `newlin`. Test environment variables now use the `NEWLIN_` prefix.
- Update Rust imports from `steady_backup::` to `newlin::`. The V5 storage format, owner keys and restore report names are unchanged. Existing V5 repositories need no migration.
- Read the [redesigned manual](https://fabien-joubert.github.io/newlin-backup/) or [download the offline ZIP](https://fabien-joubert.github.io/newlin-backup/newlin-backup-v5.zip).

## 0.8.0

- Protocol V5 uses the canonical CBOR tag 5 and a four-field publication header.
- Supply `&Owner` for repository creation, opening, salvage and snapshot compaction. Generate and save the owner key before initializing an empty destination.
- A signed grant remains deliverable after revocation. The application maps verified public keys to accounts and devices.
- Initialization tests cover process exits, lost acknowledgements, unreadable results and concurrent creation. The publication proof checks the first committed record across restarts.
