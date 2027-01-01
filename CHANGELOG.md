# Change log

## 0.8.0

- Protocol V5 uses the canonical CBOR tag 5 and a four-field publication header.
- Supply `&Owner` for repository creation, opening, salvage and snapshot compaction. Generate and save the owner key before initializing an empty destination.
- A signed grant remains deliverable after revocation. The application maps verified public keys to accounts and devices.
- Initialization tests cover process exits, lost acknowledgements, unreadable results and concurrent creation. The publication proof checks the first committed record across restarts.
