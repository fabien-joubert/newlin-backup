use std::{
    fs,
    io::{Cursor, Result},
    process::Command,
};
use steady_backup::{access::*, backup::*, parity::*, store::*, *};

struct Cut(Disk, u8, bool);
impl WriteStore for Cut {
    fn is_empty(&self) -> Result<bool> {
        self.0.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let cut = key.as_bytes()[0] == self.1;
        if cut && !self.2 {
            std::process::exit(64)
        }
        self.0.create(key, bytes)?;
        if cut {
            std::process::exit(64)
        }
        Ok(())
    }
}
impl ReadStore for Cut {
    fn location(&self) -> Result<Id> {
        self.0.location()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.0.get(key)
    }
}
const OP: Id = [48; 32];
const INPUT: &[u8] = b"only disposable test data";

#[test]
fn crash_writer() -> Result<()> {
    let Some(path) = std::env::var_os("STEADY_FIXTURE_CHILD") else {
        return Ok(());
    };
    let path = std::path::PathBuf::from(path);
    let owner = Owner::from_secret(&fs::read(path.join("test.seed"))?.try_into().unwrap())?;

    let cut = std::env::var("STEADY_CUT").unwrap();
    let mut r = RepositoryWriter::open(
        Cut(
            Disk::new(path.join("objects"))?,
            cut.as_bytes()[0],
            cut.ends_with('1'),
        ),
        owner,
        FileAnchor::new(&path),
    )?;
    r.resume(OP, Cursor::new(INPUT), b"name", Compression::Raw)?;
    panic!("expected abrupt termination")
}

#[test]
fn process_restart() -> Result<()> {
    for cut in ["r0", "r1", "p0", "p1", "o0", "o1", "c0", "c1"] {
        let owner = Owner::generate()?;
        let root = std::env::temp_dir().join(format!(
            "power-{}",
            libsodium_rs::utils::bin2hex(&owner.identity()?)
        ));
        let store = root.join("objects");
        fs::create_dir(&root)?;
        fs::create_dir(&store)?;
        let key = *owner.secret();
        let pin =
            RepositoryWriter::create(Disk::new(&store)?, owner, FileAnchor::new(&root))?.snapshot();
        fs::write(root.join("test.pin"), pin.to_bytes())?;
        fs::write(root.join("test.seed"), key)?;
        let outcome = Command::new(std::env::current_exe()?)
            .args(["--exact", "crash_writer"])
            .env("STEADY_FIXTURE_CHILD", &root)
            .env("STEADY_CUT", cut)
            .output()?;
        assert_eq!(
            outcome.status.code(),
            Some(64),
            "{}",
            String::from_utf8_lossy(&outcome.stderr)
        );
        let mut repo = RepositoryWriter::open(
            Disk::new(&store)?,
            Owner::from_secret(&key)?,
            FileAnchor::new(&root),
        )?;
        let version = repo.resume(OP, Cursor::new(INPUT), b"name", Compression::Raw)?;
        assert_eq!(repo.snapshot().sequence, 2);
        let mut out = vec![];
        repo.restore(version, &mut out)?;
        assert_eq!(out, INPUT);
        drop(repo);
        fs::remove_dir_all(&root)?;
    }
    Ok(())
}

// No sidecar survives into the observer. Inject an abrupt exit while writing
// a pack, the third index (catalog), and the root on either side of create.
struct CrashStore {
    disk: Disk,
    cut: String,
    pages: std::sync::atomic::AtomicUsize,
}
impl ReadStore for CrashStore {
    fn location(&self) -> Result<Id> {
        self.disk.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.disk.last_publication()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.disk.get(key)
    }
}
impl WriteStore for CrashStore {
    fn is_empty(&self) -> Result<bool> {
        self.disk.is_empty()
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        let kind = key.as_bytes()[0];
        let selected = kind == self.cut.as_bytes()[0]
            && (kind != b'o' || self.pages.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2);
        if selected && self.cut.ends_with('0') {
            std::process::exit(64)
        }
        self.disk.create(key, bytes)?;
        if selected {
            std::process::exit(64)
        }
        Ok(())
    }
}
fn publish_three(repo: &mut RepositoryWriter<impl WriteStore>) -> Result<SnapshotInfo> {
    repo.backup_once(
        OperationId(OP),
        BackupSource::Streams(&mut [
            Stream::new("one", &mut &b"first"[..]),
            Stream::new("two", &mut &b"second"[..]),
            Stream::new("three", &mut &b"third"[..]),
        ]),
    )
}

#[test]
fn crash_snapshot_child() -> Result<()> {
    let Some(path) = std::env::var_os("STEADY_CUT_SNAPSHOT") else {
        return Ok(());
    };
    let store = CrashStore {
        disk: Disk::new(path)?,
        cut: std::env::var("STEADY_CUT").unwrap(),
        pages: Default::default(),
    };
    let parity = matches!(
        store.cut.as_bytes()[0],
        b'y' | b'k' | b'b' | b'q' | b'j' | b'i'
    );
    let mut repo = Repository::open(store, &Owner::from_secret(&OP)?)?;
    if parity {
        repo.set_parity(Parity::Ten);
    }
    publish_three(&mut repo)?;
    panic!("expected abrupt termination")
}

#[test]
fn observe_before_retry() -> Result<()> {
    for cut in [
        "p0", "p1", "o0", "o1", "c0", "c1", "y0", "y1", "k0", "k1", "b0", "b1", "q0", "q1", "j0",
        "j1", "i0", "i1",
    ] {
        let parity = matches!(cut.as_bytes()[0], b'y' | b'k' | b'b' | b'q' | b'j' | b'i');
        let committed = parity || cut == "c1";
        let root = std::env::temp_dir().join(format!(
            "steady-cut-{}",
            libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
        ));
        fs::create_dir(&root)?;
        let key = &Owner::from_secret(&OP)?;
        let mut repo = Repository::init(Disk::new(&root)?, key)?;
        let first = repo.backup_streams(&mut [Stream::new("original", &mut &INPUT[..])])?;
        drop(repo);
        let outcome = Command::new(std::env::current_exe()?)
            .args(["--exact", "crash_snapshot_child"])
            .env("STEADY_CUT_SNAPSHOT", &root)
            .env("STEADY_CUT", cut)
            .output()?;
        assert_eq!(
            outcome.status.code(),
            Some(64),
            "{cut}: {}",
            String::from_utf8_lossy(&outcome.stderr)
        );
        let mut observer = Repository::open(Disk::new(&root)?, key)?;
        let visible = observer.snapshots()?;
        assert_eq!(visible.len(), if committed { 2 } else { 1 });
        assert_eq!(visible[0], first);
        let mut out = vec![];
        observer.restore((first.id, "original"), &mut out)?;
        assert_eq!(out, INPUT);
        if committed {
            assert_eq!(observer.entries(visible[1].id)?.len(), 3);
        }
        observer.verify()?;
        let completed = publish_three(&mut observer)?;
        if committed {
            assert_eq!(visible[1], completed);
        }
        assert!(observer.browse(completed.id, Default::default())?.indexed());
        let published = observer.snapshot();
        assert_eq!(completed, publish_three(&mut observer)?);
        assert_eq!(observer.snapshot(), published);
        assert_eq!(observer.snapshots()?, [first, completed]);
        assert_eq!(observer.verify()?, 4);
        if parity {
            assert_eq!(observer.parity(), Parity::Ten);
            assert!(observer.check().unwrap().healthy());
        }
        drop(observer);
        fs::remove_dir_all(&root)?;
    }
    Ok(())
}
