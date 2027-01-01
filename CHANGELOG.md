# Change log

## Unreleased

- Steady Backup is now **Newlin**. The GitHub repository is `newlin-backup` and the Cargo package and Rust crate are `newlin`. Test environment variables now use the `NEWLIN_` prefix.
- The V5 storage format, owner keys and restore report names are unchanged.
- Read the redesigned manual on GitHub Pages or download the same guide, reference and diagrams for offline use.

## 0.8.0

- Protocol V5 uses the canonical CBOR tag 5 and a four-field publication header.
- Supply `&Owner` for repository creation, opening, salvage and snapshot compaction. Generate and save the owner key before initializing an empty destination.
- A signed grant remains deliverable after revocation. The application maps verified public keys to accounts and devices.
- Initialization tests cover process exits, lost acknowledgements, unreadable results and concurrent creation. The publication proof checks the first committed record across restarts.
