mod common;
use common::Memory;
use newlin::{access::*, backup::*, *};
use std::{io::Result, sync::atomic::AtomicBool};

#[test]
fn bounded_and_ordered() -> Result<()> {
    let mut repo = RepositoryWriter::create(
        Memory::default(),
        Owner::generate()?,
        common::TestAnchor::default(),
    )?;
    let mut data = vec![7; 20 * 1024 * 1024 + 417];
    libsodium_rs::random::fill_bytes(&mut data[..6 * 1024 * 1024]);
    let (a, b, stats) = repo.batch(Compression::Zstd(1), |tx| {
        assert!(tx.set_parallelism(4, 1).is_err());
        assert_eq!(tx.set_parallelism(10, 16 * 1024 * 1024)?, 4);
        let a = tx.add(data.as_slice(), b"")?;
        assert!(tx.stats().reused_blocks > 0);
        let n = tx.stats().new_blocks;
        tx.set_parallelism(1, 8 * 1024 * 1024)?;
        let b = tx.add(data.as_slice(), b"")?;
        assert_eq!(tx.stats().new_blocks, n);
        Ok((a, b, tx.stats()))
    })?;
    assert!(stats.new_blocks > 0);
    for id in [a, b] {
        let mut out = Vec::new();
        repo.restore(id, &mut out)?;
        assert_eq!(out, data);
    }
    let before = repo.snapshot();
    assert!(
        repo.batch(Compression::Raw, |tx| {
            let _ = tx.add_cancellable(&data[..], b"", &AtomicBool::new(true));
            Ok(())
        })
        .is_err()
    );
    assert_eq!(before, repo.snapshot());
    Ok(())
}
#[test]
fn exclusive_commit() -> Result<()> {
    let store = Memory::default();
    let owner = Owner::generate()?;
    let secret = *owner.secret();
    let anchor = common::TestAnchor::default();
    let mut writer = RepositoryWriter::create(store.clone(), owner, anchor.clone())?;
    let id = writer.add(&b"data"[..], b"")?;
    let copy = Memory::default();
    *copy.0.lock().unwrap() = store.0.lock().unwrap().clone();
    let key = || Owner::from_secret(&secret);
    let view = Repository::open_at(copy.clone(), key()?.view_key()?, writer.snapshot())?;
    assert!(view.restore(id, std::io::sink()).is_ok());
    assert!(RepositoryWriter::open(copy, key()?, anchor.clone()).is_err());
    assert!(RepositoryWriter::open(store.clone(), key()?, common::TestAnchor::default()).is_err());
    store.0.lock().unwrap().remove("c0000000000000002");
    assert!(writer.add(&b"x"[..], b"").is_err());
    assert!(RepositoryWriter::open(store, key()?, anchor).is_err());
    Ok(())
}

#[test]
fn checked_length_aborts_the_whole_batch() -> Result<()> {
    let mut repo = Repository::init(Memory::default(), &Owner::generate()?)?;
    let before = repo.snapshot();
    let bytes = b"valid";
    let digest = Digest::of(bytes)?;
    for (mut input, size) in [
        (&b"valid and more"[..], 0),
        (&b"valid and more"[..], 5),
        (&b"val"[..], 5),
        (&b"wrong"[..], 5),
    ] {
        let len = input.len();
        let result = repo.batch(Compression::Raw, |tx| {
            tx.add_checked(&bytes[..], b"", 5, digest)?;
            assert!(tx.add_checked(&mut input, b"", size, digest).is_err());
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(len - input.len(), len.min(size as usize + 1));
        assert_eq!(before, repo.snapshot());
    }
    Ok(())
}

#[test]
fn ordered_parallel_publications_and_retries() -> Result<()> {
    let mem = Memory::default();
    let mut repo =
        RepositoryWriter::create(mem, Owner::generate()?, common::TestAnchor::default())?;
    let data = b"independent sources".repeat(20000);
    let digest = Digest::of(&data)?;
    let mut run = |bad: bool| {
        let mut a = data.as_slice();
        let mut b = data.as_slice();
        let mut c = data.as_slice();
        let size = data.len() as u64;
        let result = repo.add_parallel(
            &mut [
                ParallelInput {
                    operation: OperationId([1; 32]),
                    input: &mut a,
                    metadata: b"a",
                    size,
                    digest,
                },
                ParallelInput {
                    operation: OperationId([2; 32]),
                    input: &mut b,
                    metadata: b"b",
                    size,
                    digest,
                },
                ParallelInput {
                    operation: OperationId([3; 32]),
                    input: &mut c,
                    metadata: b"c",
                    size: if bad { size - 100 } else { size },
                    digest,
                },
            ],
            Compression::Zstd(1),
            Parallelism::default(),
        );
        if bad {
            assert_eq!(c.len(), 99);
        }
        result
    };
    assert!(run(true).is_err());
    let versions = run(true);
    assert!(versions.is_err());
    assert_eq!(repo.snapshot().sequence, 3);
    let receipt = repo.verify_all(1, |_| Ok(()))?;
    assert_eq!((receipt.blocks(), receipt.versions()), (1, 2));
    for n in 1..=2 {
        let id = repo.completed([n; 32])?.unwrap();
        let mut out = Vec::new();
        repo.restore_with(
            id,
            &mut out,
            Parallelism {
                workers: 1,
                queue_bytes: 4194304,
            },
        )?;
        assert_eq!(out, data);
    }
    Ok(())
}
