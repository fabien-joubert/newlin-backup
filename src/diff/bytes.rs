use super::*;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use zeroize::Zeroizing;

mod align;
#[cfg(test)]
mod tests;

/// Which part of a file change the visitor receives. Contents are never retained by the report.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum DiffBytes {
    /// Only operation, offsets and lengths.
    #[default]
    Positions,
    /// Also borrow the old and new plaintext fragments for this call.
    Include,
}

/// A half-open byte extent. An insertion has zero length on the left, a deletion on the right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub offset: u64,
    pub length: u64,
}

/// A provisional, ordered edit. A large edit can span several events. Accept only after
/// diff_files succeeds. Plaintext is borrowed and never formatted by the library.
pub struct ByteChange<'a> {
    /// Added, Removed or Modified.
    pub kind: ChangeKind,
    pub left: ByteRange,
    pub right: ByteRange,
    /// True when bounded alignment had to advance without finding a common anchor.
    pub coarse: bool,
    /// Old and new data when requested. An empty slice denotes the empty side.
    pub bytes: Option<(&'a [u8], &'a [u8])>,
}

type Producer<'a> = dyn FnOnce(&mut dyn Write) -> Result<DiffSide> + Send + 'a;

/// A one-shot source for diff_files. Use DiffView::version, DiffView::named or DiffFile::external.
pub struct DiffFile<'a>(Box<Producer<'a>>);

fn copy_external(input: impl Read, expected: u64, out: &mut dyn Write) -> Result<()> {
    // Probe EOF even on a reported zero length. Keep a growing file from
    // turning the comparison into an unbounded read.
    let n = io::copy(&mut input.take(expected.saturating_add(1)), out)?;
    if n != expected {
        return Err(invalid("external file length changed during comparison"));
    }
    Ok(())
}

// Keep the same bounded EOF probe and replacement checks for file diffs
// and local restore checks, including files reported to have zero length.
fn read_external<T>(path: &Path, read: impl FnOnce(&std::fs::File, u64) -> Result<T>) -> Result<T> {
    let before = std::fs::symlink_metadata(path)?;
    if !before.is_file() || disk::linked(&before) {
        return Err(invalid("expected an ordinary file"));
    }
    let input = filesystem::source_file(path, &before)?;
    let result = read(&input, before.len())?;
    if !filesystem::same(&before, &input.metadata()?)?
        || !filesystem::same(&before, &std::fs::symlink_metadata(path)?)?
    {
        return Err(invalid("external file changed during comparison"));
    }
    Ok(result)
}

pub(super) fn fingerprint(path: &Path, buffer: &mut [u8]) -> Result<(Id, u64)> {
    read_external(path, |file, size| {
        let result = resume::fingerprint_buffered(&mut file.take(size.saturating_add(1)), buffer)?;
        if result.1 != size {
            return Err(invalid("external file length changed during comparison"));
        }
        Ok(result)
    })
}

impl<'a> DiffFile<'a> {
    /// Open an ordinary file once at comparison time. Check identity, length and metadata
    /// before and after the O(bytes) streaming read with bounded buffers. Use a stable file
    /// for a consistent point in time. Concurrent edits can escape metadata checks.
    pub fn external(path: &'a Path) -> Self {
        Self(Box::new(move |out| {
            read_external(path, |input, size| copy_external(input, size, out))?;
            Ok(DiffSide::default())
        }))
    }
}

impl<S: ReadStore> DiffView<'_, S> {
    /// Select a version without scanning its snapshot. O(1) setup. The comparison checks the
    /// owner's index or searches O(granted IDs) capabilities before streaming the content.
    pub fn version(&self, id: Id) -> DiffFile<'_> {
        DiffFile(Box::new(move |out| {
            let mut side = DiffSide::default();
            let info = match self {
                Self::Repository(repo) => {
                    let (info, report) = repo
                        .restore_with_report(id, out, None)
                        .map_err(|e| e.cause)?;
                    side.integrity(report);
                    info
                }
                Self::Granted(reader, grants) => {
                    side.restricted = true;
                    let mut failure = None;
                    let mut selected = None;
                    for &grant in *grants {
                        match reader.key_for(grant, id) {
                            Ok(cap) => {
                                selected = Some(cap);
                                break;
                            }
                            Err(e) => failure = Some(e),
                        }
                    }
                    let cap = selected
                        .ok_or_else(|| failure.unwrap_or_else(|| invalid("version unavailable")))?;
                    reader.restore_granted(id, &cap, out)?
                }
            };
            if info.entry.is_some_and(|e| e.kind == EntryKind::Directory) {
                return Err(invalid("expected a file or stream"));
            }
            Ok(side)
        }))
    }

    /// Resolve an exact path or stream name in the selected snapshot. O(N log(N+1)) name
    /// comparisons plus manifest lookups and O(N + name bytes) space. A missing or
    /// ambiguous name fails. Use version when the ID is already known.
    pub fn named(&self, snapshot: SnapshotId, name: &str) -> Result<DiffFile<'_>> {
        let (mut tree, mut selection) = self.one(snapshot, DiffMode::Fast)?;
        let item = tree
            .entries
            .remove(name)
            .ok_or_else(|| invalid("entry unavailable"))?;
        if item.entry.kind == EntryKind::Directory {
            return Err(invalid("expected a file or stream"));
        }
        let source = self.version(item.entry.version);
        Ok(DiffFile(Box::new(move |out| {
            let result = source.0(out)?;
            selection.incidents.extend(result.incidents);
            selection.recoveries.extend(result.recoveries);
            Ok(selection)
        })))
    }
}

// Backpressure limits plaintext in flight. A dropped receiver stops the corresponding
// restore, including on cancellation. Closing the pipe is never a successful EOF.
enum Message {
    Data(crypto::Plain),
    Finish(Result<DiffSide>),
}
struct Pipe(SyncSender<Message>);
impl Write for Pipe {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        if !data.is_empty() {
            self.0
                .send(Message::Data(Zeroizing::new(data.to_vec())))
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

struct Input {
    name: &'static str,
    rx: Receiver<Message>,
    chunk: crypto::Plain,
    pos: usize,
    finished: Option<DiffSide>,
}
impl Input {
    fn start<'s, 'env>(
        scope: &'s thread::Scope<'s, 'env>,
        source: DiffFile<'s>,
        name: &'static str,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(0);
        thread::Builder::new().spawn_scoped(scope, move || {
            let mut pipe = Pipe(tx);
            let result = source.0(&mut pipe);
            let _ = pipe.0.send(Message::Finish(result));
        })?;
        Ok(Self {
            name,
            rx,
            chunk: Zeroizing::default(),
            pos: 0,
            finished: None,
        })
    }
    fn finish(self) -> Result<DiffSide> {
        self.finished
            .ok_or_else(|| invalid("file comparison stopped before validation"))
    }
}
impl Read for Input {
    fn read(&mut self, dest: &mut [u8]) -> Result<usize> {
        if dest.is_empty() || self.finished.is_some() {
            return Ok(0);
        }
        if self.pos == self.chunk.len() {
            match self
                .rx
                .recv()
                .map_err(|_| invalid("file producer stopped"))?
            {
                Message::Data(data) => {
                    self.chunk = data;
                    self.pos = 0;
                }
                Message::Finish(result) => {
                    self.finished = Some(result.map_err(|e| {
                        io::Error::new(e.kind(), format!("{} input: {e}", self.name))
                    })?);
                    return Ok(0);
                }
            }
        }
        let n = dest.len().min(self.chunk.len() - self.pos);
        dest[..n].copy_from_slice(&self.chunk[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Compare two logical byte streams in one pass. A bounded local search gives O(n+m) time
/// and O(window) comparison space plus both decoders, recovery and caller storage.
/// Very large shifts can become wider replacements. Visit ordered provisional ranges on
/// the calling thread. Return an error to cancel. Discard every event on any final error.
/// Success checks both stored versions in full and reports recovery on each side.
pub fn diff_files(
    left: DiffFile<'_>,
    right: DiffFile<'_>,
    bytes: DiffBytes,
    visit: impl FnMut(ByteChange<'_>) -> Result<()>,
) -> Result<DiffReport> {
    thread::scope(|scope| {
        let mut a = Input::start(scope, left, "left")?;
        let mut b = Input::start(scope, right, "right")?;
        let changes = align::compare(&mut a, &mut b, bytes, visit)?;
        Ok(DiffReport {
            mode: DiffMode::Verify,
            left: a.finish()?,
            right: b.finish()?,
            changes,
        })
    })
}
