//! Exercise the public API from separate processes. The verifying process sees
//! no source tree, checkpoint, version sidecar, operation ID or external anchor.
use crate::*;
use std::{env, fs, path::Path, process::Command};

pub(crate) fn exercise(password: bool, configure: impl Fn(&mut Command)) -> Result<()> {
    let owner = Owner::generate()?;
    let path = env::temp_dir().join(format!(
        "steady-v3-{}",
        libsodium_rs::utils::bin2hex(&owner.identity()?)
    ));
    fs::create_dir(&path)?;
    fs::create_dir(path.join("objects"))?;
    if !password {
        fs::write(path.join("synthetic-key"), owner.secret())?;
    }
    let outcome = (|| {
        for action in ["write", "interrupt", "read", "retry", "check"] {
            let mut child = Command::new(env::current_exe()?);
            child
                .args(["--exact", "qualification::fresh_process", "--nocapture"])
                .env("STEADY_FIXTURE_V3", &path)
                .env("STEADY_FIXTURE_PHASE", action)
                .env("STEADY_FIXTURE_BACKEND", "disk");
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
    for password in [false, true] {
        exercise(password, |_| {})?;
    }
    Ok(())
}

#[test]
fn fresh_process() -> Result<()> {
    let Some(path) = env::var_os("STEADY_FIXTURE_V3") else {
        return Ok(());
    };
    let path = Path::new(&path);
    let key = path.join("synthetic-key");
    let seed: Id;
    let credentials = if key.exists() {
        seed = fs::read(key)?.try_into().unwrap();
        Credentials::Key(&seed)
    } else {
        Credentials::Password(b"synthetic test password")
    };
    let phase = env::var("STEADY_FIXTURE_PHASE").unwrap();
    #[cfg(feature = "s3")]
    if env::var("STEADY_FIXTURE_BACKEND").as_deref() == Ok("s3") {
        let store = s3::S3::new(
            s3::Config {
                endpoint: env::var("STEADY_FIXTURE_ENDPOINT").unwrap(),
                region: env::var("STEADY_FIXTURE_REGION").unwrap(),
                bucket: env::var("STEADY_FIXTURE_BUCKET").unwrap(),
                prefix: env::var("STEADY_FIXTURE_PREFIX").unwrap(),
                style: s3::UrlStyle::Path,
            },
            || {
                let key = env::var("STEADY_FIXTURE_KEY").unwrap();
                let secret = env::var("STEADY_FIXTURE_SECRET").unwrap();
                Ok(match env::var("STEADY_FIXTURE_TOKEN") {
                    Ok(token) => s3::Credentials::new_with_token(key, secret, token),
                    Err(_) => s3::Credentials::new(key, secret),
                })
            },
        )?;
        return roundtrip(path, store, credentials, &phase);
    }
    roundtrip(path, Disk::new(path.join("objects"))?, credentials, &phase)
}

fn roundtrip(
    path: &Path,
    store: impl WriteStore,
    credentials: Credentials<'_>,
    phase: &str,
) -> Result<()> {
    let sample = b"same bytes on both backends".repeat(256);
    // Only the retry needs this synthetic operation ID, never discovery.
    let append = OperationId([34; 32]);
    match phase {
        "write" => {
            let source = path.join("source");
            fs::create_dir_all(source.join("a/empty"))?;
            fs::write(source.join("a/file"), &sample)?;
            fs::write(source.join("zero"), [])?;
            let mut repo = Repository::init(store, credentials)?;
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
                credentials,
            )?;
            repo.backup_streams(&mut [Stream::new("unpublished", &mut &b"incomplete"[..])])?;
            panic!("publication was not interrupted");
        }
        "read" => {
            assert!(!path.join("source").exists());
            let mut repo = Repository::open(StopAtRoot { store, after: true }, credentials)?;
            let list = repo.snapshots()?;
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].kind, SnapshotKind::Tree);
            assert_eq!(list[1].kind, SnapshotKind::Streams);
            let dest = path.join("out");
            repo.restore_tree(list[0].id, &dest)?;
            assert_eq!(fs::read(dest.join("a/file"))?, sample);
            assert_eq!(fs::metadata(dest.join("zero"))?.len(), 0);
            assert!(dest.join("a/empty").is_dir());
            let mut data = Vec::new();
            assert_eq!(
                repo.restore_stream(list[1].id, "dump", &mut data)?.metadata,
                b"example"
            );
            assert_eq!(sample, data);
            assert_eq!(
                repo.restore_stream(list[1].id, "empty", io::sink())?.size,
                0
            );
            repo.set_parity(Parity::RECOMMENDED);
            repo.backup_once(append, BackupSource::Directory(&dest))?;
            panic!("expected process exit after publication");
        }
        "retry" => {
            let mut repo = Repository::open(store, credentials)?;
            let list = repo.snapshots()?;
            assert_eq!(list.len(), 3);
            let head = repo.snapshot();
            repo.restore_tree(list[2].id, path.join("check-third"))?;
            assert_eq!(fs::read(path.join("check-third/a/file"))?, sample);
            let retry = repo.backup_once(append, BackupSource::Directory(&path.join("out")))?;
            assert_eq!(retry, list[2]);
            assert_eq!(repo.last_protection().unwrap().request.snapshot, head);
            assert_eq!(repo.snapshot(), head);
        }
        "check" => {
            let repo = Repository::open_read_only(store, credentials)?;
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
