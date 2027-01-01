use crate::{Id, MAX_OBJECT, ReadStore, WriteStore, crypto, invalid};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Result, Seek, Write},
    path::{Path, PathBuf},
};

#[cfg(unix)]
#[path = "durability.rs"]
mod durability;

// Two lowercase ASCII letters or digits per shard. None is unconfirmed.
#[cfg(unix)]
type Shards = std::sync::Mutex<std::collections::BTreeMap<[u8; 2], Option<[u64; 2]>>>;

/// Private, application-controlled directory on one local volume.
/// The caller controls access to the directory and all its ancestors.
pub struct Disk(PathBuf, Id, #[cfg(unix)] Shards);
pub(crate) fn dir(path: &Path) -> Result<()> {
    dir_metadata(path).map(drop)
}
fn dir_metadata(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || linked(&meta) {
        return Err(invalid("expected a private directory"));
    }
    Ok(meta)
}
#[cfg(windows)]
pub(crate) fn linked(m: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0
}
#[cfg(unix)]
pub(crate) fn linked(m: &fs::Metadata) -> bool {
    m.file_type().is_symlink()
}
pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

#[cfg(unix)]
impl durability::Root for &File {
    type Error = io::Error;
    fn sync(&mut self) -> Result<()> {
        #[cfg(test)]
        if durability_tests::FAIL_SYNC.get() {
            return Err(io::Error::other("injected directory sync failure"));
        }
        self.sync_all()
    }
}

fn directory(path: &Path) -> Result<File> {
    let mut opt = OpenOptions::new();
    opt.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::*;
        opt.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let file = opt.open(path)?;
    let m = file.metadata()?;
    if linked(&m) || !m.is_dir() {
        return Err(invalid("unexpected directory handle"));
    }
    Ok(file)
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Read the live Windows handle identity and link count"
)]
fn win_info(
    f: &File,
) -> Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
    let mut info = MaybeUninit::uninit();
    // SAFETY: the live file handle and output buffer are valid for this call.
    if unsafe {
        windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle(
            f.as_raw_handle(),
            info.as_mut_ptr(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the preceding call initialized the structure on success.
    Ok(unsafe { info.assume_init() })
}
pub(crate) fn file_id(f: &File) -> Result<[u64; 2]> {
    #[cfg(unix)]
    let ids = {
        use std::os::unix::fs::MetadataExt;
        let m = f.metadata()?;
        [m.dev(), m.ino()]
    };
    #[cfg(windows)]
    let ids = {
        let m = win_info(f)?;
        [
            u64::from(m.dwVolumeSerialNumber),
            (u64::from(m.nFileIndexHigh) << 32) | u64::from(m.nFileIndexLow),
        ]
    };
    Ok(ids)
}
pub(crate) fn directory_id(path: &Path) -> Result<[u64; 2]> {
    file_id(&directory(path)?)
}
fn identity(path: &Path, f: &File) -> Result<Id> {
    let ids = file_id(f)?;
    crypto::hash(
        &crate::record::encode(
            36,
            &[
                path.as_os_str().as_encoded_bytes(),
                &ids[0].to_be_bytes(),
                &ids[1].to_be_bytes(),
            ],
        ),
        None,
    )
}
pub(crate) fn checked_file(path: &Path) -> Result<File> {
    checked_regular(path, MAX_OBJECT as u64)
}
pub(crate) fn checked_regular(path: &Path, maximum: u64) -> Result<File> {
    let mut opt = OpenOptions::new();
    opt.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opt.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let before = fs::symlink_metadata(path)?;
    if linked(&before) || !before.is_file() {
        return Err(invalid("unexpected object path"));
    }
    let file = opt.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || linked(&meta) || meta.len() > maximum {
        return Err(invalid("invalid object handle"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.dev() != before.dev() || meta.ino() != before.ino() {
            return Err(invalid("linked or replaced object"));
        }
    }
    #[cfg(windows)]
    if win_info(&file)?.nNumberOfLinks != 1 {
        return Err(invalid("unexpected hard link"));
    }
    Ok(file)
}

#[cfg(target_os = "macos")]
#[allow(
    unsafe_code,
    reason = "Publish exclusively relative to a pinned directory and use F_FULLFSYNC"
)]
fn atomic_in<T>(
    refused: &mut bool,
    parent: &File,
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
    };
    let dst = CString::new(
        path.file_name()
            .ok_or_else(|| invalid("missing destination"))?
            .as_bytes(),
    )?;
    let tmp = CString::new(format!(
        ".stage-{}",
        libsodium_rs::utils::bin2hex(&crypto::random_id())
    ))?;
    let fd = parent.as_raw_fd();
    // SAFETY: both names are single components. The directory stays open throughout.
    let raw = unsafe {
        libc::openat(
            fd,
            tmp.as_ptr(),
            libc::O_CREAT | libc::O_WRONLY | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600 as libc::c_int,
        )
    };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor, transferred to this File once.
    let mut file = unsafe { File::from_raw_fd(raw) };
    let result = (|| {
        let value = write(&mut file)?;
        file.flush()?;
        file.sync_all()?;
        // SAFETY: F_FULLFSYNC has no additional argument.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both strings and the directory descriptor are live.
        if unsafe { libc::renameatx_np(fd, tmp.as_ptr(), fd, dst.as_ptr(), libc::RENAME_EXCL) } != 0
        {
            *refused = true;
            return Err(io::Error::last_os_error());
        }
        Ok(value)
    })();
    if result.is_err() {
        // SAFETY: only the unpublished staging name in this pinned directory.
        unsafe { libc::unlinkat(fd, tmp.as_ptr(), 0) };
    }
    let value = result?;
    parent.sync_all()?;
    Ok(value)
}
#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "MoveFileExW with write-through and no replacement"
)]
fn exclusive(src: &Path, dst: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    fn wide(p: &Path) -> Result<Vec<u16>> {
        let mut v: Vec<_> = p.as_os_str().encode_wide().collect();
        if v.contains(&0) {
            return Err(invalid("invalid path"));
        }
        v.push(0);
        Ok(v)
    }
    let from = wide(src)?;
    let to = wide(dst)?;
    // SAFETY: both UTF-16 buffers are terminated and live through the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(target_os = "linux")]
#[allow(unsafe_code, reason = "Atomic rename with RENAME_NOREPLACE")]
fn exclusive(src: &Path, dst: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let src = CString::new(src.as_os_str().as_bytes())?;
    let dst = CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: both C strings live until the syscall returns. No link/unlink
    // fallback: a crash between those operations leaves an unreadable inode.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn exclusive(src: &Path, dst: &Path) -> Result<()> {
    fs::hard_link(src, dst)
}

pub(crate) fn atomic<T>(path: &Path, write: impl FnOnce(&mut File) -> Result<T>) -> Result<T> {
    atomic_status(path, &mut false, write)
}

pub(crate) fn restore_file<T>(
    store: &dyn ReadStore,
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    atomic_outside(path, store.local_root(), &mut false, write)
}

// Only the final exclusive create can report a name collision. An identical
// error from the writer, staging, or a later sync must never trigger a retry.
pub(crate) fn atomic_status<T>(
    path: &Path,
    refused: &mut bool,
    write: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    atomic_outside(path, None, refused, write)
}

fn atomic_outside<T>(
    path: &Path,
    repository: Option<&Path>,
    refused: &mut bool,
    write: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    *refused = false;
    crypto::init()?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    dir(parent)?;
    let canonical = parent.canonicalize()?;
    if repository.is_some_and(|root| canonical.starts_with(root)) {
        return Err(invalid("cannot restore into the repository"));
    }
    let _pinned = directory(&canonical)?;
    #[cfg(target_os = "macos")]
    {
        atomic_in(refused, &_pinned, path, write)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let tmp = parent.join(format!(
            ".stage-{}",
            libsodium_rs::utils::bin2hex(&crypto::random_id())
        ));
        let mut opts = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.create_new(true).write(true).open(&tmp)?;
        let stage: Result<T> = (|| {
            let value = write(&mut file)?;
            file.flush()?;
            file.sync_all()?;
            Ok(value)
        })();
        drop(file);
        let result = stage.and_then(|v| {
            exclusive(&tmp, path).inspect_err(|_| *refused = true)?;
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
            fs::remove_file(&tmp)?;
            Ok(v)
        });
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        let value = result?;
        sync_dir(parent)?;
        Ok(value)
    }
}
pub(crate) fn check_name(name: &str) -> Result<()> {
    if !matches!(name.len(), 17 | 65)
        || !name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(invalid("invalid storage key"));
    }
    Ok(())
}
impl Disk {
    /// Canonicalize an existing private directory and remember its identity for replacement
    /// checks. O(path length) local storage and path processing plus filesystem calls.
    pub fn new(path: impl AsRef<Path>) -> Result<Self> {
        dir(path.as_ref())?;
        crypto::init()?;
        let path = path.as_ref().canonicalize()?;
        let id = identity(&path, &directory(&path)?)?;
        Ok(Self(
            path,
            id,
            #[cfg(unix)]
            Shards::default(),
        ))
    }
    fn root(&self) -> Result<File> {
        let dir = directory(&self.0)?;
        if identity(&self.0, &dir)? != self.1 {
            return Err(invalid("storage root replaced"));
        }
        Ok(dir)
    }
    fn path(&self, name: &str, create: Option<&File>) -> Result<PathBuf> {
        check_name(name)?;
        dir(&self.0)?;
        let suffix = &name[name.len() - 2..];
        let shard = self.0.join(suffix);
        if let Some(_root) = create {
            // Serialize preparation on this handle. Another writer can observe
            // mkdir before its creator has synchronized the parent directory.
            #[cfg(unix)]
            let mut shards = self.2.lock().map_err(|_| invalid("shard cache poisoned"))?;
            let _created = match fs::create_dir(&shard) {
                Ok(()) => true,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => false,
                Err(e) => return Err(e),
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let key = [suffix.as_bytes()[0], suffix.as_bytes()[1]];
                let cached = shards.entry(key).or_default();
                let m = dir_metadata(&shard).inspect_err(|_| *cached = None)?;
                let mut root = _root;
                durability::prepare(&mut root, cached, [m.dev(), m.ino()], _created)?;
            }
            #[cfg(windows)]
            dir(&shard)?;
        } else {
            dir(&shard)?;
        }
        Ok(shard.join(name))
    }
    fn file(&self, name: &str) -> Result<File> {
        let path = self.path(name, None)?;
        let _shard = directory(path.parent().unwrap())?;
        checked_file(&path)
    }
}
impl WriteStore for Disk {
    fn confirm_existing(&self, name: &str) -> Result<()> {
        let _root = self.root()?;
        let path = self.path(name, None)?;
        let _parent = directory(path.parent().unwrap())?;
        // Directory durability can be uncertain after an exclusive rename.
        // On Windows publication itself uses MOVEFILE_WRITE_THROUGH.
        #[cfg(unix)]
        {
            checked_file(&path)?.sync_all()?;
            _parent.sync_all()?;
            _root.sync_all()?;
        }
        Ok(())
    }
    fn is_empty(&self) -> Result<bool> {
        let _root = self.root()?;
        Ok(fs::read_dir(&self.0)?.next().transpose()?.is_none())
    }
    fn create(&self, name: &str, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_OBJECT {
            return Err(invalid("oversized object"));
        }
        let root = self.root()?;
        atomic(&self.path(name, Some(&root))?, |file| {
            file.write_all(bytes)?;
            #[cfg(test)]
            if name == "c0000000000000001" && std::env::var_os("NEWLIN_STOP_IN_STAGE").is_some() {
                file.sync_all()?;
                std::process::exit(66);
            }
            Ok(())
        })
    }
}
impl Disk {
    fn last_key(&self, prefix: char, parse: fn(&str) -> Result<u64>) -> Result<u64> {
        let _root = self.root()?;
        let mut last = 0;
        for shard in fs::read_dir(&self.0)? {
            let shard = shard?;
            let name = shard.file_name();
            let Some(name) = name.to_str().filter(|s| s.len() == 2) else {
                continue;
            };
            dir(&shard.path())?;
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                let key = entry.file_name();
                if let Some(key) = key.to_str().filter(|s| s.starts_with(prefix)) {
                    if !key.ends_with(name) {
                        return Err(invalid("misplaced publication"));
                    }
                    last = last.max(parse(key)?);
                }
            }
        }
        Ok(last)
    }
}
impl ReadStore for Disk {
    fn visit_names(&self, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        let _root = self.root()?;

        for shard in fs::read_dir(&self.0)? {
            let shard = shard?;
            if shard.file_name().to_str().is_none_or(|s| s.len() != 2) {
                return Err(invalid("unexpected repository directory"));
            }
            let _guard = directory(&shard.path())?;
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                let m = fs::symlink_metadata(entry.path())?;
                if linked(&m) || !m.is_file() {
                    return Err(invalid("unexpected storage entry"));
                }
                let name = entry.file_name();
                let key = name
                    .to_str()
                    .ok_or_else(|| invalid("invalid object name"))?;
                if !key.ends_with(shard.file_name().to_str().unwrap_or_default()) {
                    return Err(invalid("wrong storage shard"));
                }
                visit(key)?;
            }
        }
        self.root()?;
        Ok(())
    }
    fn usage(&self) -> Result<crate::StoreUsage> {
        let _root = self.root()?;
        let mut total = crate::StoreUsage::default();
        for shard in fs::read_dir(&self.0)? {
            let shard = shard?;
            if shard.file_name().to_str().is_none_or(|s| s.len() != 2) {
                return Err(invalid("unexpected repository directory"));
            }
            let _guard = directory(&shard.path())?;
            for entry in fs::read_dir(shard.path())? {
                let m = fs::symlink_metadata(entry?.path())?;
                if linked(&m) || !m.is_file() {
                    return Err(invalid("unexpected storage entry"));
                }
                total.add(1, m.len())?;
            }
        }
        self.root()?;
        Ok(total)
    }
    fn local_root(&self) -> Option<&Path> {
        Some(&self.0)
    }
    fn salvage_candidates(
        &self,
        issue: &mut dyn FnMut(io::ErrorKind),
    ) -> Result<Box<dyn Iterator<Item = u64>>> {
        let _root = self.root()?;
        let mut positions = std::collections::BTreeSet::new();
        for shard in fs::read_dir(&self.0)? {
            let shard = match shard {
                Ok(shard) => shard,
                Err(e) => {
                    issue(e.kind());
                    continue;
                }
            };
            if shard.file_name().len() != 2 {
                continue;
            }
            let path = shard.path();
            let entries = match dir(&path).and_then(|_| fs::read_dir(&path)) {
                Ok(entries) => entries,
                Err(e) => {
                    issue(e.kind());
                    continue;
                }
            };
            for entry in entries {
                let key = match entry {
                    Ok(entry) => entry.file_name(),
                    Err(e) => {
                        issue(e.kind());
                        continue;
                    }
                };
                if let Some(key) = key.to_str()
                    && let Ok(n) = crate::repository::sequence(key)
                        .or_else(|_| crate::parity::root_sequence(key))
                {
                    positions.insert(n);
                }
            }
        }
        self.root()?;
        Ok(Box::new(positions.into_iter().rev()))
    }
    fn last_publication(&self) -> Result<u64> {
        self.last_key('c', crate::repository::sequence)
    }
    fn last_protection(&self) -> Result<u64> {
        self.last_key('q', crate::parity::root_sequence)
    }
    fn location(&self) -> Result<Id> {
        self.root()?;
        Ok(self.1)
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let _root = self.root()?;
        let f = match self.file(name) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                self.root()?;
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let mut buf = Vec::new();
        f.take(MAX_OBJECT as u64 + 1).read_to_end(&mut buf)?;
        if buf.len() > MAX_OBJECT {
            return Err(invalid("oversized object"));
        }
        Ok(Some(buf))
    }
    fn range(&self, name: &str, offset: usize, length: usize) -> Result<Vec<u8>> {
        if offset.checked_add(length).is_none_or(|n| n > MAX_OBJECT) {
            return Err(invalid("invalid range"));
        }
        let _root = self.root()?;
        let mut f = self.file(name)?;
        f.seek(io::SeekFrom::Start(offset as u64))?;
        let mut bytes = vec![0; length];
        f.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

#[cfg(all(test, unix))]
mod durability_tests {
    use super::*;

    thread_local! {
        pub(super) static FAIL_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn retry_after_failed_shard_sync() -> Result<()> {
        crypto::init()?;
        let root = std::env::temp_dir().join(format!(
            "newlin-shard-{}",
            libsodium_rs::utils::bin2hex(&crypto::random_id())
        ));
        fs::create_dir(&root)?;
        let first = Disk::new(&root)?;
        let second = Disk::new(&root)?;
        let name = "c0000000000000001";
        FAIL_SYNC.set(true);
        let initial = first.create(name, b"record");
        let visible = root.join("01").is_dir();
        let retry = first.create(name, b"record");
        let other = second.create(name, b"record");
        FAIL_SYNC.set(false);
        let before = first.get(name)?;
        let recovery = first.create(name, b"record");
        let after = first.get(name)?;

        // Only this instance has confirmed 01. Other shards need their own sync.
        FAIL_SYNC.set(true);
        let cached = first.create("c0000000000000101", b"second");
        let new_shard = first.create("c0000000000000002", b"third");
        let separate = second.create("c0000000000000201", b"fourth");
        // Keep the old directory alive to force a new inode under the same name.
        fs::rename(root.join("01"), root.join("old"))?;
        fs::create_dir(root.join("01"))?;
        let replaced = first.create(name, b"replacement");
        FAIL_SYNC.set(false);
        let finally = first.create(name, b"replacement");
        fs::remove_dir_all(&root)?;

        assert!(visible);
        for result in [initial, retry, other, new_shard, separate, replaced] {
            assert_eq!(
                result.unwrap_err().to_string(),
                "injected directory sync failure"
            );
        }
        assert!(before.is_none());
        recovery?;
        assert_eq!(after.as_deref(), Some(b"record".as_slice()));
        cached?;
        finally?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn exclusive_publication_never_leaves_two_names() -> Result<()> {
        if let Some(dir) = std::env::var_os("NEWLIN_LEGACY_LINK_EXIT") {
            let dir = Path::new(&dir);
            fs::hard_link(dir.join("staged"), dir.join("published"))?;
            std::process::exit(64);
        }
        crypto::init()?;
        let root = std::env::temp_dir().join(format!(
            "newlin-exclusive-{}",
            libsodium_rs::utils::bin2hex(&crypto::random_id())
        ));
        fs::create_dir(&root)?;
        let staged = root.join("staged");
        let published = root.join("published");
        fs::write(&staged, b"complete")?;
        // Reproduce the old link/unlink window in a separate process.
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "disk::tests::exclusive_publication_never_leaves_two_names",
            ])
            .env("NEWLIN_LEGACY_LINK_EXIT", &root)
            .output()?;
        assert_eq!(child.status.code(), Some(64));
        assert_eq!(fs::metadata(&published)?.nlink(), 2);
        assert!(checked_file(&published).is_err());
        fs::remove_file(&published)?;
        exclusive(&staged, &published)?;
        assert!(!staged.exists());
        assert_eq!(checked_file(&published)?.metadata()?.nlink(), 1);
        fs::write(&staged, b"other")?;
        assert_eq!(
            exclusive(&staged, &published).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&published)?, b"complete");
        fs::remove_dir_all(root)?;
        Ok(())
    }
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Query the caller's free space and allocation unit for a live Windows directory"
)]
pub(crate) fn capacity(path: &Path) -> Result<(u64, u64, Option<u64>)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetVolumePathNameW,
    };
    let id = win_info(&directory(path)?)?.dwVolumeSerialNumber;
    let input: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut root = vec![0u16; 32768];
    let (mut free, mut sectors, mut bytes) = (0u64, 0u32, 0u32);
    // SAFETY: the OS paths are terminated, the output lengths are in UTF-16
    // units and all non-null outputs are live for the duration of these calls.
    unsafe {
        if GetDiskFreeSpaceExW(
            input.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let unit = (GetVolumePathNameW(input.as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
            && GetDiskFreeSpaceW(
                root.as_ptr(),
                &mut sectors,
                &mut bytes,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) != 0)
            .then_some(u64::from(sectors) * u64::from(bytes))
            .filter(|n| *n != 0);
        Ok((u64::from(id), free, unit))
    }
}
