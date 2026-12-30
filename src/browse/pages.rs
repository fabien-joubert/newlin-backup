//! An optional, independently signed B+ tree. The signature covers the
//! ciphertext of the root. Each parent commits to every child's encrypted range.
//! Authority to decrypt a page never implies authority to attest completeness.
use super::*;
use crypto::{Key, Plain, hash, open, seal};
use libsodium_rs::utils::bin2hex;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

const PAGE: usize = 64 * 1024;
const GROUP: usize = 4 << 20;
const HEIGHT: usize = 24;
const SLOTS: u8 = 32;

#[derive(Clone, PartialEq, Eq)]
struct Link {
    object: Id,
    offset: u32,
    len: u32,
    digest: Id,
}
impl Link {
    fn bytes(&self) -> Vec<u8> {
        encode(
            1002,
            &[
                &self.object,
                &self.offset.to_be_bytes(),
                &self.len.to_be_bytes(),
                &self.digest,
            ],
        )
    }
    fn parse(raw: &[u8]) -> Result<Self> {
        let [object, offset, len, digest] = decode(raw, 1002)?;
        let offset = u32::from_be_bytes(array(offset)?);
        let len = u32::from_be_bytes(array(len)?);
        if !(40..=(PAGE + 40) as u32).contains(&len) || offset as u64 + len as u64 > GROUP as u64 {
            return Err(invalid("invalid navigation range"));
        }
        Ok(Self {
            object: array(object)?,
            offset,
            len,
            digest: array(digest)?,
        })
    }
    fn name(&self) -> String {
        format!("j{}", bin2hex(&self.object))
    }
}
pub(super) struct Binding {
    id: SnapshotId,
    publication: Snapshot,
    count: u64,
    key: Key,
    location: Key,
    aad: Vec<u8>,
}
impl Binding {
    pub(super) fn new(view: &ViewKey, info: SnapshotInfo, publication: Snapshot) -> Result<Self> {
        let aad = encode(
            1003,
            &[
                &publication.to_bytes(),
                &info.id.0,
                &info.entries.to_be_bytes(),
                &[info.kind as u8],
            ],
        );
        Ok(Self {
            id: info.id,
            publication,
            count: info.entries,
            key: view.derive(b"PATHIDX1")?,
            location: view.derive(b"PATHLOC1")?,
            aad,
        })
    }
    fn slot(&self, n: u8) -> Result<String> {
        Ok(format!(
            "i{}",
            bin2hex(&hash(
                &encode(1004, &[&self.aad, &[n]]),
                Some(&self.location[..])
            )?)
        ))
    }
    fn verify(&self, raw: &[u8], slot: u8) -> Result<Root> {
        let [body, sig] = decode(raw, 2)?;
        crypto::verify(&self.publication.repository, body, sig)?;
        let [binding, index, cipher] = decode(body, 1005)?;
        if binding != self.slot(slot)?.as_bytes() || index != [slot] {
            return Err(invalid("unrelated navigation root"));
        }
        let plain = open(&self.key, &self.aad, cipher)?;
        let [level, link] = decode(&plain, 1006)?;
        let [level] = array(level)?;
        if level as usize >= HEIGHT || link.is_empty() != (self.count == 0) {
            return Err(invalid("wrong navigation height or count"));
        }
        Ok(Root {
            level,
            link: if link.is_empty() {
                None
            } else {
                Some(Link::parse(link)?)
            },
        })
    }
    // A replacement occupies the next unused immutable slot. A withheld
    // suffix may reduce availability; all accepted generations bind the same view.
    fn discover(&self, store: &impl ReadStore) -> Result<(Option<Root>, u8)> {
        let mut latest = None;
        for slot in 0..SLOTS {
            let Some(raw) = store.get(&self.slot(slot)?)? else {
                return Ok((latest, slot));
            };
            if let Ok(root) = self.verify(&raw, slot) {
                latest = Some(root);
            }
        }
        Ok((latest, SLOTS))
    }
    pub(super) fn load(self, store: &impl ReadStore, cache_bytes: usize) -> Result<Option<Index>> {
        let (root, slot) = self.discover(store)?;
        if root.is_none() && slot > 0 {
            return Err(invalid("no authenticated navigation root"));
        }
        Ok(root.map(|root| Index {
            binding: self,
            root,
            cache: Mutex::default(),
            capacity: (cache_bytes / PAGE).min(4),
        }))
    }
}
#[derive(Clone)]
struct Root {
    level: u8,
    link: Option<Link>,
}
pub(super) struct Index {
    binding: Binding,
    root: Root,
    // A small number of pages helps seek, parent lookup and repeated pagination.
    // No application code or storage requests run under this lock.
    cache: Mutex<VecDeque<(Link, Arc<Plain>)>>,
    capacity: usize,
}

fn records(mut raw: &[u8]) -> impl Iterator<Item = Result<&[u8]>> {
    std::iter::from_fn(move || {
        if raw.is_empty() {
            return None;
        }
        let result = (|| {
            let (len, rest) = raw
                .split_at_checked(2)
                .ok_or_else(|| invalid("short navigation record"))?;
            let n = u16::from_be_bytes(array(len)?) as usize;
            let (item, next) = rest
                .split_at_checked(n)
                .ok_or_else(|| invalid("truncated navigation record"))?;
            raw = next;
            Ok(item)
        })();
        if result.is_err() {
            raw = &[]
        }
        Some(result)
    })
}
struct Search<'a, S, F> {
    index: &'a Index,
    store: &'a S,
    lower: &'a [u8],
    upper: Option<&'a [u8]>,
    visit: F,
    count: u64,
}
impl<S: ReadStore, F: FnMut(Row) -> Result<bool>> Search<'_, S, F> {
    fn walk(
        &mut self,
        link: &Link,
        level: u8,
        low: Option<&[u8]>,
        high: Option<&[u8]>,
    ) -> Result<bool> {
        let page = self.index.read(self.store, link)?;
        let ([stored], body) = {
            let [tag, body] = decode(&page, 1007)?;
            (array(tag)?, body)
        };
        if stored != level || body.is_empty() {
            return Err(invalid("bad navigation page"));
        }
        let mut previous = low.map(<[u8]>::to_vec);
        for item in records(body) {
            let item = item?;
            let (key, row, child) = if level == 0 {
                let row = decode_entry(self.index.binding.id, item)?;
                if row.rank == 0 || row.rank > self.index.binding.count {
                    return Err(invalid("invalid navigation ordinal"));
                }
                (entry_key(&row.entry), Some(row), None)
            } else {
                let [key, child] = decode(item, 1008)?;
                (key.to_vec(), None, Some(Link::parse(child)?))
            };
            let k = key.as_slice();
            if previous.as_deref().is_some_and(|p| p >= k) || high.is_some_and(|h| k > h) {
                return Err(invalid("unordered navigation keys"));
            }
            if self
                .upper
                .is_some_and(|u| previous.as_deref().is_some_and(|p| p >= u))
            {
                return Ok(true);
            }
            if k >= self.lower {
                if let Some(row) = row {
                    if self.upper.is_some_and(|u| k > u) {
                        return Ok(true);
                    }
                    self.count += 1;
                    if !(self.visit)(row)? {
                        return Ok(false);
                    }
                } else if let Some(child) = child
                    && !self.walk(&child, level - 1, previous.as_deref(), Some(k))?
                {
                    return Ok(false);
                }
            }
            previous = Some(key);
        }
        if high.is_some() && high != previous.as_deref() {
            return Err(invalid("navigation boundary mismatch"));
        }
        Ok(true)
    }
}
impl Index {
    fn read(&self, store: &impl ReadStore, link: &Link) -> Result<Arc<Plain>> {
        if self.capacity > 0
            && let Some((_, page)) = self
                .cache
                .lock()
                .map_err(|_| invalid("navigation cache poisoned"))?
                .iter()
                .find(|(k, _)| k == link)
        {
            return Ok(page.clone());
        }
        let raw = store.range(&link.name(), link.offset as usize, link.len as usize)?;
        if raw.len() != link.len as usize || hash(&raw, None)? != link.digest {
            return Err(invalid("navigation page digest mismatch"));
        }
        let page = Arc::new(open(&self.binding.key, &self.binding.aad, &raw)?);
        if self.capacity > 0 {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| invalid("navigation cache poisoned"))?;
            if cache.len() == self.capacity {
                cache.pop_front();
            }
            cache.push_back((link.clone(), page.clone()));
        }
        Ok(page)
    }
    pub(super) fn search(
        &self,
        store: &impl ReadStore,
        lower: &[u8],
        upper: Option<&[u8]>,
        visit: impl FnMut(Row) -> Result<bool>,
    ) -> Result<bool> {
        let mut s = Search {
            index: self,
            store,
            lower,
            upper,
            visit,
            count: 0,
        };
        if let Some(link) = &self.root.link
            && !s.walk(link, self.root.level, None, None)?
        {
            return Ok(false);
        }
        if lower.is_empty() && upper.is_none() && s.count != self.binding.count {
            return Err(invalid("incomplete navigation index"));
        }
        Ok(true)
    }
}

#[derive(Default)]
struct Level {
    bytes: Plain,
    last: Vec<u8>,
}
struct Builder<'a, S> {
    store: &'a S,
    binding: &'a Binding,
    levels: Vec<Level>,
    object: Id,
    group: Vec<u8>,
    count: u64,
}
fn put(store: &impl WriteStore, name: &str, bytes: &[u8]) -> Result<()> {
    match repository::publish(store, name, bytes) {
        Ok(()) => Ok(()),
        Err(err) => match store.get(name) {
            Ok(Some(actual)) if actual == bytes => store.confirm_existing(name),
            _ => Err(err),
        },
    }
}
impl<S: WriteStore> Builder<'_, S> {
    fn group(&mut self) -> Result<()> {
        if !self.group.is_empty() {
            put(
                self.store,
                &format!("j{}", bin2hex(&self.object)),
                &self.group,
            )?;
            self.group.clear();
            self.object = crypto::random_id();
        }
        Ok(())
    }
    fn flush(&mut self, n: usize) -> Result<(Vec<u8>, Link)> {
        let level = std::mem::take(&mut self.levels[n]);
        let raw = Zeroizing::new(encode(1007, &[&[n as u8], &level.bytes]));
        let cipher = seal(&self.binding.key, &self.binding.aad, &raw)?;
        if cipher.len() + self.group.len() > GROUP {
            self.group()?;
        }
        let link = Link {
            object: self.object,
            offset: self.group.len() as u32,
            len: cipher.len() as u32,
            digest: hash(&cipher, None)?,
        };
        self.group.extend(cipher);
        Ok((level.last, link))
    }
    fn promote(&mut self, n: usize) -> Result<()> {
        let (key, link) = self.flush(n)?;
        let record = encode(1008, &[&key, &link.bytes()]);
        self.push(n + 1, key, &record)
    }
    fn push(&mut self, n: usize, key: Vec<u8>, raw: &[u8]) -> Result<()> {
        if n >= HEIGHT || raw.len() + 32 > PAGE {
            return Err(invalid("navigation page limit"));
        }
        if n == self.levels.len() {
            self.levels.push(Level::default());
        }
        if self.levels[n].bytes.len() + raw.len() + 32 > PAGE {
            self.promote(n)?;
        }
        let l = &mut self.levels[n];
        l.bytes.extend((raw.len() as u16).to_be_bytes());
        l.bytes.extend(raw);
        l.last = key;
        Ok(())
    }
    fn add(&mut self, row: Row) -> Result<bool> {
        self.push(
            0,
            entry_key(&row.entry),
            &encode_entry(row.rank, &row.entry)?,
        )?;
        self.count += 1;
        Ok(true)
    }
    fn finish(mut self, authority: &Owner, slot: u8) -> Result<()> {
        if self.count != self.binding.count {
            return Err(invalid("incomplete snapshot index"));
        }
        let mut level = 0;
        while level + 1 < self.levels.len() {
            self.promote(level)?;
            level += 1;
        }
        let link = if self.count > 0 {
            self.flush(level)?.1.bytes()
        } else {
            Vec::new()
        };
        self.group()?;
        let root = seal(
            &self.binding.key,
            &self.binding.aad,
            &encode(1006, &[&[level as u8], &link]),
        )?;
        let signed = authority.sign(&encode(
            1005,
            &[self.binding.slot(slot)?.as_bytes(), &[slot], &root],
        ))?;
        put(self.store, &self.binding.slot(slot)?, &signed)
    }
}

pub(super) fn build<S: WriteStore>(
    writer: &RepositoryWriter<S>,
    info: SnapshotInfo,
    origin: Snapshot,
    options: BrowseOptions,
    captured: Option<sort::Sorter>,
) -> Result<SortStats> {
    let binding = Binding::new(&writer.owner, info, origin)?;
    let (existing, slot) = binding.discover(&writer.store)?;
    if let Some(root) = existing {
        let index = Index {
            binding,
            root,
            cache: Mutex::default(),
            capacity: 0,
        };
        if index.search(&writer.store, &[], None, |_| Ok(true)).is_ok() {
            return Ok(SortStats::default());
        }
        return create(writer, index.binding, info, options, captured, slot);
    }
    create(writer, binding, info, options, captured, slot)
}

fn create<S: WriteStore>(
    writer: &RepositoryWriter<S>,
    binding: Binding,
    info: SnapshotInfo,
    options: BrowseOptions,
    captured: Option<sort::Sorter>,
    slot: u8,
) -> Result<SortStats> {
    if slot >= SLOTS {
        return Err(invalid("no vacant navigation root slot"));
    }
    let mut builder = Builder {
        store: &writer.store,
        binding: &binding,
        levels: Vec::new(),
        object: crypto::random_id(),
        group: Vec::new(),
        count: 0,
    };
    let has_capture = captured.is_some();
    let sorter = captured.unwrap_or_else(|| sort::Sorter::new(options, writer.store.local_root()));
    let stats = writer.read_recovering(|repo| {
        sort::ordered(
            sorter,
            has_capture,
            info.id,
            false,
            |add| scan_owner(repo, info, options, add),
            |row| builder.add(row),
        )
    })?;
    builder.finish(&writer.authority, slot)?;
    Ok(stats)
}
