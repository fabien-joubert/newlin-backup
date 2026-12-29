//! A session borrows a single pinned owner view or one autonomous grant.
//! No cache keys or plaintext are shared across sessions.
use crate::{
    crypto::{Plain, hash},
    index::{Tree, VERSIONS},
    *,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex, OnceLock},
};
use zeroize::Zeroizing;
#[derive(Clone, Copy, Debug)]
pub struct ReadOptions {
    /// Payload and page budget. Zero disables optional caching.
    pub cache_bytes: usize,
}
impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            cache_bytes: 64 << 20,
        }
    }
}
type CacheKey = (u16, Id);
type Pending = Arc<OnceLock<Result<Arc<Plain>>>>;
#[derive(Default)]
struct State {
    used: usize,
    map: HashMap<CacheKey, (Arc<Plain>, bool)>,
    pending: HashMap<CacheKey, Pending>,
    order: VecDeque<CacheKey>,
}
pub(crate) struct Cache {
    state: Mutex<State>,
    limit: usize,
}
impl Cache {
    fn new(limit: usize) -> Self {
        Self {
            state: Mutex::default(),
            limit,
        }
    }
}
pub(crate) fn cached(
    cache: Option<&Cache>,
    kind: u16,
    reference: &[u8],
    read: impl FnOnce() -> Result<Plain>,
) -> Result<Arc<Plain>> {
    let Some(c) = cache.filter(|c| c.limit > 0) else {
        return Ok(Arc::new(read()?));
    };
    let key = (kind, hash(reference, None)?);
    let lock = || {
        c.state
            .lock()
            .map_err(|_| invalid("session cache poisoned"))
    };
    let pending = {
        let mut state = lock()?;
        if let Some((hit, used)) = state.map.get_mut(&key) {
            *used = true;
            return Ok(hit.clone());
        }
        state.pending.entry(key).or_default().clone()
    };
    // Only concurrent callers share an in-flight error. No session lock
    // is held during I/O, authentication or decompression.
    let result = pending.get_or_init(|| read().map(Arc::new));
    let mut state = lock()?;
    if state
        .pending
        .get(&key)
        .is_some_and(|p| Arc::ptr_eq(p, &pending))
    {
        state.pending.remove(&key);
        if let Ok(data) = result {
            state.remember(key, data, c.limit)?;
        }
    }
    result
        .as_ref()
        .cloned()
        .map_err(|e| io::Error::new(e.kind(), e.to_string()))
}
impl State {
    fn remember(&mut self, key: CacheKey, data: &Arc<Plain>, limit: usize) -> Result<()> {
        let cost = data.capacity() + 192;
        if cost > limit {
            return Ok(());
        }
        // Give recently used entries a second chance before eviction.
        while self.used > limit - cost {
            let oldest = self
                .order
                .pop_front()
                .ok_or_else(|| invalid("missing cache entry"))?;
            if let Some((_, used)) = self.map.get_mut(&oldest)
                && std::mem::take(used)
            {
                self.order.push_back(oldest);
            } else if let Some((entry, _)) = self.map.remove(&oldest) {
                self.used -= entry.capacity() + 192;
            }
        }
        self.used += cost;
        self.order.push_back(key);
        self.map.insert(key, (data.clone(), false));
        Ok(())
    }
}
enum Scope {
    Owner(Box<Tree>),
    Grant(BTreeMap<Id, Arc<Plain>>),
}
pub struct ReadSession<'a, S> {
    store: &'a S,
    repo: Id,
    scope: Scope,
    cache: Cache,
}
impl<S: ReadStore> Repository<S> {
    pub fn read_session(&self, options: ReadOptions) -> Result<ReadSession<'_, S>> {
        let mut tree = Tree::new(self, VERSIONS)?;
        let pages = (options.cache_bytes / (4 * 65536)).min(128);
        tree.cache_pages = pages;
        Ok(ReadSession {
            store: &self.store,
            repo: self.snapshot().repository,
            scope: Scope::Owner(Box::new(tree)),
            cache: Cache::new(options.cache_bytes - pages * 65536),
        })
    }
}
impl<S: ReadStore> Reader<S> {
    pub fn read_session(&self, ordinal: u64, options: ReadOptions) -> Result<ReadSession<'_, S>> {
        let grant = self
            .envelope(ordinal)?
            .ok_or_else(|| invalid("missing grant"))?;
        let mut map = BTreeMap::new();
        for r in grant.chunks_exact(pack::WIDTH) {
            if map
                .insert(pack::version(r)?, Arc::new(Zeroizing::new(r.to_vec())))
                .is_some()
            {
                return Err(invalid("duplicate capability"));
            }
        }
        Ok(ReadSession {
            store: &self.store,
            repo: self.key.repo,
            scope: Scope::Grant(map),
            cache: Cache::new(options.cache_bytes),
        })
    }
}
impl<S: ReadStore> ReadSession<'_, S> {
    pub(crate) fn capability(&self, version: Id) -> Result<Option<Arc<Plain>>> {
        Ok(match &self.scope {
            Scope::Owner(tree) => tree.get(self.store, &version)?.map(Arc::new),
            Scope::Grant(map) => map.get(&version).cloned(),
        })
    }
    pub fn open_file(&self, version: Id) -> Result<VirtualFile<'_, S>> {
        let cap = self
            .capability(version)?
            .ok_or_else(|| invalid("version unavailable"))?;
        VirtualFile::open(self.store, self.repo, version, cap, Some(&self.cache))
    }
    pub fn versions(
        &self,
        after: Option<Id>,
        mut visit: impl FnMut(Id) -> Result<bool>,
    ) -> Result<()> {
        match &self.scope {
            Scope::Owner(tree) => tree.scan(self.store, after, |id, _| visit(id)),
            Scope::Grant(map) => {
                for k in map.keys() {
                    if after.is_none_or(|a| *k > a) && !visit(*k)? {
                        break;
                    }
                }
                Ok(())
            }
        }
    }
}
