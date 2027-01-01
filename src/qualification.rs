//! Exercise the public API from separate processes. The verifying process sees
//! no source tree, checkpoint, version sidecar, operation ID or external anchor.
use crate::*;
use std::{env, fs, path::Path, process::Command};

pub(crate) fn exercise(configure: impl Fn(&mut Command)) -> Result<()> {
    let owner = Owner::generate()?;
    let path = env::temp_dir().join(format!(
        "newlin-v5-{}",
        libsodium_rs::utils::bin2hex(&owner.identity()?)
    ));
    fs::create_dir(&path)?;
    fs::create_dir(path.join("objects"))?;
    fs::write(path.join("synthetic-key"), owner.secret())?;
    let outcome = (|| {
        for action in ["write", "interrupt", "read", "retry", "check"] {
            let mut child = Command::new(env::current_exe()?);
            child
                .args(["--exact", "qualification::fresh_process", "--nocapture"])
                .env("NEWLIN_FIXTURE_V5", &path)
                .env("NEWLIN_FIXTURE_PHASE", action)
                .env("NEWLIN_FIXTURE_BACKEND", "disk");
            configure(&mut child);
            let output = child.output()?;
            let expected = match action {
                "interrupt" => output.status.code() == Some(64),
                "read" => output.status.code() == Some(65),
                _ => {
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout).contains("1 passed")
                }
            };
            if !expected {
                return Err(io::Error::other(format!(
                    "{action} failed: {} {}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                )));
            }
            if action == "write" {
                fs::remove_dir_all(path.join("source"))?;
            }
        }
        Ok(())
    })();
    fs::remove_dir_all(path)?;
    outcome
}
struct StopAtRoot<S> {
    store: S,
    after: bool,
}
impl<S: ReadStore> ReadStore for StopAtRoot<S> {
    fn location(&self) -> Result<Id> {
        self.store.location()
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        self.store.get(key)
    }
    fn last_publication(&self) -> Result<u64> {
        self.store.last_publication()
    }
    fn local_root(&self) -> Option<&Path> {
        self.store.local_root()
    }
}
impl<S: WriteStore> WriteStore for StopAtRoot<S> {
    fn prepare(&mut self) -> Result<()> {
        self.store.prepare()
    }
    fn is_empty(&self) -> Result<bool> {
        self.store.is_empty()
    }
    fn create(&self, name: &str, data: &[u8]) -> Result<()> {
        if !self.after && name.starts_with('c') {
            std::process::exit(64)
        }
        self.store.create(name, data)?;
        if self.after && name.starts_with('c') {
            std::process::exit(65)
        }
        Ok(())
    }
}

#[test]
fn disk_reopen() -> Result<()> {
    exercise(|_| {})
}

#[test]
fn fresh_process() -> Result<()> {
    let Some(path) = env::var_os("NEWLIN_FIXTURE_V5") else {
        return Ok(());
    };
    let path = Path::new(&path);
    let key = path.join("synthetic-key");
    let seed: Id = fs::read(key)?.try_into().unwrap();
    let owner = &Owner::from_secret(&seed)?;
    let phase = env::var("NEWLIN_FIXTURE_PHASE").unwrap();
    #[cfg(feature = "s3")]
    if env::var("NEWLIN_FIXTURE_BACKEND").as_deref() == Ok("s3") {
        let store = s3::S3::new(
            s3::Config {
                endpoint: env::var("NEWLIN_FIXTURE_ENDPOINT").unwrap(),
                region: env::var("NEWLIN_FIXTURE_REGION").unwrap(),
                bucket: env::var("NEWLIN_FIXTURE_BUCKET").unwrap(),
                prefix: env::var("NEWLIN_FIXTURE_PREFIX").unwrap(),
                style: s3::UrlStyle::Path,
            },
            || {
                let key = env::var("NEWLIN_FIXTURE_KEY").unwrap();
                let secret = env::var("NEWLIN_FIXTURE_SECRET").unwrap();
                Ok(match env::var("NEWLIN_FIXTURE_TOKEN") {
                    Ok(token) => s3::Credentials::new_with_token(key, secret, token),
                    Err(_) => s3::Credentials::new(key, secret),
                })
            },
        )?;
        return roundtrip(path, store, owner, &phase);
    }
    roundtrip(path, Disk::new(path.join("objects"))?, owner, &phase)
}

fn roundtrip(path: &Path, store: impl WriteStore, owner: &Owner, phase: &str) -> Result<()> {
    let sample = b"same bytes on both backends".repeat(256);
    // Only the retry needs this synthetic operation ID, never discovery.
    let append = OperationId([34; 32]);
    match phase {
        "write" => {
            let source = path.join("source");
            fs::create_dir_all(source.join("a/empty"))?;
            fs::write(source.join("a/file"), &sample)?;
            fs::write(source.join("zero"), [])?;
            let mut repo = Repository::init(store, owner)?;
            assert_eq!(repo.latest()?, None);
            repo.backup_tree(source)?;
            let mut input = sample.as_slice();
            let mut stream = Stream::new("dump", &mut input);
            stream.metadata = b"example";
            stream.size = Some(sample.len() as u64);
            stream.digest = Some(Digest::of(&sample)?);
            repo.backup_streams(&mut [stream, Stream::new("empty", &mut io::empty())])?;
            assert_eq!(repo.verify_all(16, |_| Ok(()))?.blocks(), 1);
        }
        "interrupt" => {
            let mut repo = Repository::open(
                StopAtRoot {
                    store,
                    after: false,
                },
                owner,
            )?;
            repo.backup_streams(&mut [Stream::new("unpublished", &mut &b"incomplete"[..])])?;
            panic!("publication was not interrupted");
        }
        "read" => {
            assert!(!path.join("source").exists());
            let mut repo = Repository::open(StopAtRoot { store, after: true }, owner)?;
            let list = repo.snapshots()?;
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].kind, SnapshotKind::Tree);
            assert_eq!(list[1].kind, SnapshotKind::Streams);
            let dest = path.join("out");
            repo.restore(list[0].id, &dest)?;
            assert_eq!(fs::read(dest.join("a/file"))?, sample);
            assert_eq!(fs::metadata(dest.join("zero"))?.len(), 0);
            assert!(dest.join("a/empty").is_dir());
            let mut data = Vec::new();
            assert_eq!(
                repo.restore((list[1].id, "dump"), &mut data)?.metadata,
                b"example"
            );
            assert_eq!(sample, data);
            assert_eq!(repo.restore((list[1].id, "empty"), io::sink())?.size, 0);
            repo.set_parity(Parity::RECOMMENDED);
            repo.backup_once(append, BackupSource::Directory(&dest))?;
            panic!("expected process exit after publication");
        }
        "retry" => {
            let mut repo = Repository::open(store, owner)?;
            let list = repo.snapshots()?;
            assert_eq!(list.len(), 3);
            let head = repo.snapshot();
            repo.restore(list[2].id, path.join("check-third"))?;
            assert_eq!(fs::read(path.join("check-third/a/file"))?, sample);
            let retry = repo.backup_once(append, BackupSource::Directory(&path.join("out")))?;
            assert_eq!(retry, list[2]);
            assert_eq!(repo.last_protection().unwrap().request.snapshot, head);
            assert_eq!(repo.snapshot(), head);
        }
        "check" => {
            let repo = Repository::open_read_only(store, owner)?;
            let list = repo.snapshots()?;
            assert_eq!(list.len(), 3);
            assert_eq!(repo.latest()?, Some(list[2]));
            let report = repo.check_integrity(None).map_err(|e| e.cause)?;
            assert!(report.healthy());
            assert_eq!(report.protected_through, Some(repo.snapshot()));
            assert_eq!(repo.verify_all(1, |_| Ok(()))?.blocks(), 1);
        }
        _ => panic!("invalid qualification phase"),
    }
    Ok(())
}

#[test]
fn init_child() -> Result<()> {
    let Some(path) = env::var_os("NEWLIN_INIT_CHILD") else {
        return Ok(());
    };
    let store = Disk::new(path)?;
    let owner = &Owner::from_secret(&[17; 32])?;
    if env::var_os("NEWLIN_STOP_IN_STAGE").is_some() {
        Repository::init(store, owner)?;
    } else {
        let after = env::var_os("NEWLIN_STOP_AFTER_CREATE").is_some();
        Repository::init(StopAtRoot { store, after }, owner)?;
    }
    panic!("expected abrupt exit during init");
}

#[test]
fn init_process_cuts() -> Result<()> {
    let owner = &Owner::from_secret(&[17; 32])?;
    for code in [64, 65, 66] {
        let path = env::temp_dir().join(format!(
            "newlin-init-{}",
            libsodium_rs::utils::bin2hex(&crypto::random_id())
        ));
        fs::create_dir(&path)?;
        let mut cmd = Command::new(env::current_exe()?);
        cmd.args(["--exact", "qualification::init_child"])
            .env("NEWLIN_INIT_CHILD", &path);
        if code == 65 {
            cmd.env("NEWLIN_STOP_AFTER_CREATE", "1");
        }
        if code == 66 {
            cmd.env("NEWLIN_STOP_IN_STAGE", "1");
        }
        let output = cmd.output()?;
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let disk = || Disk::new(&path);
        if code == 66 {
            let staged = fs::read_dir(path.join("01"))?.next().unwrap()?.path();
            assert!(
                staged
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".stage-")
            );
            let bytes = fs::read(&staged)?;
            assert!(Repository::open(disk()?, owner).is_err());
            assert!(Repository::init(disk()?, owner).is_err());
            assert_eq!(fs::read(staged)?, bytes);
            assert_eq!(disk()?.last_publication()?, 0);
        } else {
            if code == 64 {
                assert!(disk()?.is_empty()?);
                Repository::init(disk()?, owner)?;
            }
            let mut writer = Repository::open(disk()?, owner)?;
            assert_eq!(writer.snapshot().repository, owner.identity()?);
            assert_eq!(writer.snapshot().sequence, 1);
            assert_eq!(writer.latest()?, None);
            assert!(Repository::init(disk()?, owner).is_err());
            let saved = writer.backup_streams(&mut [Stream::new("value", &mut &b"ok"[..])])?;
            drop(writer);
            let mut out = vec![];
            Repository::open_read_only(disk()?, owner)?.restore((saved.id, "value"), &mut out)?;
            assert_eq!(out, b"ok");
        }
        fs::remove_dir_all(&path)?;
    }
    Ok(())
}
