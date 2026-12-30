//! Match each catalog rank to exactly one authenticated manifest. Sorting
//! by (sequence, version) removes the random version lookup per catalog row.
use super::*;

pub(crate) struct CatalogProof(AuditSort);
struct Group {
    info: SnapshotInfo,
    names: sort::Sorter,
    count: u64,
    pending: Option<(Id, u64)>,
}
impl Group {
    fn finish(self) -> Result<()> {
        if self.pending.is_some() || self.count != self.info.entries {
            return Err(invalid("incomplete snapshot catalog"));
        }
        sort::ordered(
            self.names,
            true,
            self.info.id,
            false,
            |_| Err(io::Error::other("temporary audit sort unavailable")),
            |_| Ok(true),
        )?;
        Ok(())
    }
}
impl CatalogProof {
    pub(crate) fn read(
        store: &impl ReadStore,
        tree: &Tree,
        head: u64,
        mut progress: impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut rows = AuditSort::new(store.local_root());
        let (mut current, mut rank) = (0, 0u64);
        tree.scan(store, None, |key, value| {
            let seq = u64::from_be_bytes(array(&key[..8])?);
            if key == [0; 32] {
                catalog::policy(value, head)?;
            } else if seq == 0 {
                let info = SnapshotInfo::parse(key, value, head)?;
                rows.push([info.id.sequence().to_be_bytes().as_slice(), &[0], value].concat())?;
            } else {
                if seq != current {
                    current = seq;
                    rank = 0
                }
                rank = rank
                    .checked_add(1)
                    .ok_or_else(|| invalid("too many catalog rows"))?;
                if key != catalog::row(seq, rank) || value.len() != 32 {
                    return Err(invalid("catalog rank gap"));
                }
                rows.push([&key[..8], &[1], value, &[0], &rank.to_be_bytes()].concat())?;
            }
            progress()?;
            Ok(true)
        })?;
        Ok(Self(rows))
    }
    pub(crate) fn manifest(&mut self, entry: &SnapshotEntry) -> Result<()> {
        self.0.push(
            [
                &entry.snapshot.0[..8],
                &[1],
                &entry.version,
                &[1],
                &entry.snapshot.0,
                &encode_entry(0, entry)?,
            ]
            .concat(),
        )
    }
    pub(crate) fn finish(self, root: Option<&Path>, head: u64) -> Result<u64> {
        let mut count = 0;
        let mut group: Option<Group> = None;
        self.0.finish(|row| {
            let seq = u64::from_be_bytes(array(&row[..8])?);
            if row[8] == 0 {
                if let Some(g) = group.take() {
                    g.finish()?;
                }
                let info = SnapshotInfo::parse(catalog::row(0, seq), &row[9..], head)?;
                group = Some(Group {
                    info,
                    names: sort::Sorter::new(BrowseOptions::default(), root),
                    count: 0,
                    pending: None,
                });
                count += 1;
            } else {
                let g = group
                    .as_mut()
                    .filter(|g| g.info.id.sequence() == seq)
                    .ok_or_else(|| invalid("missing snapshot header"))?;
                let version = array(&row[9..41])?;
                if row[41] == 0 {
                    if g.pending
                        .replace((version, u64::from_be_bytes(array(&row[42..])?)))
                        .is_some()
                    {
                        return Err(invalid("duplicate or unresolved catalog version"));
                    }
                } else {
                    let (_, rank) = g
                        .pending
                        .take()
                        .filter(|(id, _)| *id == version)
                        .ok_or_else(|| invalid("unlisted version"))?;
                    let entry = decode_entry(SnapshotId(array(&row[42..74])?), &row[74..])?.entry;
                    membership(g.info, &entry)?;
                    g.names.add(rank, &entry)?;
                    g.count += 1;
                }
            }
            Ok(())
        })?;
        if let Some(g) = group {
            g.finish()?;
        }
        Ok(count)
    }
}
