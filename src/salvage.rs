//! An inventory has no publication authority and is never a trusted checkpoint.
//! Each result is bound to an independently authenticated manifest capability.
use crate::{
    crypto::Plain,
    index::{CATALOG, Tree, VERSIONS},
    repository::{commit_name, signed_root},
    *,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

/// A listed version is a candidate. Only a successful extraction checks all bytes.
pub struct SalvageEntry {
    pub version: Id,
    /// Signed publication attesting the index or recipient delivery.
    pub source: Snapshot,
    pub grant: Option<u64>,
    /// Original, one-based catalog ordinal if this publication independently
    /// attests the snapshot header and matching entry. Never inferred from order.
    pub ordinal: Option<u64>,
    /// Authenticated metadata, if the manifest could be read. Its name alone
    /// does not establish a unique path or complete snapshot membership.
    pub manifest: Option<FileInfo>,
}

/// A gap, conflict or read problem observed during inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SalvageIssue {
    Listing(io::ErrorKind),
    Publication(u64, io::ErrorKind),
    Disconnected(u64),
    Index(u64, io::ErrorKind),
    Manifest(Id, io::ErrorKind),
    Catalog(u64, io::ErrorKind),
    RecoveredPublication(u64),
    Grant(u64, io::ErrorKind),
    MissingGrants { first: u64, last: u64 },
    ConflictingVersion(Id),
}

/// No partial file is installed under its final name.
pub struct Extraction {
    pub version: Id,
    pub result: Result<PathBuf>,
    pub recoveries: Vec<RecoverySource>,
}

struct Candidate {
    entry: SalvageEntry,
    cap: Plain,
    membership: Option<(SnapshotInfo, u64)>,
}
#[derive(Default)]
struct Inventory {
    entries: BTreeMap<Id, Candidate>,
    conflicts: BTreeSet<Id>,
    issues: Vec<SalvageIssue>,
    recoveries: Vec<RecoverySource>,
}
impl Inventory {
    // Look only at the original catalog changes in this publication. A gap
    // elsewhere must not make a surviving entry disappear or change its rank.
    fn membership(&mut self, view: &impl ReadStore, tree: &Tree, pin: Snapshot, changes: &[Id]) {
        let n = pin.sequence;
        let mut header = None;
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        for &id in changes {
            tree.salvage(view, id, &mut seen, |item| {
                let result = item.and_then(|(key, value)| {
                    if key == catalog::row(0, n) {
                        header = Some(SnapshotInfo::parse(key, &value, n)?);
                    } else if key[..8] == n.to_be_bytes() {
                        let ordinal = u64::from_be_bytes(record::array(&key[8..16])?);
                        if ordinal == 0 || key != catalog::row(n, ordinal) {
                            return Err(invalid("invalid catalog position"));
                        }
                        rows.push((record::array::<32>(&value)?, ordinal));
                    }
                    Ok(())
                });
                if let Err(e) = result {
                    self.issues.push(SalvageIssue::Catalog(n, e.kind()));
                }
            });
        }
        if let Some(info) = header {
            for (id, ordinal) in rows {
                if ordinal <= info.entries
                    && let Some(candidate) = self.entries.get_mut(&id)
                    && candidate.entry.source == pin
                {
                    candidate.membership = Some((info, ordinal));
                }
            }
        }
    }
    fn add(&mut self, source: Snapshot, grant: Option<u64>, version: Id, cap: Plain) {
        if pack::version(&cap).ok() != Some(version) {
            self.issues.push(SalvageIssue::Index(
                source.sequence,
                io::ErrorKind::InvalidData,
            ));
            return;
        }
        if self.conflicts.contains(&version) {
            return;
        }
        if let Some(old) = self.entries.get(&version) {
            if old.cap != cap {
                self.entries.remove(&version);
                self.conflicts.insert(version);
                self.issues.push(SalvageIssue::ConflictingVersion(version));
            }
            return;
        }
        self.entries.insert(
            version,
            Candidate {
                entry: SalvageEntry {
                    version,
                    source,
                    grant,
                    manifest: None,
                    ordinal: None,
                },
                cap,
                membership: None,
            },
        );
    }
}

/// A read-only recovery handle. Drop it to forget the private capabilities.
/// The inventory can have gaps even when all listed files verify.
pub struct Salvage<S> {
    pub(crate) store: S,
    pub(crate) plan_key: crypto::Key,
    owner: Option<ViewKey>,
    last: u64,
    inventory: Inventory,
}

fn signed_position(store: &impl ReadStore, repo: Id, n: u64) -> Result<bool> {
    let Some(raw) = store.get(&commit_name(n))? else {
        return Ok(false);
    };
    let pin = Snapshot::for_root(repo, n, &raw)?;
    Ok(signed_root(pin, &raw).is_ok())
}

impl<S: ReadStore> Salvage<S> {
    /// A password needs a surviving signed unlock envelope. A raw key also
    /// identifies the repository independently of the genesis copies.
    /// Inventory authenticated versions without writing files. For n visited rows, O(n log(n+1))
    /// map work plus discovery and recovery. Keep candidate metadata, page IDs and diagnostics.
    pub fn open(store: S, credentials: Credentials<'_>) -> Result<Self> {
        let authority = match credentials {
            Credentials::Key(k) => Owner::from_secret(k)?,
            Credentials::Password(_) => {
                let first = parity::genesis_bytes(&store)?;
                let (head, record) = repository::genesis(&first)?;
                credentials.unlock(head.repository, record)?
            }
        };
        Self::from_view(store, authority.view_key()?)
    }

    /// Check signed positions independently across gaps. For n visited rows, O(n log(n+1)) map
    /// work plus discovery, manifests and recovery. Keep candidate metadata, page IDs and
    /// diagnostics.
    pub fn from_view(store: S, owner: ViewKey) -> Result<Self> {
        let mut inventory = Inventory::default();
        let mut last = 0;
        // Never iterate to a large position solely because of an untrusted name.
        let hints = store
            .salvage_candidates(&mut |kind| inventory.issues.push(SalvageIssue::Listing(kind)))?;
        for n in hints {
            if n == 0 {
                continue;
            }
            let journal = signed_position(&store, owner.repository(), n);
            if matches!(journal, Ok(true)) {
                last = n;
                break;
            }
            let parity = parity::signed_hint(&store, &owner, n);
            if matches!(parity, Ok(true)) {
                last = n;
                break;
            }
            let kind = journal
                .err()
                .or_else(|| parity.err())
                .map_or(io::ErrorKind::InvalidData, |e| e.kind());
            inventory.issues.push(SalvageIssue::Publication(n, kind));
        }
        if last == 0
            && let Ok(raw) = parity::genesis_bytes(&store)
            && repository::genesis(&raw)?.0.repository == owner.repository()
        {
            last = 1;
        }
        if last == 0 {
            return Err(invalid("no authenticated publication for this key"));
        }
        let tree = Tree::with_root(&owner, VERSIONS, Default::default())?;
        let catalog = Tree::with_root(&owner, CATALOG, Default::default())?;
        let mut seen = BTreeSet::new();
        let mut previous = None;
        let mut opened = false;
        for n in 1..=last {
            let mut incidents = Vec::new();
            let (pin, root) = match parity::open_root(&store, &owner, n, last, None, &mut incidents)
            {
                Ok(root) => root,
                Err(e) => {
                    inventory
                        .issues
                        .push(SalvageIssue::Publication(n, e.kind()));
                    previous = None;
                    continue;
                }
            };
            opened = true;
            if !incidents.is_empty() {
                inventory.issues.push(SalvageIssue::RecoveredPublication(n));
            }
            if n > 1 && previous != Some(root.previous) {
                inventory.issues.push(SalvageIssue::Disconnected(n));
            }
            previous = Some(pin.digest);
            let versions = &root.indexes.0[VERSIONS];
            let mut sources = Vec::new();
            parity::salvage_read(&store, &owner, pin, last, &mut sources, |view| {
                for &id in versions
                    .changes
                    .iter()
                    .chain(versions.runs.iter().map(|(_, id)| id))
                {
                    tree.salvage(view, id, &mut seen, |item| match item {
                        Ok((id, cap)) => inventory.add(pin, None, id, cap),
                        Err(e) => inventory.issues.push(SalvageIssue::Index(n, e.kind())),
                    });
                }
                inventory.membership(view, &catalog, pin, &root.indexes.0[CATALOG].changes);
                Ok(())
            })?;
            inventory.recoveries.extend(sources);
        }
        if !opened {
            return Err(invalid("no readable publication for this key"));
        }
        Self::finish(
            store,
            owner.derive(b"DRYSAL01")?,
            Some(owner),
            last,
            inventory,
        )
    }

    /// Probe only this recipient's mailbox. There is at most one delivery
    /// per publication, and a missing ordinal does not end discovery.
    /// Scan signed hints then probe O(publications) ordinals plus ordered capability insertion
    /// and manifest reads. Retain candidates and issues. No owner catalog is exposed.
    pub fn restricted(store: S, key: ReaderKey) -> Result<Self> {
        let mut issues = Vec::new();
        let hints =
            store.salvage_candidates(&mut |kind| issues.push(SalvageIssue::Listing(kind)))?;
        for n in hints.filter(|&n| n != 0) {
            match signed_position(&store, key.repo, n) {
                Ok(true) => {
                    let mut salvage = Self::restricted_through(store, key, n)?;
                    salvage.inventory.issues.extend(issues);
                    return Ok(salvage);
                }
                Ok(false) => issues.push(SalvageIssue::Publication(n, io::ErrorKind::InvalidData)),
                Err(e) => issues.push(SalvageIssue::Publication(n, e.kind())),
            }
        }
        Err(invalid("no signed publication for recipient"))
    }
    /// For adapters granting access to exact keys without listing permissions.
    /// Probe O(last) ordinals, skipping holes and checking signed deliveries. Add ordered
    /// insertion and manifest checks. Retain only scoped candidates and diagnostics.
    pub fn restricted_through(store: S, key: ReaderKey, last: u64) -> Result<Self> {
        let reader = Reader::for_salvage(store, key)?;
        let mut inventory = Inventory::default();
        let mut prior = 0;
        for ordinal in 1..=last {
            match reader.signed_envelope(ordinal) {
                Ok(Some((caps, pin))) => {
                    if ordinal > prior + 1 {
                        inventory.issues.push(SalvageIssue::MissingGrants {
                            first: prior + 1,
                            last: ordinal - 1,
                        });
                    }
                    prior = ordinal;
                    for cap in caps.chunks_exact(pack::WIDTH) {
                        inventory.add(
                            pin,
                            Some(ordinal),
                            pack::version(cap)?,
                            Zeroizing::new(cap.to_vec()),
                        );
                    }
                }
                Ok(None) => {}
                Err(e) => inventory
                    .issues
                    .push(SalvageIssue::Grant(ordinal, e.kind())),
            }
        }
        Self::finish(
            reader.store,
            crypto::Secret::new(reader.key.secret())?.derive(b"DRYSAL02")?,
            None,
            last,
            inventory,
        )
    }

    fn finish(
        store: S,
        plan_key: crypto::Key,
        owner: Option<ViewKey>,
        last: u64,
        mut inventory: Inventory,
    ) -> Result<Self> {
        for candidate in inventory.entries.values_mut() {
            let entry = &mut candidate.entry;
            let source = entry.source;
            let manifest = if let Some(key) = &owner {
                parity::salvage_read(
                    &store,
                    key,
                    source,
                    last,
                    &mut inventory.recoveries,
                    |view| {
                        file::Manifest::load(
                            view,
                            &source.repository,
                            entry.version,
                            &candidate.cap,
                            None,
                        )
                    },
                )
            } else {
                file::Manifest::load(
                    &store,
                    &source.repository,
                    entry.version,
                    &candidate.cap,
                    None,
                )
            };
            match manifest {
                Ok(manifest) => {
                    if let Some((snapshot, ordinal)) = candidate.membership
                        && let Some(item) = &manifest.info.entry
                        && item.snapshot == snapshot.id
                        && (item.kind == EntryKind::Stream)
                            == (snapshot.kind == SnapshotKind::Streams)
                    {
                        entry.ordinal = Some(ordinal);
                    }
                    entry.manifest = Some(manifest.info);
                }
                Err(e) => inventory
                    .issues
                    .push(SalvageIssue::Manifest(entry.version, e.kind())),
            }
        }
        Ok(Self {
            plan_key,
            store,
            owner,
            last,
            inventory,
        })
    }
    /// Iterate candidate metadata by version ID. Payloads still need verification. O(n) traversal
    /// of n entries with a borrowed ordered-map cursor.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &SalvageEntry> {
        self.inventory.entries.values().map(|c| &c.entry)
    }
    /// Borrow recorded failures and gaps in O(1). An empty slice cannot prove a complete listing.
    pub fn issues(&self) -> &[SalvageIssue] {
        &self.inventory.issues
    }
    /// Borrow the inventory’s reconstruction sources in O(1). Extraction reports its own repairs.
    pub fn recoveries(&self) -> &[RecoverySource] {
        &self.inventory.recoveries
    }

    /// Export every candidate into a new private directory using exact version IDs.
    /// Skip known directory entries. For n selected files, O(n log(n+1)) selection work plus full
    /// restores. Keep IDs and outcomes, staging one file at a time.
    pub fn extract_all(&self, destination: impl AsRef<Path>) -> Result<Vec<Extraction>> {
        self.extract(
            &self
                .entries()
                .filter(|e| {
                    !e.manifest
                        .as_ref()
                        .and_then(|f| f.entry.as_ref())
                        .is_some_and(|item| item.kind == EntryKind::Directory)
                })
                .map(|e| e.version)
                .collect::<Vec<_>>(),
            destination,
        )
    }
    /// Export a selection. Check each outcome even when the batch returns Ok.
    /// Reject unknown or duplicate IDs before writing. For n selections from v versions, O(n
    /// log(v+1)) checks plus restores. Retain n outcomes and stage one file at a time. Only
    /// verified files are installed.
    pub fn extract(
        &self,
        selected: &[Id],
        destination: impl AsRef<Path>,
    ) -> Result<Vec<Extraction>> {
        let mut distinct = BTreeSet::new();
        if selected.is_empty()
            || selected
                .iter()
                .any(|id| !self.inventory.entries.contains_key(id) || !distinct.insert(*id))
        {
            return Err(invalid("empty, duplicate or unavailable selection"));
        }
        let dest = std::path::absolute(destination)?;
        let parent = dest
            .parent()
            .ok_or_else(|| invalid("missing output parent"))?
            .canonicalize()?;
        if self
            .store
            .local_root()
            .is_some_and(|root| parent.starts_with(root))
        {
            return Err(invalid("cannot extract into the repository"));
        }
        let root = parent.join(
            dest.file_name()
                .ok_or_else(|| invalid("missing output name"))?,
        );
        filesystem::make_dir(&root)?;
        let mut outcomes = Vec::new();
        for &version in selected {
            let candidate = &self.inventory.entries[&version];
            let pin = candidate.entry.source;
            let path = root.join(libsodium_rs::utils::bin2hex(&version));
            let mut recoveries = Vec::new();
            let result = disk::atomic(&path, |output| {
                let info = if let Some(owner) = &self.owner {
                    parity::salvage_read(
                        &self.store,
                        owner,
                        pin,
                        self.last,
                        &mut recoveries,
                        |view| {
                            file::restore(
                                view,
                                &pin.repository,
                                version,
                                &candidate.cap,
                                &mut *output,
                                Parallelism::default(),
                                |_, _| Ok(()),
                            )
                        },
                    )?
                } else {
                    file::restore(
                        &self.store,
                        &pin.repository,
                        version,
                        &candidate.cap,
                        &mut *output,
                        Parallelism::default(),
                        |_, _| Ok(()),
                    )?
                };
                if info
                    .entry
                    .as_ref()
                    .is_some_and(|e| e.kind == EntryKind::Directory)
                {
                    return Err(invalid("directory metadata is not a file"));
                }
                Ok(())
            })
            .map(|_| path);
            outcomes.push(Extraction {
                version,
                result,
                recoveries,
            });
        }
        Ok(outcomes)
    }
}

impl<S: ReadStore> Salvage<S> {
    pub(crate) fn selected(&self, id: &Id) -> Result<&SalvageEntry> {
        self.inventory
            .entries
            .get(id)
            .map(|c| &c.entry)
            .ok_or_else(|| invalid("unknown salvage candidate"))
    }
    pub(crate) fn inspect_candidate(
        &self,
        store: &impl ReadStore,
        id: Id,
        full: bool,
        recoveries: &mut Vec<RecoverySource>,
    ) -> Result<FileInfo> {
        let c = self
            .inventory
            .entries
            .get(&id)
            .ok_or_else(|| invalid("unknown salvage candidate"))?;
        let pin = c.entry.source;
        fn load(
            store: &impl ReadStore,
            pin: Snapshot,
            c: &Candidate,
            full: bool,
        ) -> Result<FileInfo> {
            let m = file::Manifest::load(store, &pin.repository, c.entry.version, &c.cap, None)?;
            if full {
                file::restore_manifest(
                    store,
                    &pin.repository,
                    m,
                    io::sink(),
                    Parallelism::default(),
                    |_, _| Ok(()),
                )
            } else {
                Ok(m.info)
            }
        }
        match &self.owner {
            Some(owner) => parity::salvage_read(store, owner, pin, self.last, recoveries, |view| {
                load(view, pin, c, full)
            }),
            None => load(store, pin, c, full),
        }
    }
}
