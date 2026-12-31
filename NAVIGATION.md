# Browse a snapshot

Use `repo.browse(id, options)` to find a path, list one folder or walk a snapshot. The full snapshot ID selects one immutable backup. The same calls work on disk and S3. Opening the view is read-only.

![The signed index points to the photos page. The reader checks rank 42, its version, the manifest and all file bytes. Other pages can be skipped.](scripts/manual/figures/navigation.svg "A folder listing ends at the green page. Restoring a file continues through V4.")

## Restore one file

```rust,no_run
use steady_backup::{Credentials, Disk, Repository, SnapshotId};
use std::io::Result;

fn recover(password: &[u8], id: SnapshotId) -> Result<()> {
    let store = Disk::new("objects")?;
    let repo = Repository::open_read_only(store, Credentials::Password(password))?;
    let view = repo.browse(id, Default::default())?;
    view.restore_file("photos/a.jpg", "recovered.jpg")?;
    Ok(())
}
```

Choose a destination under an existing, trusted parent outside the repository. The library stages the file, checks every byte and installs it exclusively. It refuses to overwrite an existing destination. Use `restore_path(path, writer)` for a stream of output bytes. Discard streamed output on any error.

In a stream snapshot call `restore_named("photos/a.jpg", writer)`. The slash is part of an opaque stream name. A directory has no stream equivalent. `entries`, `restore((id, name), writer)` and whole-tree restoration retain their original ordering and global checks.

## List a folder

The empty string selects the tree root. Use exact UTF-8 spelling and forward slashes. The limit is 1 through 65,536 entries. Results include direct children only, ordered by the bytes of their names.

```rust,no_run
use steady_backup::{store::ReadStore, browse::SnapshotView};

fn list<S: ReadStore>(view: &SnapshotView<'_, S>) -> std::io::Result<()> {
    let mut next = None;
    loop {
        let page = view.read_dir("photos", next.as_deref(), 100)?;
        for entry in page.entries {
            println!("{}", entry.name);
        }
        if page.report.complete { return Ok(()) }
        next = page.next;
    }
}
```

An exact multiple of the page size can end with an empty page. Opening a directory on an indexed tree checks that it exists. An empty directory, a missing path and an unreadable directory are different outcomes. A restricted view reports only the authorized projection.

## Pause and resume

`stream` orders tree entries by parent path, then basename. Stream snapshots use the complete stream name. A visitor returns `Ok(true)` to continue, `Ok(false)` to pause after accepting the entry, or an error to stop. Only a successful report with `complete` set proves that the selected suffix ended. A callback error is never retried automatically.

```rust,no_run
use steady_backup::{store::ReadStore, browse::SnapshotView};

fn pause<S: ReadStore>(view: &SnapshotView<'_, S>) -> std::io::Result<()> {
    let mut count = 0;
    let mut saved = None;
    let report = view.stream(None, |entry, position| {
        println!("{}", entry.name);
        count += 1;
        if count == 417 {
            saved = Some(position.cursor()?);
            return Ok(false);
        }
        Ok(true)
    })?;
    if !report.complete {
        let rest = view.stream(saved.as_deref(), |entry, _| {
            println!("{}", entry.name);
            Ok(true)
        })?;
        assert!(rest.complete);
    }
    Ok(())
}
```

The cursor is generated only when requested. A cursor saved after entry 417 resumes at 418 even if the application reopens the repository, changes page size, appends another backup or rebuilds the index. If the last durable cursor was 400, entries 401 through 417 are replayed. Commit an entry's effects and its cursor together when duplicates matter.

Tokens are encrypted and authenticated. A different repository, snapshot, reader, delivery selection, directory, traversal mode or verification level invalidates the token. An older valid token can still be replayed. It confers no authority, freshness or proof of processing.

## What was checked

| Request | Evidence on a healthy indexed owner view |
| --- | --- |
| `lookup` or a listing | A signed snapshot binding and authenticated pages establish names and declared metadata. Payload availability is unknown. |
| `BrowseOptions { verify_manifests: true, ..Default::default() }` | Additionally check the selected V4 catalog rows, versions and manifests. The contents can still be damaged. |
| `restore_path` or `restore_file` | Check the rank, version capability, snapshot, exact descriptor, length and final content digest. Use available owner parity. Only success certifies the complete bytes. |

`indexed()` tells whether the signed root was available when the view opened. Individual pages are checked on use. A traversal report identifies the actual read path, manifest checks, sort work, index errors and V4 incidents. To inspect physical protection separately, use [the integrity checks](PARITY.md).

Use `reader.browse(id, &[1, 3], options)` for signed deliveries 1 and 3. This view never reads the owner index or the owner's recovery keys. It authenticates the selected grants and their manifests, filters by full snapshot ID and merges duplicate versions. A granted file can reveal its parent names. A listing shows only explicit grants, so an ungranted directory can be absent even when a descendant is readable. Use `stream` to discover all visible paths. An empty projection says nothing about hidden siblings.

## Missing or damaged evidence

- If the required index proof is unavailable before the first result, reopen the relevant V4 manifests under the sort budget. A failure after emission stops traversal. Reopen or resume with a saved position. Do not treat partial output as complete.
- `PathLookup::Absent` requires evidence for the selected scope. `Ambiguous` means more than one candidate. If gaps preclude uniqueness, `Indeterminate` can carry a manifest-authenticated entry, a delivery ordinal for restricted access and the error kind. The entry gives the original snapshot ID and version.
- Never install a file by name on an uncertain match. To select a candidate explicitly use `repo.restore(entry.version, writer)` or `reader.restore(ordinal, entry.version, writer)`. Only a complete decode authenticates the bytes. For wider damage use [salvage](SALVAGE.md).

## Build or repair the index

New backups collect rows during ingest. After publication and requested protection, the owner writes and reads back the new pages, then publishes a signed root. Call `writer.last_index_attempt()` immediately after backup. An index failure leaves the successful V4 receipt and parity outcome intact. An interrupted attempt can leave unreachable objects.

For a snapshot written by an older release, or after a failure, call `writer.build_path_index(id, options)?`. This checks an existing index or constructs a replacement without another journal commit. Reopen the view afterwards. Original V4 records stay unchanged. A repository copied without the optional objects remains usable. Each snapshot pays for its own metadata pages, including 32 bytes per version handle.

`sort_bytes` defaults to 16 MiB and accepts at least 16 KiB. It bounds accounted sort batches. The V4 page and payload caches, merge heads, I/O buffers, decrypted navigation pages, diagnostics and caller-owned results are separate. Temporary runs outside the repository contain only encrypted, authenticated metadata. An ephemeral key and position bind each record. Normal completion, cancellation and errors release these files. Abrupt termination can leave encrypted scratch data. Disable scratch with `temporary: false` to use repeated scans. This can be expensive on S3.

See [the wire layout](FORMAT.md#optional-navigation-index) and [the cost model and tests](ALGORITHMS.md#snapshot-navigation).
