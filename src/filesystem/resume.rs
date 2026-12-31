//! Resume from the actual destination. No journal, size or timestamp alone
//! attests to the contents of a file after a crash.
use super::*;
use libsodium_rs::crypto_generichash::State;
use std::{collections::HashSet, io::Read};

/// Outcome for one snapshot entry in a resumed tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResumeAction {
    /// An existing regular file matched the authenticated length and digest,
    /// or the existing directory was checked before descending into it.
    Reused,
    /// Created exclusively on this pass. The original path may be occupied.
    Installed,
}

/// One completed entry. Compare path with entry.name to find changed paths,
/// including previously installed aliases. Paths are relative to the tree root.
#[derive(Debug)]
pub struct ResumeEvent<'a> {
    pub entry: &'a SnapshotEntry,
    pub path: &'a str,
    pub action: ResumeAction,
}

/// File counts exclude directories. The tree report records new renames only.
#[derive(Debug)]
pub struct ResumeReport {
    pub reused_files: u64,
    pub reused_bytes: u128,
    pub restored_files: u64,
    pub restored_bytes: u128,
    pub tree: TreeRestoreReport,
}

impl<S: ReadStore> Repository<S> {
    /// Resume in a private, stable directory, preserving conflicts under their
    /// existing names. Authenticate the selected catalog before installing files.
    /// O(n log(n+1)) sort comparisons plus bytes checked locally and decoded.
    /// Memory includes a set of filesystem identities for the widest directory.
    pub fn resume_tree(
        &self,
        id: SnapshotId,
        destination: impl AsRef<Path>,
    ) -> Result<ResumeReport> {
        self.resume_tree_with_options(
            id,
            destination,
            TreeRestoreOptions::default(),
            |_| Ok(()),
            None,
        )
        .map(|pair| pair.0)
        .map_err(|e| e.cause)
    }

    /// Recheck each existing file against its V3 manifest. Emit synchronous
    /// entry outcomes. An observer error stops the pass and leaves completed
    /// files for another attempt. Supply an unused custom report path per pass.
    /// O(n log(n+1) + bytes checked and restored) at bounded path lengths,
    /// plus retries, parity and optional rescans. Only resume a private tree
    /// whose ancestors and contents remain under exclusive caller control.
    pub fn resume_tree_with_options(
        &self,
        id: SnapshotId,
        destination: impl AsRef<Path>,
        options: TreeRestoreOptions,
        mut on_entry: impl FnMut(ResumeEvent<'_>) -> Result<()>,
        integrity: IntegrityCallback<'_>,
    ) -> IntegrityResult<ResumeReport> {
        self.with_recovery(CheckScope::Tree, integrity, |repo| {
            let mut stats = Counts::default();
            let state = Session {
                stats: &mut stats,
                notify: &mut on_entry,
                claimed: HashSet::new(),
                root_dirs: HashSet::new(),
                buffer: zeroize::Zeroizing::new(vec![0; 128 * 1024]),
            };
            let tree = repo.install_tree(
                id,
                destination.as_ref(),
                options,
                &mut |_| Ok(()),
                tree::Policy::Resume(state),
            )?;
            Ok(ResumeReport {
                reused_files: stats.reused_files,
                reused_bytes: stats.reused_bytes,
                restored_files: stats.restored_files,
                restored_bytes: stats.restored_bytes,
                tree,
            })
        })
    }
}

#[derive(Default)]
struct Counts {
    reused_files: u64,
    reused_bytes: u128,
    restored_files: u64,
    restored_bytes: u128,
}

type Identity = [u64; 2];
pub(crate) struct Session<'a> {
    stats: &'a mut Counts,
    notify: &'a mut dyn FnMut(ResumeEvent<'_>) -> Result<()>,
    // Physical identities prevent two equal-byte case or Unicode aliases
    // from satisfying two snapshot entries on an insensitive volume.
    claimed: HashSet<Identity>,
    root_dirs: HashSet<Identity>,
    buffer: zeroize::Zeroizing<Vec<u8>>,
}
impl Session<'_> {
    pub(super) fn finish_group(&mut self) {
        self.claimed = HashSet::new();
    }
    pub(super) fn recovery_dir(&self, path: &Path) -> Result<bool> {
        let m = fs::symlink_metadata(path)?;
        Ok(m.is_dir() && !disk::linked(&m) && !self.root_dirs.contains(&disk::directory_id(path)?))
    }

    fn account(
        &mut self,
        entry: &SnapshotEntry,
        path: &str,
        id: Identity,
        action: ResumeAction,
    ) -> Result<()> {
        if !self.claimed.insert(id) {
            return Err(invalid("duplicate physical restore destination"));
        }
        if entry.kind == EntryKind::Directory && !path.contains('/') {
            self.root_dirs.insert(id);
        }
        if entry.kind == EntryKind::File {
            match action {
                ResumeAction::Reused => {
                    self.stats.reused_files += 1;
                    self.stats.reused_bytes += u128::from(entry.size);
                }
                ResumeAction::Installed => {
                    self.stats.restored_files += 1;
                    self.stats.restored_bytes += u128::from(entry.size);
                }
            }
        }
        (self.notify)(ResumeEvent {
            entry,
            path,
            action,
        })
    }

    pub(super) fn installed(&mut self, root: &Path, e: &SnapshotEntry, to: &str) -> Result<()> {
        let path = root.join(to);
        let id = if e.kind == EntryKind::Directory {
            disk::directory_id(&path)?
        } else {
            disk::file_id(&disk::checked_regular(&path, e.size)?)?
        };
        self.account(e, to, id, ResumeAction::Installed)
    }

    pub(super) fn reuse(
        &mut self,
        root: &Path,
        e: &SnapshotEntry,
        to: &str,
        expected: Digest,
    ) -> Result<bool> {
        let path = root.join(to);
        let before = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        if disk::linked(&before) {
            return Err(invalid("link in resumed restore"));
        }
        let id = match e.kind {
            EntryKind::Directory if before.is_dir() => disk::directory_id(&path)?,
            EntryKind::File if before.is_file() && before.len() == e.size => {
                let mut file = disk::checked_regular(&path, e.size)?;
                let id = disk::file_id(&file)?;
                if self.claimed.contains(&id) {
                    return Ok(false);
                }
                let mut state = State::new(None, 32).map_err(crypto::failure)?;
                let mut remaining = e.size;
                while remaining > 0 {
                    let len = remaining.min(self.buffer.len() as u64) as usize;
                    file.read_exact(&mut self.buffer[..len])?;
                    state.update(&self.buffer[..len]);
                    remaining -= len as u64;
                }
                if file.read(&mut [0])? != 0
                    || !same(&before, &file.metadata()?)?
                    || !same(&before, &fs::symlink_metadata(&path)?)?
                    || disk::file_id(&disk::checked_regular(&path, e.size)?)? != id
                {
                    return Err(invalid("destination changed during verification"));
                }
                if state.finalize().as_slice() != expected.0 {
                    return Ok(false);
                }
                id
            }
            _ => return Ok(false),
        };
        if self.claimed.contains(&id) {
            return Ok(false);
        }
        self.account(e, to, id, ResumeAction::Reused)?;
        Ok(true)
    }
}
