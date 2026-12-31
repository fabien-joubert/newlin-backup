//! Portable regular-file snapshots. As for Disk, the caller owns the source,
//! the destination and their ancestors for the duration of the operation.
use crate::{backup::Transaction, *};
mod naming;
mod queue;
mod report;
mod resume;
pub use resume::{ResumeAction, ResumeEvent, ResumeReport};
pub(crate) mod tree;
pub use report::{RenameEvent, RenameReason, TreeRestoreOptions, TreeRestoreReport};
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(crate) fn validate_path(name: &str) -> Result<()> {
    for (depth, part) in name.split('/').enumerate() {
        let base = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        });
        if depth >= 256
            || part.is_empty()
            || part.len() > 255
            || part.ends_with(['.', ' '])
            || part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || part.chars().any(char::is_control)
            || device
        {
            return Err(invalid("unsupported or unsafe relative path"));
        }
    }
    Ok(())
}

pub(crate) fn check_source(root: &Path, store: Option<&Path>) -> Result<()> {
    disk::dir(root)?;
    if let Some(store) = store {
        let root = root.canonicalize()?;
        if store.starts_with(&root) || root.starts_with(store) {
            return Err(invalid("source and repository overlap"));
        }
    }
    Ok(())
}

pub(crate) fn same(a: &fs::Metadata, b: &fs::Metadata) -> Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (a.file_attributes() | b.file_attributes()) & 0x400 != 0 {
            return Ok(false);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (a.dev(), a.ino(), a.ctime(), a.ctime_nsec())
            != (b.dev(), b.ino(), b.ctime(), b.ctime_nsec())
        {
            return Ok(false);
        }
    }
    Ok(a.file_type() == b.file_type() && a.len() == b.len() && a.modified()? == b.modified()?)
}

pub(crate) fn source_file(path: &Path, before: &fs::Metadata) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !same(before, &file.metadata()?)? {
        return Err(invalid("source replaced while opening"));
    }
    Ok(file)
}

pub(crate) fn walk<S: WriteStore>(
    dir: &Path,
    prefix: &str,
    tx: &mut Transaction<'_, '_, S>,
) -> Result<()> {
    disk::dir(dir)?;
    let parent = fs::symlink_metadata(dir)?;
    let mut children = fs::read_dir(dir)?.collect::<Result<Vec<_>>>()?;
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let path = child.path();
        let part = child.file_name().into_string().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("non UTF-8 name under {}", dir.display()),
            )
        })?;
        let name = if prefix.is_empty() {
            part
        } else {
            format!("{prefix}/{part}")
        };
        visit(&path, &name, tx).map_err(|e| io::Error::new(e.kind(), format!("{name}: {e}")))?;
    }
    if !same(&parent, &fs::symlink_metadata(dir)?)? {
        return Err(invalid("directory changed during backup"));
    }
    Ok(())
}

fn visit<S: WriteStore>(path: &Path, name: &str, tx: &mut Transaction<'_, '_, S>) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let modified = Some(meta.modified()?);
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid("unsupported reparse point"));
        }
    }
    if meta.is_dir() {
        tx.add(
            EntryKind::Directory,
            modified,
            Stream::new(name, &mut io::empty()),
        )?;
        walk(path, name, tx)?;
    } else if meta.is_file() {
        let mut file = source_file(path, &meta)?;
        let mut input = Stream::new(name, &mut file);
        input.size = Some(meta.len());
        tx.add(EntryKind::File, modified, input)?;
        if !same(&meta, &file.metadata()?)? {
            return Err(invalid("file changed during backup"));
        }
    } else {
        return Err(invalid("only ordinary files and directories are supported"));
    }
    if !same(&meta, &fs::symlink_metadata(path)?)? {
        return Err(invalid("source changed during backup"));
    }
    Ok(())
}

pub(crate) fn make_dir(path: &Path) -> Result<()> {
    create_dir(path)?;
    disk::sync_dir(path.parent().ok_or_else(|| invalid("missing parent"))?)
}

fn create_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(path)?;
    Ok(())
}

fn set_directory_time(path: &Path, time: SystemTime) -> Result<()> {
    let mut opt = OpenOptions::new();
    #[cfg(unix)]
    opt.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        };
        opt.custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .access_mode(FILE_WRITE_ATTRIBUTES);
    }
    opt.open(path)?.set_modified(time)?;
    disk::sync_dir(path)
}

impl<S: ReadStore> Repository<S> {
    /// Restore into a new or empty private directory. An interrupted restore can
    /// leave complete files. Use resume_tree to recheck them in place.
    /// Resolves n entries with n lookups and O(n log(n+1)) name comparisons, then verifies each
    /// file in O(bytes) decoding time. Uses bounded metadata batches and encrypted spill.
    /// Colliding names are adapted and recorded in a local JSON Lines report.
    pub fn restore_tree(&self, id: SnapshotId, destination: impl AsRef<Path>) -> Result<()> {
        self.restore_tree_with_report(id, destination, None)
            .map(|r| r.0)
            .map_err(|e| e.cause)
    }
    /// Restore a tree with explicit memory and report policy. Calls the observer
    /// after a batch is confirmed. Errors can leave files and a partial report.
    /// Uses O(n log(n+1)) name comparisons, O(bytes) decoding and O(n + path bytes)
    /// encrypted scratch at fixed format limits. Opt-in rescans can cost a full
    /// catalog scan per batch. Read caches and integrity incidents are separate.
    pub fn restore_tree_with_options(
        &self,
        id: SnapshotId,
        destination: impl AsRef<Path>,
        options: TreeRestoreOptions,
        mut on_rename: impl FnMut(&RenameEvent) -> Result<()>,
        integrity: IntegrityCallback<'_>,
    ) -> IntegrityResult<TreeRestoreReport> {
        self.with_recovery(CheckScope::Tree, integrity, |repo| {
            repo.restore_tree_raw(id, destination.as_ref(), options, &mut on_rename)
        })
    }

    pub(crate) fn restore_tree_raw(
        &self,
        id: SnapshotId,
        destination: &Path,
        options: TreeRestoreOptions,
        on_rename: &mut dyn FnMut(&RenameEvent) -> Result<()>,
    ) -> Result<TreeRestoreReport> {
        self.install_tree(id, destination, options, on_rename, tree::Policy::Direct)
    }
    pub(crate) fn install_tree(
        &self,
        id: SnapshotId,
        destination: &Path,
        options: TreeRestoreOptions,
        on_rename: &mut dyn FnMut(&RenameEvent) -> Result<()>,
        policy: tree::Policy<'_>,
    ) -> Result<TreeRestoreReport> {
        if options.batch_size == 0 {
            return Err(invalid("empty rename batch"));
        }
        let resuming = matches!(&policy, tree::Policy::Resume(_));
        let prepare = if resuming {
            browse::RestoreCatalog::prepare_resume
        } else {
            browse::RestoreCatalog::prepare
        };
        let mut catalog = prepare(
            self,
            id,
            BrowseOptions {
                sort_bytes: options.metadata_bytes,
                temporary: options.temporary,
                ..Default::default()
            },
            options.allow_rescans,
        )?;
        if let tree::Policy::Planned(names, _, _) = &policy {
            let mut digest = [0; 32];
            catalog.walk(|row| {
                if let browse::TreeRow::Child(e) = row {
                    digest = preview::Names::accumulate(digest, &e)?;
                    names.path(&e.name)?;
                }
                Ok(())
            })?;
            if digest != names.digest {
                return Err(invalid("plan and V3 catalog differ"));
            }
        }
        let dest = std::path::absolute(destination)?;
        let parent = dest
            .parent()
            .ok_or_else(|| invalid("missing restore parent"))?
            .canonicalize()?;
        let root = parent.join(
            dest.file_name()
                .ok_or_else(|| invalid("missing directory name"))?,
        );
        if self
            .store
            .local_root()
            .is_some_and(|repo| root.starts_with(repo) || (resuming && repo.starts_with(&root)))
        {
            return Err(invalid("cannot restore into the repository"));
        }
        match fs::symlink_metadata(&root) {
            Ok(_) => {
                disk::dir(&root)?;
                if resuming {
                    check_source(&root, self.store.local_root())?;
                } else if fs::read_dir(&root)?.next().transpose()?.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "restore destination not empty",
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => make_dir(&root)?,
            Err(e) => return Err(e),
        }
        tree::restore(self, id, &root, options, on_rename, &mut catalog, policy)
    }
}

#[cfg(test)]
pub(crate) mod fault {
    use std::cell::Cell;
    thread_local! {
        pub static CUT: Cell<&'static str> = const { Cell::new("") };
        pub static SIMULATE: Cell<bool> = const { Cell::new(false) };
    }
    pub fn at(step: &str) {
        if CUT.get() == step {
            std::process::exit(83);
        }
    }
}
