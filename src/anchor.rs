//! The caller must protect the anchor against replacement, deletion and rollback.
//! It is deliberately outside the object namespace and never replicated.
use crate::{
    crypto::*,
    record::{decode, encode},
    *,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
};

/// Exclusively lock on first load, retain the lock until Drop. Save must
/// durably replace the complete value or leave its predecessor recoverable.
pub trait AnchorStore: Send + Sync {
    /// Acquire and retain the publisher lock, returning the last record or None. FileAnchor reads
    /// O(record bytes) time and space. Other implementations set their own costs.
    fn load(&mut self) -> Result<Option<Vec<u8>>>;
    /// Replace a locked record durably. FileAnchor writes and syncs a temporary file before
    /// renaming. O(bytes) I/O and temporary storage. Other adapters must preserve the previous
    /// value on failure before replacement.
    fn save(&mut self, bytes: &[u8]) -> Result<()>;
}

/// A separate, existing, private directory dedicated to one publisher.
pub struct FileAnchor {
    root: PathBuf,
    lock: Option<File>,
}
impl FileAnchor {
    /// Store the supplied directory path. Up to O(path length) time and space to own it. The
    /// exclusive lock is acquired on load.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            root: path.into(),
            lock: None,
        }
    }
}
fn options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.write(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}
impl AnchorStore for FileAnchor {
    fn load(&mut self) -> Result<Option<Vec<u8>>> {
        disk::dir(&self.root)?;
        if self.lock.is_none() {
            self.root = self.root.canonicalize()?;
            let f = options().create(true).open(self.root.join("writer.lock"))?;
            f.try_lock().map_err(io::Error::from)?;
            self.lock = Some(f);
        }
        let path = self.root.join("publisher");
        let mut data = Vec::new();
        match disk::checked_file(&path) {
            Ok(f) => {
                f.take(MAX_OBJECT as u64 + 1).read_to_end(&mut data)?;
                Ok(Some(data))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn save(&mut self, bytes: &[u8]) -> Result<()> {
        if self.lock.is_none() {
            return Err(invalid("anchor not locked"));
        }
        let tmp = self.root.join(format!(
            "pending-{}",
            libsodium_rs::utils::bin2hex(&random_id())
        ));
        let mut f = options().create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, self.root.join("publisher"))?;
        disk::sync_dir(&self.root)
    }
}
pub(crate) struct Anchor {
    sink: Box<dyn AnchorStore>,
    key: Key,
    location: Id,
}
impl Anchor {
    pub fn new(sink: impl AnchorStore + 'static, owner: &Owner, location: Id) -> Result<Self> {
        Ok(Self {
            sink: Box::new(sink),
            key: owner.derive(b"ANCHOR02")?,
            location,
        })
    }
    pub fn load(&mut self) -> Result<Option<(Snapshot, Vec<u8>)>> {
        let Some(bytes) = self.sink.load()? else {
            return Ok(None);
        };
        let raw = open(&self.key, b"steady-anchor-v3", &bytes)?;
        let [location, pin, pending] = decode(&raw, 32)?;
        if location != self.location {
            return Err(invalid("wrong publication target"));
        }
        Ok(Some((Snapshot::from_bytes(pin)?, pending.to_vec())))
    }
    pub fn save(&mut self, head: Snapshot, pending: &[u8]) -> Result<()> {
        let bytes = seal(
            &self.key,
            b"steady-anchor-v3",
            &encode(32, &[&self.location, &head.to_bytes(), pending]),
        )?;
        if bytes.len() > MAX_OBJECT {
            return Err(invalid("oversized anchor"));
        }
        self.sink.save(&bytes)?;
        if self.sink.load()?.as_deref() != Some(&bytes) {
            return Err(invalid("anchor readback mismatch"));
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "s3"))]
#[derive(Default)]
pub(crate) struct TestAnchor(Option<Vec<u8>>);
#[cfg(all(test, feature = "s3"))]
impl AnchorStore for TestAnchor {
    fn load(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.0.clone())
    }
    fn save(&mut self, data: &[u8]) -> Result<()> {
        self.0 = Some(data.to_vec());
        Ok(())
    }
}
