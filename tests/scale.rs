mod common;
use common::Memory;
use std::{fs, io::Result, path::PathBuf, time::Instant};
use steady_backup::{access::*, backup::*, browse::*, parity::*, *};
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
#[ignore = "cross the 32768-row catalog flush boundary in one snapshot"]
fn large_stream_snapshot() -> Result<()> {
    let owner = Owner::generate()?;
    let path = std::env::temp_dir().join(format!(
        "steady-catalog-{}",
        libsodium_rs::utils::bin2hex(&owner.identity()?)
    ));
    fs::create_dir(&path)?;
    let path = Scratch(path);
    let key = Credentials::Key(owner.secret());
    let mut repo = Repository::init(Disk::new(&path.0)?, key)?;
    let names: Vec<_> = (0..32_769).map(|i| format!("export-{i}")).collect();
    let payloads: Vec<_> = (0u64..1024).map(u64::to_be_bytes).collect();
    let mut inputs: Vec<_> = (0..names.len())
        .map(|i| payloads[i % payloads.len()].as_slice())
        .collect();
    let mut streams: Vec<_> = names
        .iter()
        .zip(&mut inputs)
        .map(|(name, input)| Stream::new(name, input))
        .collect();
    let info = repo.backup_streams(&mut streams)?;
    drop(repo);
    let view = Repository::open_read_only(Disk::new(&path.0)?, key)?;
    assert_eq!(view.snapshots()?, [info]);
    let entries = view.entries(info.id)?;
    assert!(entries.iter().map(|e| &e.name).eq(&names));
    let mut last = vec![];
    view.restore((info.id, names.last().unwrap()), &mut last)?;
    assert_eq!(last, payloads[0]);
    let receipt = view.verify_all(1024, |_| Ok(()))?;
    assert_eq!(receipt.versions(), names.len() as u64);
    assert_eq!(receipt.blocks(), payloads.len() as u64);
    Ok(())
}

#[test]
#[ignore = "writes several GiB of private disposable objects"]
fn million() -> Result<()> {
    scale(false, 1_000_000)
}
#[test]
#[ignore = "high cardinality synthetic content"]
fn distinct() -> Result<()> {
    scale(
        true,
        if std::env::var_os("STEADY_MILLION_UNIQUE").is_some() {
            1_000_000
        } else {
            100_000
        },
    )
}
fn scale(distinct: bool, limit: u64) -> Result<()> {
    let key = Owner::generate()?;
    let secret = *key.secret();
    let path = std::env::temp_dir().join(format!(
        "steady-{}",
        libsodium_rs::utils::bin2hex(&key.identity()?)
    ));
    fs::create_dir(&path)?;
    let path = Scratch(path);
    let anchor = common::TestAnchor::default();
    let mut repo = RepositoryWriter::create(Disk::new(&path.0)?, key, anchor.clone())?;
    let mut start = 0;
    for end in [1000u64, 10000, 100000, 1000000]
        .into_iter()
        .filter(|n| *n <= limit)
    {
        let now = Instant::now();
        let stats = repo.batch(Compression::Raw, |tx| {
            for n in start..end {
                let mut data = [n as u8; 1024];
                data[..8].copy_from_slice(&if distinct { n } else { end }.to_be_bytes());
                let name = format!("synthetic/{n:08}");
                tx.add(&data[..], name.as_bytes())?;
            }
            Ok(tx.stats())
        })?;
        let write = now.elapsed();
        let unique = if distinct { end - start } else { 256 };
        assert_eq!(stats.new_blocks, unique);
        assert_eq!(stats.reused_blocks, end - start - unique);
        let pin = repo.snapshot();
        drop(repo);
        let now = Instant::now();
        repo = RepositoryWriter::open(
            Disk::new(&path.0)?,
            Owner::from_secret(&secret)?,
            anchor.clone(),
        )?;
        assert_eq!(repo.snapshot(), pin);
        assert_eq!(repo.verify()?, end);
        let verify = now.elapsed();
        let mut bytes = 0;
        for shard in fs::read_dir(&path.0)? {
            for obj in fs::read_dir(shard?.path())? {
                bytes += obj?.metadata()?.len();
            }
        }
        println!(
            "files={end} added={} write={write:.3?} verify={verify:.3?} stored_bytes={bytes}",
            end - start
        );
        start = end;
    }
    Ok(())
}

#[test]
#[ignore = "manual performance probe"]
fn levels() -> Result<()> {
    let data: Vec<_> = (0..32 * 1024 * 1024usize)
        .map(|i| ((i.wrapping_mul(311) ^ i.rotate_left(5)) % 251) as u8)
        .collect();
    // Give all fresh test stores identical boundaries for fair comparisons.
    // Reusing an owner secret across real repositories is forbidden.
    let synthetic = *Owner::generate()?.secret();
    for level in [0, -3, 1, 3, 9] {
        let mut baseline = None;
        let mode = if level == 0 {
            Compression::Raw
        } else {
            Compression::Zstd(level)
        };
        for workers in [1, 4] {
            let mem = Memory::default();
            let mut repo = RepositoryWriter::create(
                mem.clone(),
                Owner::from_secret(&synthetic)?,
                common::TestAnchor::default(),
            )?;
            let now = Instant::now();
            let id = repo.batch(mode, |tx| {
                tx.set_parallelism(workers, 16 * 1024 * 1024)?;
                tx.add(data.as_slice(), b"")
            })?;
            let write = now.elapsed();
            let now = Instant::now();
            let mut out = Vec::new();
            repo.restore(id, &mut out)?;
            assert_eq!(out, data);
            let bytes = mem.0.lock().unwrap().values().map(Vec::len).sum::<usize>();
            assert_eq!(*baseline.get_or_insert(bytes), bytes);
            println!(
                "level={level} workers={workers} write={write:.3?} restore={:.3?} stored_bytes={}",
                now.elapsed(),
                mem.0.lock().unwrap().values().map(Vec::len).sum::<usize>()
            );
        }
    }
    Ok(())
}

fn latency(label: &str, count: usize, mut run: impl FnMut(usize) -> Result<()>) -> Result<()> {
    let mut times = Vec::new();
    for i in 0..count {
        let now = Instant::now();
        run(i)?;
        times.push(now.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    let p50 = times[count / 2];
    let p95 = times[(count * 95).div_ceil(100) - 1];
    println!("{label} n={count} p50_ms={p50:.5} p95_ms={p95:.5}");
    Ok(())
}
#[test]
#[ignore = "local latency and throughput on disposable objects"]
fn read_latency() -> Result<()> {
    use std::io::{Read, sink};
    let owner = Owner::generate()?;
    let path = std::env::temp_dir().join(format!(
        "steady-perf-{}",
        libsodium_rs::utils::bin2hex(&owner.identity()?)
    ));
    fs::create_dir(&path)?;
    let path = Scratch(path);
    let mut repo =
        RepositoryWriter::create(Disk::new(&path.0)?, owner, common::TestAnchor::default())?;
    let reader = ReaderKey::generate(repo.snapshot().repository)?;
    let versions = repo.batch(Compression::Raw, |tx| {
        (0u64..1024)
            .map(|n| {
                let mut data = [n as u8; 1024];
                data[..8].copy_from_slice(&n.to_le_bytes());
                tx.add(&data[..], b"sample")
            })
            .collect::<Result<Vec<_>>>()
    })?;
    repo.grant(&reader.recipient()?, &versions)?.delivery?;
    let guest = Reader::open(Disk::new(&path.0)?, reader)?;
    let mut raw = vec![0; 32 * 1024 * 1024];
    libsodium_rs::random::fill_bytes(&mut raw);
    let large = repo.add_with(&raw[..], b"large", Compression::Raw)?;
    let owner = repo.read_session(ReadOptions::default())?;
    let session = guest.read_session(1, ReadOptions::default())?;
    for (name, session) in [("owner", &owner), ("grant", &session)] {
        let mut buf = [0; 1024];
        for v in &versions {
            session.open_file(*v)?.read_exact(&mut buf)?;
        }
        latency(&format!("{name} warm 1 KiB"), 2000, |i| {
            let n = (7919 * i) % 1024;
            session.open_file(versions[n])?.read_exact(&mut buf)?;
            assert_eq!(buf[..8], (n as u64).to_le_bytes());
            Ok(())
        })?;
    }
    latency("grant fresh session 1 KiB", 100, |i| {
        guest
            .read_session(1, ReadOptions::default())?
            .open_file(versions[i])?
            .read_exact(&mut [0; 1024])
    })?;
    for (label, f) in [
        ("uncached", repo.open_file(large)?),
        ("warm", owner.open_file(large)?),
    ] {
        let mut buf = [0; 4096];
        if label == "warm" {
            f.read_at(0, &mut vec![0; raw.len()])?;
        }
        latency(&format!("{label} random 4 KiB"), 200, |i| {
            let offset = (i * 104729) % (raw.len() - buf.len());
            assert_eq!(f.read_at(offset as u64, &mut buf)?, buf.len());
            assert_eq!(&buf[..], &raw[offset..offset + 4096]);
            Ok(())
        })?;
    }
    for workers in [1, 4] {
        latency(&format!("raw 32 MiB workers={workers}"), 20, |_| {
            repo.restore_with(
                large,
                sink(),
                Parallelism {
                    workers,
                    queue_bytes: 16 << 20,
                },
            )?;
            Ok(())
        })?;
    }
    latency("four simultaneous verified streams 128 MiB", 10, |_| {
        std::thread::scope(|scope| {
            let mut work = Vec::new();
            for _ in 0..4 {
                work.push(scope.spawn(|| {
                    repo.restore_with(
                        large,
                        sink(),
                        Parallelism {
                            workers: 1,
                            queue_bytes: 4 << 20,
                        },
                    )
                }));
            }
            for w in work {
                w.join().unwrap()?;
            }
            Ok(())
        })
    })?;
    Ok(())
}

#[test]
#[ignore = "two million logical files, native disk backend, several GiB of scratch space"]
fn two_million_protected_files() -> Result<()> {
    const COUNT: usize = 2_000_000;
    const BATCH: usize = 100_000;
    let owner = Owner::generate()?;
    let key = Credentials::Key(owner.secret());
    let path = std::env::temp_dir().join(format!(
        "steady-large-{}",
        libsodium_rs::utils::bin2hex(&owner.identity()?)
    ));
    fs::create_dir(&path)?;
    let path = Scratch(path);
    let store = || Disk::new(&path.0);
    let mut repo = Repository::init(store()?, key)?;
    repo.set_parity(Parity::RECOMMENDED);
    let payloads: Vec<_> = (0u64..1024).map(u64::to_be_bytes).collect();
    let start = Instant::now();
    for offset in (0..COUNT).step_by(BATCH) {
        let names: Vec<_> = (offset..offset + BATCH)
            .map(|i| format!("logical-{i:08}"))
            .collect();
        let mut data: Vec<_> = (offset..offset + BATCH)
            .map(|i| payloads[i % payloads.len()].as_slice())
            .collect();
        let mut streams: Vec<_> = names
            .iter()
            .zip(&mut data)
            .map(|(name, data)| Stream::new(name, data))
            .collect();
        let saved = repo.backup(&mut streams[..])?;
        assert_eq!(saved.entries, BATCH as u64);
        assert_eq!(saved.protection.unwrap().request.snapshot, repo.snapshot());
        println!(
            "committed {} logical files in {:?}",
            offset + BATCH,
            start.elapsed()
        );
    }
    let head = repo.snapshot();
    drop(repo);
    let reader = Repository::open_read_only_since(store()?, key, head)?;
    let list = reader.snapshots()?;
    assert_eq!(list.len(), COUNT / BATCH);
    let mut out = vec![];
    reader.restore((list.last().unwrap().id, "logical-01999999"), &mut out)?;
    assert_eq!(out, payloads[(COUNT - 1) % payloads.len()]);
    let receipt = reader.verify_all(65536, |_| Ok(()))?;
    assert_eq!(receipt.versions(), COUNT as u64);
    assert_eq!(receipt.blocks(), payloads.len() as u64);
    println!(
        "verified {} logical files in {:?} total",
        receipt.versions(),
        start.elapsed()
    );
    Ok(())
}
