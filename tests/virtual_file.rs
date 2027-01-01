mod common;
use common::{Memory, TestAnchor};
use std::io::{Read, Result, Seek, SeekFrom};
use steady_backup::{access::*, backup::*, browse::*, *};

#[test]
fn authenticated_ranges_and_explicit_reimport() -> Result<()> {
    let mem = Memory::default();
    let mut repo =
        RepositoryWriter::create(mem.clone(), Owner::generate()?, TestAnchor::default())?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let mut bytes = vec![0; 9 * 1024 * 1024 + 53];
    libsodium_rs::random::fill_bytes(&mut bytes);
    let id = repo.add_with(&bytes[..], b"sample", Compression::Raw)?;
    let empty = repo.add(&[][..], b"")?;
    repo.grant(&key.recipient()?, &[id])?.delivery?;
    let reader = Reader::open(mem.clone(), key)?;
    assert!(reader.open_file(1, empty).is_err());
    let mut file = reader.open_file(1, id)?;
    assert_eq!(file.metadata().metadata, b"sample");
    assert_eq!(file.len(), bytes.len() as u64);
    assert!(repo.open_file(empty)?.is_empty());
    assert_eq!(file.read_at(u64::MAX, &mut [0; 8])?, 0);
    assert!(file.seek(SeekFrom::Current(-1)).is_err());
    file.seek(SeekFrom::End(-2))?;
    let mut block = vec![0; 5_000_000];
    assert_eq!(file.read_at(1023, &mut block)?, block.len());
    assert_eq!(block, bytes[1023..1023 + block.len()]);
    assert_eq!(file.read(&mut block)?, 2);
    assert_eq!(&block[..2], &bytes[bytes.len() - 2..]);
    file.verify_all()?;
    let mut target =
        RepositoryWriter::create(Memory::default(), Owner::generate()?, TestAnchor::default())?;
    let copy = target.reimport(OperationId::generate()?, file, Compression::Raw)?;
    assert_eq!(target.open_file(copy)?.metadata().metadata, b"sample");
    let file = repo.open_file(id)?;
    mem.0
        .lock()
        .unwrap()
        .iter_mut()
        .find(|(k, v)| k.starts_with('p') && v.len() > 8 * 1024 * 1024)
        .unwrap()
        .1[0] ^= 1;
    assert_eq!(file.read_at(file.len() - 2, &mut block)?, 2);
    assert!(file.read_at(0, &mut block).is_err());
    assert!(file.verify_all().is_err());
    Ok(())
}

#[test]
fn caches_are_scoped_and_never_used_for_audits() -> Result<()> {
    let mem = Memory::default();
    let mut repo =
        RepositoryWriter::create(mem.clone(), Owner::generate()?, TestAnchor::default())?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let v = repo.add(&b"demo"[..], b"one")?;
    let hidden = repo.add(&b"demo"[..], b"two")?;
    repo.grant(&key.recipient()?, &[v])?.delivery?;
    let guest = Reader::open(mem.clone(), key)?;
    let session = guest.read_session(1, ReadOptions::default())?;
    let owner = repo.read_session(ReadOptions::default())?;
    let mut out = [0; 4];
    owner.open_file(hidden)?.read_exact(&mut out)?;
    assert!(session.open_file(hidden).is_err());
    session.open_file(v)?.read_exact(&mut out)?;
    mem.0.lock().unwrap().retain(|n, _| !n.starts_with('p'));
    let f = session.open_file(v)?;
    f.read_at(0, &mut out)?;
    assert_eq!(&out, b"demo");
    assert!(f.verify_all().is_err());
    assert!(repo.verify().is_err());
    assert!(
        repo.read_session(ReadOptions { cache_bytes: 0 })?
            .open_file(v)
            .is_err()
    );
    Ok(())
}

#[test]
fn namespace_filters_files_before_listing_or_open() -> Result<()> {
    struct Catalog([Id; 2]);
    impl Namespace for Catalog {
        fn root(&self) -> Id {
            [0; 32]
        }
        fn lookup(&self, dir: Id, name: &str) -> Result<Option<Node>> {
            Ok(match (dir[0], name) {
                (0, "dir") => Some(Node::Directory([1; 32])),
                (1, "x") => Some(Node::File(self.0[0])),
                (1, "y") => Some(Node::File(self.0[1])),
                _ => None,
            })
        }
        fn list(
            &self,
            dir: Id,
            after: Option<&str>,
            visit: &mut dyn FnMut(&str, Node) -> Result<bool>,
        ) -> Result<()> {
            for name in ["dir", "x", "y"] {
                if after.is_none_or(|a| name > a)
                    && let Some(n) = self.lookup(dir, name)?
                    && !visit(name, n)?
                {
                    break;
                }
            }
            Ok(())
        }
    }
    let mem = Memory::default();
    let mut repo =
        RepositoryWriter::create(mem.clone(), Owner::generate()?, TestAnchor::default())?;
    let key = ReaderKey::generate(repo.snapshot().repository)?;
    let names = Catalog([
        repo.add(&b"data"[..], b"visible")?,
        repo.add(&b"data"[..], b"hidden")?,
    ]);
    repo.grant(&key.recipient()?, &[names.0[0]])?.delivery?;
    let reader = Reader::open(mem, key)?;
    let session = reader.read_session(1, ReadOptions::default())?;
    let fs = session.filesystem(&names);
    assert_eq!(fs.open("dir/x")?.metadata().metadata, b"visible");
    assert!(fs.open("dir/y").is_err());
    assert_eq!(fs.lookup("dir/y")?, None);
    let mut list = Vec::new();
    fs.read_dir("dir", None, |name, _| {
        list.push(name.to_owned());
        Ok(true)
    })?;
    assert_eq!(list, ["x"]);
    for bad in ["/dir/x", "dir/../x", "dir\\x", "C:x", "dir//x"] {
        assert!(fs.open(bad).is_err())
    }
    Ok(())
}
