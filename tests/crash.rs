use std::{
    fs,
    io::{Cursor, Result},
    process::Command,
};
use steady_backup::*;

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
