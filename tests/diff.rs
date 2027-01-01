mod common;
use common::Memory;
use std::io::{self, Result};
use steady_backup::{access::*, backup::*, diff::*, parity::*, recovery::*, *};

static KEY: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[21; 32]).unwrap());
static FRESH: std::sync::LazyLock<Owner> =
    std::sync::LazyLock::new(|| Owner::from_secret(&[22; 32]).unwrap());

fn save(repo: &mut RepositoryWriter<Memory>, name: &str, mut bytes: &[u8]) -> Result<SnapshotId> {
    Ok(repo
        .backup_streams(&mut [Stream::new(name, &mut bytes)])?
        .id)
}

#[test]
fn versions_names_and_replay() -> Result<()> {
    let mem = Memory::default();
    let mut repo = RepositoryWriter::create(
        mem.clone(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let first = save(&mut repo, "path", b"ABCD")?;
    let old = repo.entries(first)?[0].version;
    let second = repo
        .backup_streams(&mut [
            Stream::new("path", &mut &b"AXBCD"[..]),
            Stream::new("other", &mut &b"ACD"[..]),
            Stream::new("binary", &mut &b"A\xFFCD"[..]),
        ])?
        .id;
    let before = mem.0.lock().unwrap().clone();
    let view = DiffView::Repository(&repo);
    let mut changed = None;
    let summary = diff::snapshots((&view, first), (&view, second), DiffMode::Fast, |d| {
        if d.kind == ChangeKind::Modified {
            assert_eq!(d.left.unwrap().version, old);
            changed = Some(d.right.unwrap().version);
        }
        Ok(())
    })?;
    assert_eq!(summary.changes, 3);
    assert!(summary.complete());
    assert_eq!(summary.left.selected.unwrap().id, first);
    let mut edits = vec![];
    let result = diff::files(
        view.version(old),
        view.version(changed.unwrap()),
        DiffBytes::Include,
        |e| {
            assert_eq!(e.bytes, Some((&b""[..], &b"X"[..])));
            edits.push((e.kind, e.left, e.right));
            Ok(())
        },
    )?;
    assert_eq!(result.changes, 1);
    assert_eq!(
        edits,
        [(
            ChangeKind::Added,
            ByteRange {
                offset: 1,
                length: 0
            },
            ByteRange {
                offset: 1,
                length: 1
            }
        )]
    );
    for (name, expected) in [
        ("other", ChangeKind::Removed),
        ("binary", ChangeKind::Modified),
    ] {
        let r = diff::files(
            view.named(first, "path")?,
            view.named(second, name)?,
            DiffBytes::Positions,
            |e| {
                assert_eq!(e.kind, expected);
                assert_eq!(
                    e.left,
                    ByteRange {
                        offset: 1,
                        length: 1
                    }
                );
                assert!(e.bytes.is_none());
                Ok(())
            },
        )?;
        assert_eq!(r.changes, 1);
    }
    assert!(view.named(second, "PATH").is_err());
    let equal = diff::files(
        view.version(old),
        view.named(first, "path")?,
        DiffBytes::Include,
        |_| panic!(),
    )?;
    assert_eq!(equal.changes, 0);
    assert_eq!(*mem.0.lock().unwrap(), before);
    Ok(())
}

#[test]
fn renames_require_unique_contents_and_metadata_is_separate() -> Result<()> {
    let mut repo = Repository::init(Memory::default(), &KEY)?;
    let mut empty = io::empty();
    let mut first = Stream::new("tag", &mut empty);
    first.metadata = b"before";
    let a = repo
        .backup_streams(&mut [
            Stream::new("Photo", &mut &b"unique"[..]),
            Stream::new("a", &mut &b"same"[..]),
            Stream::new("b", &mut &b"same"[..]),
            first,
        ])?
        .id;
    let mut second = Stream::new("tag", &mut empty);
    second.metadata = b"after";
    let b = repo
        .backup_streams(&mut [
            Stream::new("photo", &mut &b"unique"[..]),
            Stream::new("c", &mut &b"same"[..]),
            second,
        ])?
        .id;
    let view = DiffView::Repository(&repo);
    for mode in [DiffMode::Fast, DiffMode::Verify] {
        let mut changes = vec![];
        let r = diff::snapshots((&view, a), (&view, b), mode, |d| {
            changes.push(d);
            Ok(())
        })?;
        assert_eq!(r.changes, 6);
        assert!(r.complete());
        assert_eq!(changes[0].kind, ChangeKind::Removed);
        assert_eq!(changes[0].possible_rename.as_deref(), Some("photo"));
        assert_eq!(changes[4].kind, ChangeKind::Added);
        assert_eq!(changes[4].possible_rename.as_deref(), Some("Photo"));
        assert!(changes[1..4].iter().all(|d| d.possible_rename.is_none()));
        assert_eq!(changes[5].kind, ChangeKind::Metadata);
        assert!(changes[5].metadata_changed);
    }
    Ok(())
}

#[test]
fn rekey_and_history_multiplicity() -> Result<()> {
    let mut repo = Repository::init(Memory::default(), &KEY)?;
    let a = save(&mut repo, "file", b"first")?;
    let b = save(&mut repo, "file", b"first")?;
    let c = save(&mut repo, "file", b"second")?;
    repo.add(&b"unlisted"[..], &[])?;
    let (all, _) =
        repo.compact_snapshots(Memory::default(), &FRESH, Retention::All, Parity::Off)?;
    let (latest, _) =
        repo.compact_snapshots(Memory::default(), &FRESH, Retention::Latest(2), Parity::Off)?;
    let left = DiffView::Repository(&repo);
    for mode in [DiffMode::Fast, DiffMode::Verify] {
        let mut groups = Vec::new();
        let same = diff::repositories(&left, &DiffView::Repository(&all), mode, |g| {
            groups.push(g);
            Ok(())
        })?;
        assert!(same.complete());
        assert_eq!(same.changes, 0);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].left[0].id, a);
        assert_eq!(groups[0].left[0].verified, mode == DiffMode::Verify);
        assert_eq!(groups[0].left[1].id, b);
        assert_ne!(groups[0].right[0].id, a);
        assert_eq!(groups[1].left[0].id, c);
        let reduced = diff::repositories(&left, &DiffView::Repository(&latest), mode, |g| {
            if g.left.len() == 2 {
                assert_eq!(g.difference, Some(ChangeKind::Removed));
                assert_eq!(g.right.len(), 1);
            }
            assert!(!g.order_changed);
            Ok(())
        })?;
        assert_eq!(reduced.changes, 1);
    }
    let mut swapped = Repository::init(Memory::default(), &FRESH)?;
    for item in [b"second".as_slice(), b"first", b"first"] {
        save(&mut swapped, "file", item)?;
    }
    let r = diff::repositories(
        &left,
        &DiffView::Repository(&swapped),
        DiffMode::Fast,
        |g| {
            assert!(g.order_changed);
            assert!(g.difference.is_none());
            Ok(())
        },
    )?;
    assert_eq!(r.changes, 2);
    Ok(())
}

#[test]
fn disjoint_grants_do_not_reveal_hidden_entries_or_assert_deletion() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    let a = repo
        .backup_streams(&mut [
            Stream::new("shared", &mut &b"left"[..]),
            Stream::new("once", &mut &b"visible"[..]),
            Stream::new("hidden", &mut &b"secret"[..]),
        ])?
        .id;
    let b = repo
        .backup_streams(&mut [
            Stream::new("shared", &mut &b"right"[..]),
            Stream::new("once", &mut &b"visible"[..]),
            Stream::new("hidden", &mut &b"secret"[..]),
        ])?
        .id;
    let old = repo.entries(a)?;
    let new = repo.entries(b)?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let recipient = key.recipient()?;
    let receipt = repo.grant(&recipient, &[old[0].version, old[1].version])?;
    receipt.delivery?;
    let x = receipt.ordinal;
    let receipt = repo.grant(&recipient, &[new[0].version])?;
    receipt.delivery?;
    let y = receipt.ordinal;
    let reader = Reader::open(mem, key)?;
    let view = DiffView::Granted(&reader, &[x, y, x]);
    let result = diff::snapshots((&view, a), (&view, b), DiffMode::Verify, |change| {
        let name = change.left.unwrap().name;
        match name.as_str() {
            "shared" => assert_eq!(change.kind, ChangeKind::Modified),
            "once" => assert_eq!(change.kind, ChangeKind::OnlyVisible),
            _ => panic!("leaked an entry"),
        }
        assert!(change.possible_rename.is_none());
        Ok(())
    })?;
    assert_eq!(result.changes, 2);
    assert!(result.left.restricted && result.right.restricted);
    assert!(result.left.selected.is_none());
    assert!(view.named(b, "once").is_err());
    let file = diff::files(
        view.named(a, "shared")?,
        view.named(b, "shared")?,
        DiffBytes::Positions,
        |_| Ok(()),
    )?;
    assert!(file.left.restricted && file.changes > 0);
    let mut leaked = false;
    assert!(
        diff::files(
            view.version(old[2].version),
            view.version(new[0].version),
            DiffBytes::Include,
            |_| {
                leaked = true;
                Ok(())
            }
        )
        .is_err()
    );
    assert!(!leaked);
    let mut total = 0;
    let hist = diff::repositories(&view, &view, DiffMode::Verify, |g| {
        total += g.left.iter().map(|i| i.entries).sum::<usize>();
        assert!(g.left.iter().all(|i| i.created_unix_seconds.is_none()));
        Ok(())
    })?;
    assert!(hist.complete() && hist.left.restricted);
    assert_eq!(total, 3);
    assert_eq!(hist.changes, 0);
    let mixed = diff::repositories(&view, &DiffView::Repository(&repo), DiffMode::Fast, |g| {
        assert_eq!(g.difference, Some(ChangeKind::OnlyVisible));
        Ok(())
    })?;
    assert_eq!(mixed.changes, 4);
    let broken = DiffView::Granted(&reader, &[x, 999, y]);
    let partial = diff::snapshots((&broken, a), (&broken, b), DiffMode::Fast, |change| {
        assert!(matches!(
            change.kind,
            ChangeKind::Unverified | ChangeKind::Modified
        ));
        Ok(())
    })?;
    assert_eq!(partial.changes, 2);
    assert!(!partial.complete());
    assert_eq!(partial.left.issues[0].grant, Some(999));
    Ok(())
}

#[test]
fn damage_is_scoped_and_fast_is_not_verification() -> Result<()> {
    let store = Memory::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let a = repo
        .backup_streams(&mut [
            Stream::new("lost", &mut &b"damaged"[..]),
            Stream::new("healthy", &mut &b"old"[..]),
        ])?
        .id;
    let original = store.0.lock().unwrap().clone();
    let pack = original
        .keys()
        .find(|k| k.starts_with('p'))
        .unwrap()
        .clone();
    let b = repo
        .backup_streams(&mut [
            Stream::new("lost", &mut &b"damaged"[..]),
            Stream::new("healthy", &mut &b"new"[..]),
        ])?
        .id;
    let pristine = store.0.lock().unwrap().clone();
    let view = DiffView::Repository(&repo);
    store.0.lock().unwrap().get_mut(&pack).unwrap()[0] ^= 1;
    let fast = diff::snapshots((&view, a), (&view, b), DiffMode::Fast, |e| {
        assert_eq!(e.left.unwrap().name, "healthy");
        Ok(())
    })?;
    assert!(fast.complete());
    assert_eq!(fast.changes, 1);
    let mut changes = vec![];
    let checked = diff::snapshots((&view, a), (&view, b), DiffMode::Verify, |e| {
        changes.push(e.kind);
        Ok(())
    })?;
    assert!(!checked.complete());
    assert_eq!(checked.left.issues.len(), 1);
    assert_eq!(checked.right.issues.len(), 1);
    assert_eq!(changes, [ChangeKind::Modified, ChangeKind::Unverified]);
    let r = diff::repositories(&view, &view, DiffMode::Verify, |g| {
        assert_eq!(g.difference, Some(ChangeKind::Unverified));
        Ok(())
    })?;
    assert!(!r.complete());
    // Losing just the final manifest must not turn its name into a proven addition.
    let mut bad = pristine;
    *bad.get_mut(&pack).unwrap().last_mut().unwrap() ^= 1;
    *store.0.lock().unwrap() = bad;
    let s = diff::snapshots((&view, a), (&view, b), DiffMode::Fast, |e| {
        assert_eq!(e.kind, ChangeKind::Unverified);
        assert!(e.possible_rename.is_none());
        Ok(())
    })?;
    assert_eq!(s.changes, 1);
    assert!(!s.complete());
    Ok(())
}

#[test]
fn corrupt_final_block_invalidates_an_already_started_file_diff() -> Result<()> {
    use std::io::Read;
    let store = Memory::default();
    let mut repo = Repository::init(store.clone(), &KEY)?;
    let empty = repo.add(io::empty(), &[])?;
    // Pre-store the repeated full blocks. Only the short tail and the new
    // manifest need a new pack. The first decoder stripe can still be read.
    let block = 4 * 1024 * 1024;
    repo.add(io::repeat(0).take(block), &[])?;
    let before = store.0.lock().unwrap().clone();
    let length = 4 * block + 7;
    let big = repo.add(io::repeat(0).take(length), &[])?;
    store
        .0
        .lock()
        .unwrap()
        .iter_mut()
        .find(|(k, _)| k.starts_with('p') && !before.contains_key(*k))
        .unwrap()
        .1[0] ^= 1;
    let file = repo.open_file(big)?;
    assert_eq!(file.read_at(0, &mut [0])?, 1);
    assert!(file.read_at(length - 1, &mut [0]).is_err());
    let view = DiffView::Repository(&repo);
    let mut provisional = 0;
    let err = diff::files(
        view.version(empty),
        view.version(big),
        DiffBytes::Positions,
        |change| {
            assert_eq!(change.kind, ChangeKind::Added);
            provisional += change.right.length;
            Ok(())
        },
    )
    .unwrap_err();
    assert!(provisional > 0 && provisional < length);
    assert!(err.to_string().contains("right input"));
    Ok(())
}

#[test]
fn parity_used_independently_on_each_side() -> Result<()> {
    let mem = Memory::default();
    let mut repo = Repository::init(mem.clone(), &KEY)?;
    repo.set_parity(Parity::Ten);
    let a = save(&mut repo, "item", b"data")?;
    let version = repo.entries(a)?[0].version;
    mem.0.lock().unwrap().retain(|k, _| !k.starts_with('p'));
    let damaged = mem.0.lock().unwrap().clone();
    let view = DiffView::Repository(&repo);
    let diff = diff::files(
        view.version(version),
        view.version(version),
        DiffBytes::Positions,
        |_| panic!(),
    )?;
    assert_eq!(diff.changes, 0);
    assert!(!diff.left.recoveries.is_empty() && !diff.right.recoveries.is_empty());
    let s = diff::snapshots((&view, a), (&view, a), DiffMode::Verify, |_| panic!())?;
    assert!(s.complete());
    assert!(!s.left.recoveries.is_empty());
    assert_eq!(*mem.0.lock().unwrap(), damaged);
    Ok(())
}
