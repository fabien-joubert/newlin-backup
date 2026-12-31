//! Synthetic fixtures exchanged between builds by CI and scripts/check-v3.sh.
mod alternate;
mod exchange;
mod navigation;

use std::{fs, io::Result};
use steady_backup::{access::*, backup::*, diff::*, parity::*, store::*, *};

// Run on a fixture after both releases have used it. Compare in place without
// asking the older reader to understand the new Rust entry points.
#[test]
#[ignore = "requires a fixture after exchange::read"]
fn compare() -> Result<()> {
    let path = exchange::fixture();
    let key = fs::read(path.join("synthetic-secret"))?.try_into().unwrap();
    let repo =
        Repository::open_read_only(Disk::new(path.join("objects"))?, Credentials::Key(&key))?;
    let view = DiffView::Repository(&repo);
    let snapshots = repo.snapshots()?;
    let first = snapshots[0].id;
    let last = snapshots[2].id;
    let pair = diff::snapshots((&view, first), (&view, last), DiffMode::Verify, |entry| {
        // Filesystem timestamp precision can differ on the two machines.
        assert_eq!(entry.kind, ChangeKind::Metadata);
        Ok(())
    })?;
    assert!(pair.complete());
    let mut groups = 0;
    let history = diff::repositories(&view, &view, DiffMode::Fast, |group| {
        groups += 1;
        if group.left[0].id == first {
            assert_eq!(group.left[1].id, last);
        }
        Ok(())
    })?;
    assert!(history.complete());
    assert_eq!((groups, history.changes), (2, 0));
    let raw = fs::read(path.join("reader"))?;
    let key = ReaderKey::from_secret(raw[..32].try_into().unwrap(), raw[32..].try_into().unwrap())?;
    let reader = Reader::open(Disk::new(path.join("objects"))?, key)?;
    let selected = DiffView::Granted(&reader, &[1]);
    let file = diff::files(
        selected.named(first, "report.bin")?,
        DiffFile::external(&path.join("restored/report.bin")),
        DiffBytes::Positions,
        |_| panic!("different fixture bytes"),
    )?;
    assert!(file.complete() && file.left.restricted);
    Ok(())
}
