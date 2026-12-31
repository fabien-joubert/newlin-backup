//! Same forced interleavings on Disk and on the conditional HTTP test server.
use crate::*;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cut {
    Race,
    Before,
    Lost,
    Denied,
    Mismatch,
}

#[derive(Default)]
struct Gate {
    state: Mutex<(usize, bool)>,
    changed: Condvar,
}
impl Gate {
    // Both clients have passed ready() and prepared a signed root. Stop
    // immediately before create. Never wait forever if one client fails.
    fn arrive(&self, first: bool, cut: Cut) {
        let mut state = self.state.lock().unwrap();
        state.0 += 1;
        self.changed.notify_all();
        let (_state, timeout) = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(15), |s| {
                s.0 != 2 || (!first && cut != Cut::Race && !s.1)
            })
            .unwrap();
        assert!(!timeout.timed_out(), "publication gate timed out");
    }
    fn release(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

struct Contender<S> {
    inner: S,
    first: bool,
    cut: Cut,
    gate: Arc<Gate>,
    created: AtomicBool,
}

const SECOND: &str = "c0000000000000002";
impl<S: WriteStore> ReadStore for Contender<S> {
    fn location(&self) -> Result<Id> {
        self.inner.location()
    }
    fn last_publication(&self) -> Result<u64> {
        self.inner.last_publication()
    }
    fn last_protection(&self) -> Result<u64> {
        self.inner.last_protection()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let mut bytes = self.inner.get(name)?;
        if self.first && name == SECOND && self.created.load(Ordering::SeqCst) {
            match self.cut {
                Cut::Denied => return Err(io::ErrorKind::PermissionDenied.into()),
                Cut::Mismatch => *bytes.as_mut().unwrap().last_mut().unwrap() ^= 1,
                _ => {}
            }
        }
        Ok(bytes)
    }
}
impl<S: WriteStore> WriteStore for Contender<S> {
    fn is_empty(&self) -> Result<bool> {
        self.inner.is_empty()
    }
    fn prepare(&mut self) -> Result<()> {
        self.inner.prepare()
    }
    fn confirm_existing(&self, name: &str) -> Result<()> {
        self.inner.confirm_existing(name)
    }
    fn create(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if name != SECOND {
            return self.inner.create(name, bytes);
        }
        self.gate.arrive(self.first, self.cut);
        let result = if self.first && self.cut == Cut::Before {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            let result = self.inner.create(name, bytes);
            self.created.store(result.is_ok(), Ordering::SeqCst);
            if self.first && self.cut == Cut::Lost && result.is_ok() {
                Err(io::ErrorKind::TimedOut.into())
            } else {
                result
            }
        };
        if self.first {
            self.gate.release();
        }
        result
    }
}

fn save<S: WriteStore>(
    repo: &mut RepositoryWriter<S>,
    id: OperationId,
    mut bytes: &[u8],
) -> std::result::Result<SnapshotInfo, BackupError> {
    repo.backup_with_options(
        BackupSource::Streams(&mut [Stream::new("item", &mut bytes)]),
        BackupOptions {
            operation: Some(id),
            ..Default::default()
        },
        None,
    )
    .map(|r| r.snapshot)
}

pub(crate) fn exercise<S: WriteStore>(store: impl Fn() -> Result<S>, cut: Cut) -> Result<()> {
    let key = Credentials::Key(&[71; 32]);
    let initial = Repository::init(store()?, key)?.snapshot();
    let ids = [OperationId::generate()?, OperationId::generate()?];
    let payloads: [&[u8]; 2] = [b"first", b"second"];
    let gate = Arc::new(Gate::default());
    let attempt = |inner: S, i: usize| -> Result<_> {
        let writer = Contender {
            inner,
            first: i == 0,
            cut,
            gate: gate.clone(),
            created: AtomicBool::new(false),
        };
        let mut repo = Repository::open(writer, key)?;
        assert_eq!(repo.snapshot(), initial);
        match save(&mut repo, ids[i], payloads[i]) {
            Ok(info) => Ok(Some(info)),
            Err(BackupError::PublicationUncertain { operation, cause }) => {
                assert_eq!(operation, Some(ids[i]));
                let expected = match (i, cut) {
                    (0, Cut::Before) => io::ErrorKind::Interrupted,
                    (0, Cut::Lost) => io::ErrorKind::TimedOut,
                    (0, Cut::Denied) => io::ErrorKind::PermissionDenied,
                    (0, Cut::Mismatch) => io::ErrorKind::InvalidData,
                    _ => io::ErrorKind::AlreadyExists,
                };
                assert_eq!(cause.kind(), expected);
                assert_eq!(repo.snapshot(), initial);
                assert!(repo.ready().is_err());
                Ok(None)
            }
            Err(other) => Err(other.into()),
        }
    };
    let a = store()?;
    let b = store()?;
    let results = std::thread::scope(|s| {
        let left = s.spawn(|| attempt(a, 0));
        let right = s.spawn(|| attempt(b, 1));
        [left.join().unwrap(), right.join().unwrap()]
    });
    let [a, b] = results;
    let replies = [a?, b?];
    let winner = match cut {
        Cut::Race => {
            assert_ne!(replies[0].is_some(), replies[1].is_some());
            usize::from(replies[1].is_some())
        }
        Cut::Before => {
            assert!(replies[0].is_none() && replies[1].is_some());
            1
        }
        _ => {
            assert_eq!(replies, [None, None]);
            0
        }
    };
    let mut repo = Repository::open(store()?, key)?;
    assert_eq!(repo.snapshot().sequence, 2);
    let visible = repo.snapshots()?;
    assert_eq!(visible.len(), 1);
    let mut bytes = Vec::new();
    repo.restore_stream(visible[0].id, "item", &mut bytes)?;
    assert_eq!(bytes, payloads[winner]);
    if let Some(reply) = replies[winner] {
        assert_eq!(visible[0], reply);
    }

    // First replay the loser at position three. Replaying the winner later
    // must find its old result through the intervening publication.
    let other = 1 - winner;
    let second = save(&mut repo, ids[other], payloads[other])?;
    let pin = repo.snapshot();
    assert_eq!(pin.sequence, 3);
    let mut repo = Repository::open(store()?, key)?;
    assert_eq!(save(&mut repo, ids[winner], payloads[winner])?, visible[0]);
    assert_eq!(save(&mut repo, ids[other], payloads[other])?, second);
    assert!(matches!(
        save(&mut repo, ids[winner], b"changed"),
        Err(BackupError::Failed(_))
    ));
    assert_eq!(repo.snapshot(), pin);
    assert_eq!(repo.snapshots()?, [visible[0], second]);
    assert_eq!(repo.verify_all(1, |_| Ok(()))?.versions(), 2);
    Ok(())
}

pub(crate) const CUTS: [Cut; 5] = [
    Cut::Race,
    Cut::Before,
    Cut::Lost,
    Cut::Denied,
    Cut::Mismatch,
];

#[test]
fn disk_writers_and_retry() -> Result<()> {
    for cut in CUTS {
        let path = std::env::temp_dir().join(format!(
            "steady-race-{}",
            libsodium_rs::utils::bin2hex(&OperationId::generate()?.0)
        ));
        std::fs::create_dir(&path)?;
        let result = exercise(|| Disk::new(&path), cut);
        std::fs::remove_dir_all(&path)?;
        result?;
    }
    Ok(())
}
