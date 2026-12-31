use super::*;
use std::io::{BufWriter, Write};

/// Policy for automatic tree destinations. No effect on V4 or explicit files.
#[derive(Clone, Debug)]
pub struct TreeRestoreOptions {
    /// Byte ceiling per metadata buffer (sort, shared queues, active batch).
    /// Minimum 16 KiB. Fixed I/O buffers, traversal stack and caches are separate.
    pub metadata_bytes: usize,
    /// Permit encrypted temporary metadata outside the repository.
    pub temporary: bool,
    /// Explicitly allow repeated full catalog scans if the sort cannot spill.
    pub allow_rescans: bool,
    /// Maximum number of pending name changes per group, at least one.
    pub batch_size: usize,
    /// Exact, unused JSON Lines path. Its parent must exist. None chooses
    /// an unused name at the destination root. The report contains cleartext.
    pub report_path: Option<PathBuf>,
}
impl Default for TreeRestoreOptions {
    /// Use 16 MiB per buffer, encrypted spill and up to 1,000 changes
    /// per batch. No automatic catalog rescans. O(1).
    fn default() -> Self {
        Self {
            metadata_bytes: 16 << 20,
            temporary: true,
            allow_rescans: false,
            batch_size: 1000,
            report_path: None,
        }
    }
}
/// Why a snapshot path differs from the restored path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameReason {
    /// The volume identified an occupied name.
    Collision,
    /// Only the containing directory changed.
    Parent,
    /// A shorter component was necessary.
    Shortened,
    /// The original parent could not accommodate a usable path.
    Recovered,
}
impl RenameReason {
    fn label(self) -> &'static str {
        match self {
            Self::Collision => "collision",
            Self::Parent => "parent",
            Self::Shortened => "shortened",
            Self::Recovered => "recovered",
        }
    }
}
/// A confirmed path change. Paths use snapshot-relative slash notation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameEvent {
    pub original: String,
    pub restored: String,
    pub kind: EntryKind,
    pub reason: RenameReason,
    pub report_path: PathBuf,
}
/// Completed tree installation. Integrity and parity incidents are separate.
#[derive(Debug)]
pub struct TreeRestoreReport {
    pub report_path: Option<PathBuf>,
    /// Includes renamed directories and descendants with changed paths.
    pub changed: u64,
    pub catalog: SortStats,
}

pub(super) struct Journal<'a> {
    pub root: &'a Path,
    pub options: TreeRestoreOptions,
    pub id: SnapshotId,
    pub changed: u64,
    pub path: Option<PathBuf>,
    pub notify: &'a mut dyn FnMut(&RenameEvent) -> Result<()>,
    file: Option<BufWriter<File>>,
    serial: u64,
    outcomes: u64,
    confirmed: u64,
}
impl<'a> Journal<'a> {
    pub fn new(
        root: &'a Path,
        id: SnapshotId,
        mut options: TreeRestoreOptions,
        store: Option<&Path>,
        notify: &'a mut dyn FnMut(&RenameEvent) -> Result<()>,
    ) -> Result<Self> {
        if let Some(path) = &mut options.report_path {
            let abs = std::path::absolute(&*path)?;
            let dir = abs
                .parent()
                .ok_or_else(|| invalid("missing report parent"))?
                .canonicalize()?;
            disk::dir(&dir)?;
            if store.is_some_and(|p| dir.starts_with(p)) {
                return Err(invalid("report inside repository"));
            }
            *path = dir.join(
                abs.file_name()
                    .ok_or_else(|| invalid("invalid report name"))?,
            );
        }
        Ok(Self {
            root,
            id,
            options,
            changed: 0,
            notify,
            file: None,
            serial: 0,
            outcomes: 0,
            confirmed: 0,
            path: None,
        })
    }
    fn open(&mut self) -> Result<()> {
        if self.file.is_some() {
            return Ok(());
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut n = 1u64;
        loop {
            let path = self.options.report_path.clone().unwrap_or_else(|| {
                self.root.join(if n == 1 {
                    ".steady-renames.jsonl".into()
                } else {
                    format!(".steady-renames ({n}).jsonl")
                })
            });
            // Windows can return access denied when the name belongs to a
            // directory. Skip known occupied default names before create_new.
            if self.options.report_path.is_none() && fs::symlink_metadata(&path).is_ok() {
                n = n
                    .checked_add(1)
                    .ok_or_else(|| invalid("report name exhausted"))?;
                continue;
            }
            let file = match opts.open(&path) {
                Ok(f) => f,
                Err(e)
                    if self.options.report_path.is_none()
                        && e.kind() == io::ErrorKind::AlreadyExists =>
                {
                    n = n
                        .checked_add(1)
                        .ok_or_else(|| invalid("report name exhausted"))?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut out = BufWriter::new(file);
            writeln!(
                out,
                r#"{{"format":1,"snapshot":"{}"}}"#,
                libsodium_rs::utils::bin2hex(&self.id.0)
            )?;
            out.flush()?;
            out.get_ref().sync_all()?;
            disk::sync_dir(
                path.parent()
                    .ok_or_else(|| invalid("missing report parent"))?,
            )?;
            self.path = Some(path);
            self.file = Some(out);
            return Ok(());
        }
    }
    pub fn plan(&mut self, e: &SnapshotEntry, to: &str, reason: RenameReason) -> Result<u64> {
        self.open()?;
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or_else(|| invalid("name attempt counter exhausted"))?;
        let kind = if e.kind == EntryKind::File {
            "file"
        } else {
            "directory"
        };
        // V4 path components exclude control characters, quotes and backslashes.
        // Generated components must satisfy the same JSON string invariant.
        if [&e.name[..], to]
            .iter()
            .any(|s| s.contains(['"', '\\']) || s.chars().any(char::is_control))
        {
            return Err(invalid("unsafe JSON path"));
        }
        writeln!(
            self.file.as_mut().unwrap(),
            r#"{{"planned":{},"kind":"{}","from":"{}","to":"{}","reason":"{}"}}"#,
            self.serial,
            kind,
            e.name,
            to,
            reason.label()
        )?;
        Ok(self.serial)
    }
    pub fn result(&mut self, serial: u64, installed: bool) -> Result<()> {
        if self.outcomes.checked_add(1) != Some(serial) || serial > self.serial {
            return Err(invalid("unexpected rename outcome"));
        }
        self.outcomes = serial;
        self.confirmed += u64::from(installed);
        let state = if installed { "confirmed" } else { "refused" };
        writeln!(self.file.as_mut().unwrap(), r#"{{"{}":{}}}"#, state, serial)
    }
    pub fn sync(&mut self) -> Result<()> {
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| invalid("missing rename report"))?;
        file.flush()?;
        file.get_ref().sync_all()
    }
    pub fn finish(mut self, catalog: SortStats) -> Result<TreeRestoreReport> {
        if !naming::complete(
            self.serial,
            self.outcomes,
            self.confirmed,
            self.changed,
            self.file.is_some(),
        ) {
            return Err(invalid("incomplete rename journal"));
        }
        if let Some(out) = &mut self.file {
            writeln!(out, r#"{{"complete":true,"changed":{}}}"#, self.changed)?;
            self.sync()?;
        }
        Ok(TreeRestoreReport {
            report_path: self.path,
            changed: self.changed,
            catalog,
        })
    }
}
