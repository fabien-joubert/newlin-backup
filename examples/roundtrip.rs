//! Synthetic portability fixture only. Never put real secrets beside a repository.
use std::{env, fs, io::Result, path::PathBuf};
use steady_backup::*;
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mode = args.next().expect("provide write, reader or read");
    let path = PathBuf::from(args.next().expect("provide fixture directory"));
    let data = path.join("objects");
    let sample = (0..5_000_123).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    if mode == "write" {
        fs::create_dir_all(&data)?;
        let key = Owner::generate()?;
        fs::write(path.join("synthetic-secret"), key.secret())?;
        let mut repo = RepositoryWriter::create(Disk::new(&data)?, key, FileAnchor::new(&path))?;
        let private = repo.add(&[][..], b"empty")?;
        fs::write(path.join("private"), private)?;
        let id = repo.add(sample.as_slice(), b"binary")?;
        let reader = ReaderKey::generate(repo.snapshot().repository)?;
        repo.grant(&reader.recipient()?, &[id])?;
        fs::write(path.join("reader"), reader.secret())?;
        fs::write(path.join("version"), id)?;
        fs::write(path.join("checkpoint"), repo.snapshot().to_bytes())?;
    } else if mode == "reader" {
        let pin = Snapshot::from_bytes(&fs::read(path.join("checkpoint"))?)?;
        let seed = fs::read(path.join("reader"))?.try_into().unwrap();
        let reader = Reader::open(
            Disk::new(&data)?,
            ReaderKey::from_secret(pin.repository, &seed)?,
        )?;
        let mut out = Vec::new();
        let session = reader.read_session(1, ReadOptions::default())?;
        let granted = reader.versions(1)?.unwrap();
        assert_eq!(granted.len(), 1);
        let mut range = [0; 257];
        assert_eq!(
            session.open_file(granted[0])?.read_at(4095, &mut range)?,
            range.len()
        );
        assert_eq!(&range[..], &sample[4095..4095 + 257]);
        assert!(
            reader
                .restore(
                    1,
                    fs::read(path.join("private"))?.try_into().unwrap(),
                    &mut out
                )
                .is_err()
        );
        assert_eq!(reader.restore(1, granted[0], &mut out)?.metadata, b"binary");
        assert_eq!(out, sample);
    } else {
        assert_eq!(mode, "read");
        let key =
            Owner::from_secret(&fs::read(path.join("synthetic-secret"))?.try_into().unwrap())?;
        let checkpoint = Snapshot::from_bytes(&fs::read(path.join("checkpoint"))?)?;
        let r = Repository::open(Disk::new(&data)?, key.view_key()?, checkpoint)?;
        let mut out = Vec::new();
        let info = r.restore(
            fs::read(path.join("version"))?.try_into().unwrap(),
            &mut out,
        )?;
        assert_eq!(info.metadata, b"binary");
        assert_eq!(out, sample);
        assert_eq!(r.verify_all(1, |_| Ok(()))?.versions(), 2);
    }
    Ok(())
}
