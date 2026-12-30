//! Portable regular-file snapshots. As for Disk, the caller owns the source,
//! the destination and their ancestors for the duration of the operation.
use crate::{backup::Transaction, *};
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(path)?;
    disk::sync_dir(path.parent().ok_or_else(|| invalid("missing parent"))?)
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
    /// leave complete files. Retry into a fresh destination, never overwrite.
    /// Resolves n entries with n lookups and O(n log(n+1)) name comparisons, then verifies each
    /// file in O(bytes) decoding time. Keeps names and bounded block buffers.
    pub fn restore_tree(&self, id: SnapshotId, destination: impl AsRef<Path>) -> Result<()> {
        self.restore_tree_with_report(id, destination, None)
            .map(|r| r.0)
            .map_err(|e| e.cause)
    }
    pub(crate) fn restore_tree_raw(
        &self,
        id: SnapshotId,
        destination: impl AsRef<Path>,
    ) -> Result<()> {
        if self.snapshot_info_raw(id)?.kind != SnapshotKind::Tree {
            return Err(invalid("expected a directory snapshot"));
        }
        let entries = self.entries_raw(id)?;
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
            .is_some_and(|repo| root.starts_with(repo))
        {
            return Err(invalid("cannot restore into the repository"));
        }
        match fs::symlink_metadata(&root) {
            Ok(_) => {
                disk::dir(&root)?;
                if fs::read_dir(&root)?.next().transpose()?.is_some() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "restore destination not empty",
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => make_dir(&root)?,
            Err(e) => return Err(e),
        }
        let mut dirs: Vec<(PathBuf, SystemTime)> = Vec::new();
        for entry in entries {
            let path = root.join(&entry.name);
            let modified = entry.modified.ok_or_else(|| invalid("missing timestamp"))?;
            match entry.kind {
                EntryKind::Directory => {
                    make_dir(&path)?;
                    dirs.push((path, modified));
                }
                EntryKind::File => disk::atomic(&path, |file| {
                    self.restore_raw(entry.version, &mut *file, Parallelism::default())?;
                    file.set_modified(modified)
                })?,
                EntryKind::Stream => return Err(invalid("stream in directory snapshot")),
            }
        }
        for (dir, time) in dirs.into_iter().rev() {
            set_directory_time(&dir, time)?;
        }
        disk::sync_dir(&root)
    }
}
