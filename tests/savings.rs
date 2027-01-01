mod common;
use common::{Memory, TestAnchor};
use newlin::store::ReadStore;
use newlin::{backup::*, parity::Parity, *};
use std::io::Result;
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountReads(Memory, AtomicUsize);
impl ReadStore for CountReads {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(name)
    }
    fn range(&self, name: &str, offset: usize, len: usize) -> Result<Vec<u8>> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.range(name, offset, len)
    }
}

#[test]
fn shared_block_is_decoded_once() -> Result<()> {
    let mem = Memory::default();
    let mut repo = create(&mem)?;
    for _ in 0..10 {
        repo.add(&b"same"[..], b"")?;
    }
    repo.rebuild_block_index()?;
    let reader = Repository::open_at(
        CountReads(mem, AtomicUsize::new(0)),
        repo.view_key()?,
        repo.snapshot(),
    )?;
    let report = reader.storage_savings()?;
    assert_eq!(report.deduplication.bytes, 36);
    // Ten manifests and one block, regardless of the index rebuild.
    assert_eq!(reader.storage().1.load(Ordering::Relaxed), 11);
    Ok(())
}

fn create(mem: &Memory) -> Result<RepositoryWriter<Memory>> {
    RepositoryWriter::create(mem.clone(), Owner::generate()?, TestAnchor::default())
}

fn physical(mem: &Memory, report: StorageSavings) {
    let objects = mem.0.lock().unwrap();
    let overhead = report.overhead;
    let total = report.payload_bytes
        + overhead.metadata_bytes
        + overhead.index_bytes
        + overhead.envelope_bytes
        + overhead.parity_bytes
        + overhead.unattributed_bytes;
    // V5 navigation caches and retry staging are outside the published inventory.
    assert_eq!(
        total,
        objects
            .iter()
            .filter(|(k, _)| !k.starts_with(['i', 'j', 'r']))
            .map(|(_, b)| b.len() as u64)
            .sum::<u64>()
    );
    assert_eq!(
        overhead.parity_bytes,
        objects
            .iter()
            .filter(|(k, _)| k.starts_with(['b', 'q', 'k', 'y']))
            .map(|(_, b)| b.len() as u64)
            .sum::<u64>()
    );
}

#[test]
fn build_identity() {
    let v = newlin::version();
    assert_eq!(v.name, "newlin");
    assert_eq!(v.cargo_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(v.spec_version, 5);
}

#[test]
fn snapshots_and_history() -> Result<()> {
    let mem = Memory::default();
    let mut repo = create(&mem)?;
    let empty = repo.storage_savings()?;
    assert_eq!(empty.logical_bytes, 0);
    assert_eq!(empty.deduplication.logical_percent, None);
    assert_eq!(empty.zstd.stage_percent, None);
    physical(&mem, empty);
    let data = [42; 1000];
    let first = repo.backup_streams(&mut [Stream::new("one", &mut &data[..])])?;
    let pin = repo.snapshot();
    let a = repo.snapshot_savings(first.id)?;
    assert_eq!(a.unique_raw_bytes, 1000);
    assert_eq!(a.deduplication.stage_percent, Some(0.0));
    assert!(a.payload_bytes < 1000);
    assert_eq!(a.zstd.bytes, 1000 - i128::from(a.payload_bytes));
    let second = repo.backup_streams(&mut [Stream::new("two", &mut &data[..])])?;
    let b = repo.snapshot_savings(second.id)?;
    assert_eq!(
        (b.deduplication.bytes, b.deduplication.stage_percent),
        (1000, Some(100.0))
    );
    assert_eq!(
        (b.zstd.bytes, b.zstd.logical_percent, b.zstd.stage_percent),
        (0, Some(0.0), None)
    );
    assert_eq!((b.payload_bytes, b.overhead.envelope_bytes), (0, 0));
    assert!(b.overhead.metadata_bytes > 0 && b.overhead.index_bytes > 0);
    let both = repo.storage_savings()?;
    assert_eq!(both.logical_bytes, 2000);
    assert_eq!(both.deduplication.logical_percent, Some(50.0));
    assert_eq!(both.zstd.stage_percent, a.zstd.stage_percent);
    assert_eq!(
        both.zstd.logical_percent,
        a.zstd.stage_percent.map(|n| n / 2.0)
    );
    physical(&mem, both);
    repo.add_with(&b"raw"[..], b"", Compression::Raw)?;
    repo.rebuild_block_index()?;
    let global = repo.storage_savings()?;
    assert_eq!(
        (global.logical_bytes, global.unique_raw_bytes),
        (2003, 1003)
    );
    assert_eq!(global.payload_bytes, a.payload_bytes + 3);
    physical(&mem, global);
    assert_eq!(repo.snapshot_savings(first.id)?, a);
    let old = Repository::open_at(mem.clone(), repo.view_key()?, pin)?;
    assert_eq!(old.storage_savings()?.logical_bytes, 1000);
    assert!(old.snapshot_savings(second.id).is_err());
    let mut wrong = first.id;
    wrong.0[31] ^= 1;
    assert!(repo.snapshot_savings(wrong).is_err());
    Ok(())
}

#[test]
fn parity_and_shared_indexes() -> Result<()> {
    let mem = Memory::default();
    let mut repo = create(&mem)?;
    let first = repo.backup_streams(&mut [Stream::new("one", &mut &b"first"[..])])?;
    repo.protect(Parity::Five)?;
    let initial = repo.storage_savings()?;
    physical(&mem, initial);
    for i in 1..=8u8 {
        repo.backup_streams(&mut [Stream::new("next", &mut &[i][..])])?;
    }
    repo.protect(Parity::Twenty)?;
    let all = repo.storage_savings()?;
    physical(&mem, all);
    assert!(all.overhead.parity_bytes > initial.overhead.parity_bytes);
    assert_eq!(repo.snapshot_savings(first.id)?.overhead.parity_bytes, 0);
    mem.0
        .lock()
        .unwrap()
        .retain(|name, _| !name.starts_with('k'));
    assert!(repo.storage_savings().is_err());
    assert!(repo.snapshot_savings(first.id).is_ok());
    Ok(())
}

#[test]
fn replay_and_strict_reads() -> Result<()> {
    let mem = Memory::default();
    let mut repo = create(&mem)?;
    let mut save = || {
        repo.backup_once(
            OperationId([7; 32]),
            BackupSource::Streams(&mut [
                Stream::new("one", &mut &b"abc"[..]),
                Stream::new("two", &mut &b"abc"[..]),
            ]),
        )
    };
    let a = save()?;
    assert_eq!(a.id, save()?.id);
    let report = repo.snapshot_savings(a.id)?;
    assert_eq!(
        (
            report.logical_bytes,
            report.unique_raw_bytes,
            report.payload_bytes
        ),
        (6, 3, 3)
    );
    assert_eq!(report.zstd.stage_percent, Some(0.0));
    assert_eq!(repo.storage_savings()?.logical_bytes, 6);
    let flip = |last: bool| {
        let mut map = mem.0.lock().unwrap();
        let pack = map.iter_mut().find(|(k, _)| k.starts_with('p')).unwrap().1;
        let pos = if last { pack.len() - 1 } else { 0 };
        pack[pos] ^= 1;
    };
    for last in [false, true] {
        flip(last);
        assert!(repo.storage_savings().is_err());
        assert!(repo.snapshot_savings(a.id).is_err());
        flip(last);
    }
    Ok(())
}
