//! Restore authenticated bytes into a fresh namespace. Source handles are read-only.
//!
//! ## Recovery and replication
//!
//! For normal recovery, call `Repository::open` on the existing store. The following tools are optional for copying or reconstructing a repository. The completed copy is independently usable with the original owner key.
//!
//! | Need | Operation |
//! | --- | --- |
//! | Recover a pinned view into an empty destination | Call `recover_with_options(sources, target, owner, head, RecoveryMode::Snapshot)`. Inspect the returned repository and `RecoveryReport`. |
//! | Require every historical view | Choose `RecoveryMode::FullHistory`. The original `recover_to` remains strict and returns the repository alone. |
//! | Resume an interrupted recovery | Use `recover_resumable(sources, target, owner, head, mode, &mut state)` from the first attempt. Supply the same external state, destination, owner view key, pin and mode on retry. |
//! | Advance an existing backup | Use `copy_since` with its last acknowledged pin. Repeating a partially acknowledged transfer is safe. Verify the destination before acceptance. |
//!
//! Supply read-only sources from the same history. The destination must be separate from every source, with no overlapping directories or S3 prefixes. `RecoveryMode::default()` selects `Snapshot`. Both modes require the entire signed journal, the pinned indexes and all recorded packs. The report contains a fresh destination `receipt` and ascending inclusive ranges in `unavailable_views` for older views missing superseded search indexes.
//!
//! Give each resumable recovery its own private, exclusive `AnchorStore`. For example, pass a separate, existing directory to `FileAnchor::new`. Never supply the publisher's anchor. Retain the record through success. A partial target without its matching record and marker requires a fresh destination. The transfer returns a read-only handle. A completed copy can be reopened independently. Writing to divergent copies creates separate histories.
//!
//! Use `rebuild_indexes` on the active publisher to reconstruct derived checkpoints from intact journal deltas. `reimport` copies individual verified V5 versions and their application metadata into another V5 repository. It does not import the source snapshot catalog or permissions.
//!
//! Keep independent copies. A stream can return an authenticated prefix before a later error. Discard incomplete output. `restore_file` is an explicit plaintext export to a new destination. A crash can leave private staging data.
//!
//! ## Retention and compaction
//!
//! Use a second empty private directory or dedicated S3 prefix with enough capacity for a complete copy. Keep the original until the replacement has been independently reopened and tested. A failed operation can leave partial data in the new location. Only accept a completed report. The library never deletes the original or switches locations automatically.
//!
//! | Goal | API | What survives |
//! | --- | --- | --- |
//! | Regroup immediate parity and omit abandoned writes | `writer.compact(target)` | Entire signed history, snapshot and version IDs, grants, operation IDs and the original owner key. A new maintenance checkpoint and regrouped parity are published in the destination. |
//! | Keep selected backups under a fresh owner key | `repo.compact_snapshots(target, &owner, retention, parity)` | Selected trees and streams, ordering, contents, metadata and times. New repository identity and new IDs. Reissue grants explicitly. Standalone low-level versions, original journal and operation IDs stay only in the source. |
//!
//! ```rust,no_run
//! use newlin::{parity::*, recovery::*, *};
//! fn keep_last(repo: &Repository<Disk>, empty: Disk, fresh_key: &Owner)
//!     -> std::io::Result<CompactionReport> {
//!     let (copy, report) = repo.compact_snapshots(
//!         empty, fresh_key, Retention::Latest(30), Parity::RECOMMENDED,
//!     )?;
//!     assert!(report.integrity.healthy());
//!     println!("{} payload bytes", copy.usage()?.bytes);
//!     Ok(report)
//! }
//! ```
//!
//! Generate and save the fresh key before starting. `Retention::All` re-encrypts all user snapshots. `Only(vec![id1, id2])` selects specific ones. Empty, duplicate or unknown selections fail before initialization. The report maps old IDs to new ones. Input data is streamed and checked against each authenticated size and digest. During this offline rebuild, protection is computed once across the selected data before final verification.
//!
//! Stop writers during full compaction. Publishing independently to the old and new locations can fork history. If the original used an anchor, keep it with the original only. Use autonomous open on the new copy. Full compaction uses the highest of the snapshot requests, the saved policy, the active catalog rate and the minimum rate needed to explain each retained group's shard count. It keeps the saved setting for future backups. You can interrupt the copy through the `Phase::Repair` progress callback in `compact_with_progress`. It can change which failures are recoverable together. Compacting small repositories may increase their size. Compare `usage()` at rest on both locations. It includes unreachable objects but excludes directory allocation, provider versions and billing overhead. Reclaim physical space by retiring the old location under your own retention policy after acceptance.
pub use crate::compact::{CompactionReport, Retention};
pub use crate::salvage::{Extraction, Salvage, SalvageEntry, SalvageIssue};
use crate::{
    crypto::hash,
    index::{Roots, Table, Tree},
    record::array,
    repository::{commit_name, ensure, private_root, publish, required},
    *,
};

pub(crate) fn inventory(
    store: &impl ReadStore,
    mut page: Vec<u8>,
    mut visit: impl FnMut(Id, Id, usize) -> Result<()>,
) -> Result<()> {
    while !page.is_empty() {
        if page.len() < 104 || page.len() > 65536 + 72 || !(page.len() - 32).is_multiple_of(72) {
            return Err(invalid("invalid pack inventory"));
        }
        for entry in page[32..].chunks_exact(72) {
            let size = u64::from_be_bytes(array(&entry[64..])?);
            if size == 0 || size > MAX_OBJECT as u64 {
                return Err(invalid("invalid pack length"));
            }
            visit(array(&entry[..32])?, array(&entry[32..64])?, size as usize)?;
        }
        let prev = array(&page[..32])?;
        if prev == [0; 32] {
            break;
        }
        page = file::fetch(store, &prev)?;
    }
    Ok(())
}

impl<S: WriteStore> RepositoryWriter<S> {
    /// Rebuild all search checkpoints, including permissions and operation outcomes,
    /// without trusting the old checkpoints or altering historical objects.
    /// Replay signed changes and merge runs. O(publications + rows visited including merges)
    /// work. Keep the current root and bounded run cursors.
    pub fn rebuild_indexes(&mut self) -> Result<Snapshot> {
        self.ready()?;
        let mut indexes = Tree::all(&self.owner, Roots::default())?;
        let mut previous = [0; 32];
        for sequence in 1..=self.head.sequence {
            let raw = required(&self.store, &commit_name(sequence))?;
            let head = Snapshot::for_root(self.head.repository, sequence, &raw)?;
            let root = private_root(&self.owner, head, &raw)?;
            if root.previous != previous {
                return Err(invalid("discontinuous history"));
            }
            previous = head.digest;
            for (index, t) in indexes.iter_mut().zip(root.indexes.0) {
                for change in t.changes {
                    index.visit_pages(&self.store, change, &mut |_, _| Ok(()))?;
                    index.append_run(&self.store, change)?;
                }
            }
        }
        if previous != self.head.digest {
            return Err(invalid("wrong replay head"));
        }
        let mut roots = Roots::default();
        for (t, index) in roots.0.iter_mut().zip(indexes) {
            *t = index.root;
        }
        self.commit(roots.bytes())
    }
}
/// A missing source can be tolerated only for a superseded derived index.
/// Destination failures and malformed authenticated data are always fatal.
#[derive(Debug)]
struct Unavailable {
    object: String,
    causes: Vec<&'static str>,
}
impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no authenticated copy of {}", self.object)?;
        for (index, cause) in self.causes.iter().enumerate() {
            write!(f, ", source {} {cause}", index + 1)?;
        }
        Ok(())
    }
}
impl std::error::Error for Unavailable {}
struct Copying<'a, T> {
    sources: &'a [&'a dyn ReadStore],
    target: &'a T,
    rescue: &'a parity::Rescue<'a>,
}
impl<T: WriteStore> Copying<'_, T> {
    fn root(&self, owner: &ViewKey, pin: Snapshot) -> Result<(Vec<u8>, repository::Root)> {
        let name = commit_name(pin.sequence);
        let raw = match self.target.get(&name)? {
            Some(raw) => raw,
            None => self.find(&name, pin.digest)?,
        };
        let root = private_root(owner, pin, &raw)?;
        Ok((raw, root))
    }
    fn packs(&self, inventory_page: Vec<u8>) -> Result<()> {
        inventory(self, inventory_page, |id, digest, size| {
            if self.exact(&pack::name(&id), digest)?.len() != size {
                return Err(invalid("wrong pack size"));
            }
            Ok(())
        })
    }
    fn exact(&self, name: &str, digest: Id) -> Result<Vec<u8>> {
        if let Some(raw) = self.target.get(name)? {
            if hash(&raw, None)? != digest {
                return Err(invalid("conflicting destination"));
            }
            self.target.confirm_existing(name)?;
            return Ok(raw);
        }
        let bytes = self.find(name, digest)?;
        publish(self.target, name, &bytes)?;
        Ok(bytes)
    }
    fn find(&self, name: &str, digest: Id) -> Result<Vec<u8>> {
        let mut causes = Vec::new();
        let mut damage = Damage::Missing;
        for src in self.sources {
            // Never forward a provider's raw error, URL or credential details.
            causes.push(match src.get(name) {
                Ok(None) => "missing",
                Ok(Some(bytes)) if bytes.len() <= MAX_OBJECT && hash(&bytes, None)? == digest => {
                    if !causes.is_empty() {
                        self.rescue.replica(name, damage)?;
                    }
                    return Ok(bytes);
                }
                Ok(Some(_)) => {
                    damage = Damage::Corrupt;
                    "invalid content"
                }
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    damage = Damage::Unreadable;
                    "access denied"
                }
                Err(_) => {
                    damage = Damage::Unreadable;
                    "read failed"
                }
            });
        }
        if let Some(raw) = self.rescue.find(name, digest, damage)? {
            return Ok(raw);
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            Unavailable {
                object: name.to_owned(),
                causes,
            },
        ))
    }
}
impl<T: WriteStore> ReadStore for Copying<'_, T> {
    fn location(&self) -> Result<Id> {
        self.target.location()
    }
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        let hex = name
            .strip_prefix('o')
            .ok_or_else(|| invalid("expected metadata"))?;
        let digest = libsodium_rs::utils::hex2bin(hex).map_err(crypto::failure)?;
        Ok(Some(self.exact(name, array(&digest)?)?))
    }
}
/// How much historical index availability a recovery must preserve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecoveryMode {
    /// Preserve the pinned view and journal. Report inaccessible older views.
    #[default]
    Snapshot,
    /// Require every historical search checkpoint.
    FullHistory,
}
/// The destination receipt, reconstruction incidents, protection position and any unavailable views.
#[derive(Debug)]
pub struct RecoveryReport {
    pub receipt: VerificationReceipt,
    pub incidents: Vec<Incident>,
    pub protected_through: Option<Snapshot>,
    /// Ascending, inclusive sequence ranges missing a historical search index.
    pub unavailable_views: Vec<std::ops::RangeInclusive<u64>>,
}

/// Reconstruct the entire history in an empty namespace.
/// Authenticate sources against the supplied position, copy backwards and verify. O(bytes
/// visited) plus index and reconstruction work. Keep the protection map and verifier state.
pub fn recover_to<T: WriteStore>(
    sources: &[&dyn ReadStore],
    target: T,
    owner: ViewKey,
    head: Snapshot,
) -> Result<Repository<T>> {
    recover_with_options(sources, target, owner, head, RecoveryMode::FullHistory)
        .map(|(repo, _)| repo)
}

/// Always authenticate the exact externally supplied pin. Genesis is published last.
/// Walk backwards and report missing historical views allowed by the selected mode. O(bytes
/// visited) plus index and recovery work. Keep protection and verification tables and gap ranges.
pub fn recover_with_options<T: WriteStore>(
    sources: &[&dyn ReadStore],
    target: T,
    owner: ViewKey,
    head: Snapshot,
    mode: RecoveryMode,
) -> Result<(Repository<T>, RecoveryReport)> {
    recover(
        sources,
        target,
        owner,
        head,
        mode,
        Destination::Empty,
        &mut None,
    )
}

/// Start or resume a single recovery using a dedicated, exclusive external
/// record. Never supply the publisher's anchor. Keep the record until success.
/// Recheck existing objects against the pinned transfer. O(bytes revisited) plus remaining copy
/// and verification work. Keep protection and verification tables and one resume record.
pub fn recover_resumable<T: WriteStore>(
    sources: &[&dyn ReadStore],
    target: T,
    owner: ViewKey,
    head: Snapshot,
    mode: RecoveryMode,
    state: &mut dyn AnchorStore,
) -> Result<(Repository<T>, RecoveryReport)> {
    recover(
        sources,
        target,
        owner,
        head,
        mode,
        Destination::Resume(state),
        &mut None,
    )
}

/// Only a validated external recovery record can authorize resuming into an
/// incomplete namespace. The marker contains no authority or plaintext keys.
pub struct RecoveryPermit {
    location: Id,
    marker: String,
    digest: Id,
}
impl RecoveryPermit {
    fn load(
        state: &mut dyn AnchorStore,
        owner: &ViewKey,
        head: Snapshot,
        location: Id,
        mode: RecoveryMode,
        empty: bool,
    ) -> Result<Self> {
        const AAD: &[u8] = b"steady-recovery-v5";
        let key = owner.derive(b"RECVRY02")?;
        let policy = match mode {
            RecoveryMode::Snapshot => 0,
            RecoveryMode::FullHistory => 1,
        };
        let binding = record::encode(38, &[&head.to_bytes(), &location, &[policy]]);
        let ticket = match state.load()? {
            Some(data) => {
                if data.len() != binding.len() + 40 || *crypto::open(&key, AAD, &data)? != binding {
                    return Err(invalid("wrong recovery record"));
                }
                data
            }
            None if empty => {
                let bytes = crypto::seal(&key, AAD, &binding)?;
                state.save(&bytes)?;
                if state.load()?.as_deref() != Some(&bytes) {
                    return Err(invalid("recovery readback mismatch"));
                }
                bytes
            }
            None => return Err(invalid("unclaimed recovery destination")),
        };
        let digest = hash(&ticket, None)?;
        let marker = format!("r{}", libsodium_rs::utils::bin2hex(&hash(&digest, None)?));
        Ok(Self {
            location,
            marker,
            digest,
        })
    }
    /// Check the location and exclusive claim before enabling conditional writes.
    /// O(1) marker reads plus adapter identity work, at most one bounded object in memory.
    pub fn check(&self, target: &impl ReadStore) -> Result<()> {
        if target.location()? != self.location
            || target.get(&self.marker)?.as_deref() != Some(&self.digest)
        {
            return Err(invalid("missing recovery marker or changed destination"));
        }
        Ok(())
    }
}

enum Destination<'a> {
    Empty,
    Resume(&'a mut dyn AnchorStore),
    Regroup,
}
fn recover<T: WriteStore>(
    sources: &[&dyn ReadStore],
    mut target: T,
    owner: ViewKey,
    head: Snapshot,
    mode: RecoveryMode,
    destination: Destination<'_>,
    callback: &mut IntegrityCallback<'_>,
) -> Result<(Repository<T>, RecoveryReport)> {
    let regroup = matches!(destination, Destination::Regroup);
    let state = if let Destination::Resume(state) = destination {
        Some(state)
    } else {
        None
    };
    let location = target.location()?;
    if sources.is_empty() || owner.repository() != head.repository || head.sequence == 0 {
        return Err(invalid("invalid recovery identity"));
    }
    if sources.iter().any(|&source| {
        store::namespaces_overlap(source, &target) || source.location().ok() == Some(location)
    }) {
        return Err(invalid("source and destination overlap"));
    }
    let genesis = repository::probe(&target)?;
    let empty = genesis.is_none() && target.is_empty()?;
    if genesis.is_some_and(|id| id != head.repository)
        || (!empty && state.is_none())
        || target.get(&commit_name(head.next_sequence()?))?.is_some()
    {
        return Err(invalid("foreign or occupied recovery destination"));
    }
    let rescue = parity::Rescue::new(sources, &owner, head);
    let first = Copying {
        rescue: &rescue,
        sources,
        target: &target,
    }
    .root(&owner, head)?;
    if let Some(record) = state {
        let permit = RecoveryPermit::load(record, &owner, head, location, mode, empty)?;
        if empty {
            target.prepare()?;
            publish(&target, &permit.marker, &permit.digest)?;
        } else {
            permit.check(&target)?;
            target.prepare_resume(&permit)?;
            target.confirm_existing(&permit.marker)?;
        }
    } else {
        target.prepare()?;
    }
    let transfer = Copying {
        rescue: &rescue,
        sources,
        target: &target,
    };
    let indexes = Tree::all(&owner, Roots::default())?;
    let mut current = head;
    let mut unavailable: Vec<std::ops::RangeInclusive<u64>> = Vec::new();
    // Only the adjacent run directory is memoized. A root alone does not
    // prove the presence of its descendants after a partial copy.
    let mut known = std::collections::BTreeMap::new();
    let mut initial = Some(first);
    while current.sequence > 0 {
        let (raw, root) = match initial.take() {
            Some(first) => first,
            None => transfer.root(&owner, current)?,
        };
        transfer.packs(root.indexes.1)?;
        let mut available = true;
        let mut runs = std::collections::BTreeMap::new();
        for (i, t) in root.indexes.0.into_iter().enumerate() {
            let visit = |page| indexes[i].visit_pages(&transfer, page, &mut |_, _| Ok(()));
            // Deltas are part of the journal, including those superseded by a merge.
            for page in t.changes {
                if known.get(&(i, page)) != Some(&true) {
                    visit(page)?;
                }
                runs.insert((i, page), true);
            }
            for (height, page) in t.runs {
                let key = (i, page);
                let present = match runs.get(&key).or_else(|| known.get(&key)) {
                    Some(ok) => *ok,
                    None => match visit(page) {
                        Ok(()) => true,
                        Err(e)
                            if mode == RecoveryMode::Snapshot
                                && current != head
                                && height > 0
                                && e.get_ref().is_some_and(|inner| inner.is::<Unavailable>()) =>
                        {
                            false
                        }
                        Err(e) => return Err(e),
                    },
                };
                available &= present;
                runs.insert(key, present);
            }
        }
        known = runs;
        if !available {
            let seq = current.sequence;
            match unavailable.last_mut() {
                Some(span) if seq.checked_add(1) == Some(*span.start()) => {
                    *span = seq..=*span.end()
                }
                _ => unavailable.push(seq..=seq),
            }
        }
        if !root.delivery.is_empty() {
            ensure(&target, &access::mailbox(&root.delivery)?, &root.delivery)?;
        }
        ensure(&target, &commit_name(current.sequence), &raw)?;
        parity::progress(
            callback,
            Phase::Repair,
            head.sequence - current.sequence + 1,
        )?;
        current.sequence -= 1;
        current.digest = root.previous;
    }
    unavailable.reverse();
    let protected_through = if !regroup && unavailable.is_empty() {
        rescue.copy(&target, &owner, None)?
    } else {
        None
    };
    let incidents = rescue.incidents()?;
    let repo = Repository::open_at(target, owner, head)?;
    let receipt = repo.verify_with_progress(4096, |p| {
        if let Some(cb) = callback {
            cb(IntegrityEvent::Verification {
                phase: p.phase,
                publications: p.publications,
                versions: p.versions,
                logical_bytes: p.logical_bytes,
            })?;
        }
        Ok(())
    })?;
    if receipt.location() != location {
        return Err(invalid("recovery destination changed"));
    }
    Ok((
        repo,
        RecoveryReport {
            receipt,
            incidents,
            protected_through,
            unavailable_views: unavailable,
        },
    ))
}

impl<S: ReadStore> Repository<S> {
    /// Reconstruct and verify the full history in a fresh store. Never mutate the source.
    /// Walk backwards and copy authenticated objects, then verify. O(bytes visited) plus index
    /// and repair work. Keep the protection map, incidents and verifier state.
    pub fn repair<T: WriteStore>(&self, target: T) -> Result<(Repository<T>, RecoveryReport)> {
        self.repair_with_progress(target, None)
    }
    /// Rebuild into a separate empty store and verify before returning. O(bytes visited) plus
    /// index and repair work. Keep the protection map and report. Cancellation can leave a
    /// partial destination.
    pub fn repair_with_progress<T: WriteStore>(
        &self,
        target: T,
        mut callback: IntegrityCallback<'_>,
    ) -> Result<(Repository<T>, RecoveryReport)> {
        self.distinct_target(&target)?;
        recover(
            &[&self.store],
            target,
            ViewKey::from_secret(self.head.repository, self.owner.secret())?,
            self.head,
            RecoveryMode::FullHistory,
            Destination::Empty,
            &mut callback,
        )
    }
    pub(crate) fn copy_before_regroup<T: WriteStore>(
        &self,
        target: T,
        callback: &mut IntegrityCallback<'_>,
    ) -> Result<(Repository<T>, RecoveryReport)> {
        recover(
            &[&self.store],
            target,
            ViewKey::from_secret(self.head.repository, self.owner.secret())?,
            self.head,
            RecoveryMode::FullHistory,
            Destination::Regroup,
            callback,
        )
    }
    /// Push only signed successors to an existing copy. The caller retains
    /// the last acknowledged pin. Replaying a lost response is safe. This
    /// returns a copied pin, never a full verification receipt.
    /// Walk successor roots and transfer dependencies. O(bytes visited) plus protection lookup
    /// and transfer. Keep adjacent index directories and the protection map.
    pub fn copy_since<T: WriteStore>(&self, target: &mut T, after: Snapshot) -> Result<Snapshot> {
        self.copy_since_with_protection(target, after).map(|p| p.0)
    }
    /// Returns both the copied journal pin and the confirmed parity coverage.
    /// Check the common pin and copy signed successors. O(bytes visited) plus protection work,
    /// with adjacent directories and a protection map in memory. Verify the copy separately.
    pub fn copy_since_with_protection<T: WriteStore>(
        &self,
        target: &mut T,
        after: Snapshot,
    ) -> Result<(Snapshot, Option<Snapshot>)> {
        self.distinct_target(target)?;
        if after.repository != self.head.repository
            || after.sequence == 0
            || after.sequence > self.head.sequence
            || repository::probe(target)? != Some(after.repository)
        {
            return Err(invalid("invalid replica or starting pin"));
        }
        let raw = required(target, &commit_name(after.sequence))?;
        let mut old = private_root(&self.owner, after, &raw)?.indexes.0;
        if self.publication_at(after.sequence)?.map(|(pin, _)| pin) != Some(after) {
            return Err(invalid("unrelated replica history"));
        }
        if after == self.head
            && let Some(pin) =
                parity::Rescue::unchanged(&self.store, target, &self.owner, self.head)?
        {
            return Ok((after, Some(pin)));
        }
        let sources: [&dyn ReadStore; 1] = [&self.store];
        let rescue = parity::Rescue::new(&sources, &self.owner, self.head);
        if !rescue.incidents()?.is_empty() {
            return Err(invalid("source protection unavailable"));
        }
        if after == self.head && !rescue.has_catalog() {
            return Ok((after, None));
        }
        target.prepare()?;
        let transfer = Copying {
            rescue: &rescue,
            sources: &sources,
            target,
        };
        let mut current = after;
        for sequence in after.sequence + 1..=self.head.sequence {
            let name = commit_name(sequence);
            let raw = required(&self.store, &name)?;
            let next = Snapshot::for_root(after.repository, sequence, &raw)?;
            let root = private_root(&self.owner, next, &raw)?;
            if root.previous != current.digest
                || (sequence == self.head.sequence && next != self.head)
            {
                return Err(invalid("source changed during copy"));
            }
            transfer.packs(root.indexes.1)?;
            for (i, t) in root.indexes.0.iter().enumerate() {
                let tree = Tree::with_root(&self.owner, i, Table::default())?;
                for page in t.changes.iter().copied().chain(
                    t.runs
                        .iter()
                        .filter(|r| !old[i].runs.contains(r) && !t.changes.contains(&r.1))
                        .map(|r| r.1),
                ) {
                    tree.visit_pages(&transfer, page, &mut |_, _| Ok(()))?;
                }
            }
            ensure(target, &name, &raw)?;
            if !root.delivery.is_empty() {
                ensure(target, &access::mailbox(&root.delivery)?, &root.delivery)?;
            }
            current = next;
            old = root.indexes.0;
        }
        Ok((current, rescue.copy(target, &self.owner, Some(after))?))
    }
}
