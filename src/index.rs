//! Ordered, immutable delta runs. Every eighth run creates an additional
//! search checkpoint. Original journal runs remain the recovery source.
use crate::{
    crypto::*,
    file::{fetch, put},
    record::{array, decode, encode},
    *,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;
const PAGE: usize = 64 * 1024 - 128;
const MAX_DELTA: usize = 32768;
const RADIX: usize = 8;
type Entries = Vec<(Id, Plain)>;
type Page = (u8, Entries);
type Child = (Id, Option<(u8, Id)>);
pub(crate) const VERSIONS: usize = 0;
pub(crate) const BLOCKS: usize = 1;
pub(crate) const CATALOG: usize = 4;

#[derive(Default, Clone)]
pub(crate) struct Table {
    pub runs: Vec<(u8, Id)>,
    pub changes: Vec<Id>,
}
#[derive(Default)]
pub(crate) struct Roots(pub [Table; 5], pub Vec<u8>);
impl Roots {
    pub fn parse(b: &[u8]) -> Result<Self> {
        if b.is_empty() {
            return Ok(Self::default());
        }
        let mut result = Self::default();
        let [a, b, c, d, e, packs] = decode(b, 5)?;
        result.1 = packs.to_vec();
        for (t, row) in result.0.iter_mut().zip([a, b, c, d, e]) {
            let [runs, changes] = decode(row, 37)?;
            let (changes, tail) = changes.as_chunks::<32>();
            if runs.len() > 33 * RADIX * 22 || !runs.len().is_multiple_of(33) || !tail.is_empty() {
                return Err(invalid("invalid run directory"));
            }
            let mut last = 22;
            let mut count = 0;
            for r in runs.chunks_exact(33) {
                if r[0] > last || r[0] >= 22 {
                    return Err(invalid("invalid checkpoint order"));
                }
                if r[0] != last {
                    count = 0;
                    last = r[0];
                }
                count += 1;
                if count >= RADIX {
                    return Err(invalid("invalid checkpoint count"));
                }
                t.runs.push((r[0], array(&r[1..])?));
            }
            t.changes = changes.to_vec();
        }
        Ok(result)
    }
    // The live view only needs the search runs. Deltas and packs belong to the journal.
    pub fn search_state(mut self) -> Plain {
        self.1.clear();
        for table in &mut self.0 {
            table.changes.clear();
        }
        Zeroizing::new(self.bytes())
    }
    pub fn take_tree(&mut self, owner: &ViewKey, n: usize) -> Result<Tree> {
        Tree::with_root(owner, n, std::mem::take(&mut self.0[n]))
    }
    pub fn bytes(&self) -> Vec<u8> {
        let rows = self.0.each_ref().map(|t| {
            let mut runs = Vec::new();
            for (height, id) in &t.runs {
                runs.push(*height);
                runs.extend(id)
            }
            encode(37, &[&runs, t.changes.as_flattened()])
        });
        encode(
            5,
            &[&rows[0], &rows[1], &rows[2], &rows[3], &rows[4], &self.1],
        )
    }
}
// These filters only summarize authenticated rows seen during this transaction.
// A positive is never proof of a match. Only a complete filter can skip a run.
struct Filter(Plain);
impl Filter {
    fn new(rows: usize) -> Self {
        Self(Zeroizing::new(vec![0; (rows * 2).clamp(64, 1 << 20)]))
    }
    fn positions(key: &Id, n: usize) -> [usize; 4] {
        std::array::from_fn(|i| {
            u32::from_be_bytes(key[i * 4..i * 4 + 4].try_into().expect("fixed key width")) as usize
                % (n * 8)
        })
    }
    fn add(&mut self, key: &Id) {
        for bit in Self::positions(key, self.0.len()) {
            self.0[bit / 8] |= 1 << (bit % 8)
        }
    }
    fn possible(&self, key: &Id) -> bool {
        Self::positions(key, self.0.len())
            .into_iter()
            .all(|bit| self.0[bit / 8] & (1 << (bit % 8)) != 0)
    }
}
#[derive(Default)]
struct Pages {
    items: HashMap<Id, Arc<Page>>,
    order: VecDeque<Id>,
}

fn check_child(page: &Page, expected: Option<(u8, Id)>) -> Result<()> {
    let end = page.1.last().ok_or_else(|| invalid("empty page"))?.0;
    if expected.is_some_and(|e| e != (page.0, end)) {
        return Err(invalid("wrong child page"));
    }
    Ok(())
}

pub(crate) struct Tree {
    pub root: Table,
    key: Key,
    aad: Vec<u8>,
    delta: BTreeMap<Id, Plain>,
    pub cache_pages: usize,
    filters: HashMap<Id, Filter>,
    cache: Mutex<Pages>,
    loads: [Mutex<()>; 32],
}
impl Tree {
    pub fn new<S: ReadStore>(repo: &Repository<S>, table: usize) -> Result<Self> {
        Roots::parse(&repo.state)?.take_tree(&repo.owner, table)
    }
    pub fn all(owner: &ViewKey, roots: Roots) -> Result<Vec<Self>> {
        roots
            .0
            .into_iter()
            .enumerate()
            .map(|(i, t)| Self::with_root(owner, i, t))
            .collect()
    }
    pub fn with_root(owner: &ViewKey, table: usize, root: Table) -> Result<Self> {
        Ok(Self {
            root,
            key: owner.derive(b"INDEX002")?,
            aad: encode(12, &[&owner.repository(), &[table as u8]]),
            delta: BTreeMap::new(),
            cache_pages: if table == BLOCKS { 512 } else { 128 },
            filters: HashMap::new(),
            cache: Mutex::default(),
            loads: Default::default(),
        })
    }
    fn read(&self, store: &impl ReadStore, (id, expected): Child) -> Result<Page> {
        let bytes = fetch(store, &id)?;
        if bytes.len() > 65536 {
            return Err(invalid("oversized page"));
        }
        let plain = open(&self.key, &self.aad, &bytes)?;
        let [level, mut data] = decode(&plain, 13)?;
        let [level] = array(level)?;
        if level > 15 || data.len() > PAGE {
            return Err(invalid("invalid index bounds"));
        }
        let mut v = Vec::new();
        while !data.is_empty() {
            let (h, rest) = data
                .split_at_checked(34)
                .ok_or_else(|| invalid("truncated entry"))?;
            let k = array(&h[..32])?;
            let size = u16::from_be_bytes(array(&h[32..])?) as usize;
            if size == 0
                || size > 4096
                || (level > 0 && size != 32)
                || v.last().is_some_and(|(prev, _)| *prev >= k)
            {
                return Err(invalid("invalid index entry"));
            }
            let (value, rest) = rest
                .split_at_checked(size)
                .ok_or_else(|| invalid("truncated value"))?;
            v.push((k, Zeroizing::new(value.to_vec())));
            data = rest;
        }
        let page = (level, v);
        check_child(&page, expected)?;
        Ok(page)
    }
    fn lookup_page(&self, store: &impl ReadStore, child: Child) -> Result<Arc<Page>> {
        let (id, expected) = child;
        let lock = || {
            self.cache
                .lock()
                .map_err(|_| invalid("page cache poisoned"))
        };
        if self.cache_pages == 0 {
            return self.read(store, child).map(Arc::new);
        }
        // Serialize competing misses for the same page without blocking cache hits.
        let mut loading = None;
        loop {
            if let Some(hit) = lock()?.items.get(&id).cloned() {
                check_child(&hit, expected)?;
                return Ok(hit);
            }
            if loading.is_some() {
                break;
            }
            loading = Some(
                self.loads[usize::from(id[0]) % self.loads.len()]
                    .lock()
                    .map_err(|_| invalid("page load failed"))?,
            );
        }
        let page = Arc::new(self.read(store, child)?);
        let mut cache = lock()?;
        if cache.items.len() >= self.cache_pages
            && let Some(old) = cache.order.pop_front()
        {
            cache.items.remove(&old);
        }
        cache.order.push_back(id);
        cache.items.insert(id, page.clone());
        Ok(page)
    }
    pub fn get(&self, store: &impl ReadStore, k: &Id) -> Result<Option<Plain>> {
        if let Some(v) = self.delta.get(k) {
            return Ok(Some(v.clone()));
        }
        for (_, root) in self.root.runs.iter().rev() {
            if self.filters.get(root).is_some_and(|f| !f.possible(k)) {
                continue;
            }
            let mut child = (*root, None);
            loop {
                let page = self.lookup_page(store, child)?;
                let (level, entries) = &*page;
                let pos = entries.partition_point(|(key, _)| key < k);
                let Some((end, v)) = entries.get(pos) else {
                    break;
                };
                if *level == 0 {
                    if end == k {
                        return Ok(Some(v.clone()));
                    }
                    break;
                }
                child = (array(v)?, Some((level - 1, *end)));
            }
        }
        Ok(None)
    }
    pub fn insert(&mut self, store: &impl WriteStore, k: Id, v: Plain) -> Result<()> {
        if v.is_empty() || v.len() > 4096 {
            return Err(invalid("invalid index value"));
        }
        self.delta.insert(k, v);
        if self.delta.len() >= MAX_DELTA {
            self.flush(store)?
        }
        Ok(())
    }
    pub fn flush(&mut self, store: &impl WriteStore) -> Result<()> {
        if self.delta.is_empty() {
            return Ok(());
        }
        let mut builder = Builder::default();
        let mut filter = Filter::new(self.delta.len());
        for (k, v) in std::mem::take(&mut self.delta) {
            filter.add(&k);
            builder.push(self, store, 0, k, &v)?
        }
        let id = builder.finish(self, store)?;
        self.filters.insert(id, filter);
        self.root.changes.push(id);
        self.append_run(store, id)
    }
    pub fn append_run(&mut self, store: &impl WriteStore, mut id: Id) -> Result<()> {
        for height in 0..22 {
            self.root.runs.push((height, id));
            let n = self.root.runs.len();
            if n < RADIX || self.root.runs[n - RADIX].0 != height {
                return Ok(());
            }
            let mut builder = Builder::default();
            let mut filter = Filter::new(MAX_DELTA * RADIX);
            self.merge(store, &self.root.runs[n - RADIX..], None, |k, v| {
                filter.add(&k);
                builder.push(self, store, 0, k, v)?;
                Ok(true)
            })?;
            id = builder.finish(self, store)?;
            for (_, old) in self.root.runs.drain(n - RADIX..) {
                self.filters.remove(&old);
            }
            if self.filters.len() < 32 {
                self.filters.insert(id, filter);
            }
        }
        Err(invalid("index run limit"))
    }
    pub fn scan(
        &self,
        store: &impl ReadStore,
        after: Option<Id>,
        visit: impl FnMut(Id, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        self.merge(store, &self.root.runs, after, visit)
    }
    pub fn visit_pages(
        &self,
        store: &impl ReadStore,
        id: Id,
        visit: &mut impl FnMut(Id, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut stack = vec![(id, None)];
        let mut previous = None;
        while let Some(entries) = self.next_leaf(store, &mut stack, None)? {
            for (key, value) in entries {
                if previous.is_some_and(|k| k >= key) {
                    return Err(invalid("overlapping index leaves"));
                }
                previous = Some(key);
                visit(key, &value)?;
            }
        }
        Ok(())
    }
    /// One inaccessible branch must not suppress a surviving sibling.
    /// Only traverse links decoded from authenticated pages of this table.
    pub(crate) fn salvage(
        &self,
        store: &impl ReadStore,
        id: Id,
        seen: &mut std::collections::BTreeSet<Id>,
        mut visit: impl FnMut(Result<(Id, Plain)>),
    ) {
        let mut stack = vec![(id, None)];
        while let Some(child) = stack.pop() {
            if seen.contains(&child.0) {
                continue;
            }
            match self.read(store, child) {
                Ok((level, entries)) => {
                    seen.insert(child.0);
                    for (key, value) in entries {
                        if level == 0 {
                            visit(Ok((key, value)));
                        } else {
                            match array(&value) {
                                Ok(next) => stack.push((next, Some((level - 1, key)))),
                                Err(e) => visit(Err(e)),
                            }
                        }
                    }
                }
                Err(e) => visit(Err(e)),
            }
        }
    }
    fn next_leaf(
        &self,
        store: &impl ReadStore,
        stack: &mut Vec<Child>,
        after: Option<Id>,
    ) -> Result<Option<Entries>> {
        while let Some(child) = stack.pop() {
            let (level, entries) = self.read(store, child)?;
            if level == 0 {
                return Ok(Some(entries));
            }
            for (end, child) in entries.into_iter().rev() {
                if after.is_none_or(|a| end > a) {
                    stack.push((array(&child)?, Some((level - 1, end))));
                }
            }
        }
        Ok(None)
    }
    fn merge(
        &self,
        store: &impl ReadStore,
        runs: &[(u8, Id)],
        after: Option<Id>,
        mut visit: impl FnMut(Id, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        let mut cursors = Vec::with_capacity(runs.len());
        for (_, id) in runs {
            let mut c = Cursor {
                stack: vec![(*id, None)],
                ..Cursor::default()
            };
            c.advance(self, store, after)?;
            cursors.push(c);
        }
        while let Some(k) = cursors
            .iter()
            .filter_map(|c| c.item.as_ref().map(|(k, _)| *k))
            .min()
        {
            let mut newest = None;
            for c in &mut cursors {
                if c.item.as_ref().is_some_and(|(key, _)| *key == k) {
                    newest = c.item.take();
                    c.advance(self, store, after)?;
                }
            }
            if !visit(k, &newest.ok_or_else(|| invalid("missing cursor"))?.1)? {
                break;
            }
        }
        Ok(())
    }
}
#[derive(Default)]
struct Cursor {
    stack: Vec<Child>,
    leaf: std::vec::IntoIter<(Id, Plain)>,
    item: Option<(Id, Plain)>,
    last: Option<Id>,
}
impl Cursor {
    fn advance(&mut self, tree: &Tree, store: &impl ReadStore, after: Option<Id>) -> Result<()> {
        loop {
            for (key, value) in self.leaf.by_ref() {
                if self.last.is_some_and(|prev| prev >= key) {
                    return Err(invalid("overlapping leaves"));
                }
                self.last = Some(key);
                if after.is_none_or(|a| key > a) {
                    self.item = Some((key, value));
                    return Ok(());
                }
            }
            let Some(leaf) = tree.next_leaf(store, &mut self.stack, after)? else {
                return Ok(());
            };
            self.leaf = leaf.into_iter();
        }
    }
}
/// At most one unfinished page at each height.
#[derive(Default)]
struct Builder(Vec<(Id, Plain)>);
impl Builder {
    fn push(
        &mut self,
        tree: &Tree,
        store: &impl WriteStore,
        level: usize,
        key: Id,
        value: &[u8],
    ) -> Result<()> {
        if level > 15 {
            return Err(invalid("index depth limit"));
        }
        if level == self.0.len() {
            self.0.push(([0; 32], Plain::default()))
        }
        if self.0[level].1.len() + 34 + value.len() > PAGE {
            let (end, child) = self.emit(tree, store, level)?;
            self.push(tree, store, level + 1, end, &child)?;
        }
        let (end, row) = &mut self.0[level];
        *end = key;
        row.extend(key);
        row.extend((value.len() as u16).to_be_bytes());
        row.extend_from_slice(value);
        Ok(())
    }
    fn emit(&mut self, tree: &Tree, store: &impl WriteStore, level: usize) -> Result<(Id, Id)> {
        let (end, data) = std::mem::take(&mut self.0[level]);
        let raw = Zeroizing::new(encode(13, &[&[level as u8], &data]));
        Ok((end, put(store, &seal(&tree.key, &tree.aad, &raw)?)?))
    }
    fn finish(mut self, tree: &Tree, store: &impl WriteStore) -> Result<Id> {
        for level in 0..16 {
            if level >= self.0.len() {
                return Err(invalid("empty checkpoint"));
            }
            let (end, id) = self.emit(tree, store, level)?;
            if level + 1 == self.0.len() {
                return Ok(id);
            }
            self.push(tree, store, level + 1, end, &id)?;
        }
        Err(invalid("index depth limit"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hundred_million_logical_rows() {
        let fanout = (PAGE - 4130) / (34 + 32);
        let capacity = (PAGE - 4130) / (34 + crate::pack::WIDTH);
        let mut pages = 100_000_001u64.div_ceil(capacity as u64);
        let mut level = 0;
        while pages > 1 {
            pages = pages.div_ceil(fanout as u64);
            level += 1;
        }
        assert_eq!(level, 2);
        // Full-page arithmetic only, not a population or throughput test.
        assert!(level < 15);
    }
}
