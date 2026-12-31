//! A pass records observations, never a trusted digest state or an unchecked
//! success bit. The final traversal authenticates every response again.
use super::*;
use crate::{
    crypto::{Key, open, seal},
    record::encode,
};
use libsodium_rs::utils::bin2hex;
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard},
    time::{Duration, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const MARKER: &str = "a0000000000000000";
pub(crate) struct Log {
    disk: Disk,
    key: Key,
    pub seed: Id,
}
fn binding(target: AuditTarget, options: AuditOptions) -> Vec<u8> {
    use AuditTarget::*;
    let (kind, id, offset) = match target {
        Block(id) => (0, id, 0),
        FileBlock { version, offset } => (1, version, offset),
        File(id) => (2, id, 0),
        Snapshot(id) => (3, id.0, 0),
        Metadata => (4, [0; 32], 0),
        Indexes => (5, [0; 32], 0),
        Navigation(id) => (6, id.0, 0),
        Journal => (7, [0; 32], 0),
        Parity => (8, [0; 32], 0),
        Repository => (9, [0; 32], 0),
    };
    let (sample, n) = match options.sample {
        None => (0, 0),
        Some(AuditSample::Blocks(n)) => (1, n),
        Some(AuditSample::Versions(n)) => (2, n),
    };
    encode(
        1100,
        &[
            &[
                kind,
                options.level as u8,
                options.simulate_loss as u8,
                sample,
            ],
            &id,
            &offset.to_be_bytes(),
            &(n as u64).to_be_bytes(),
        ],
    )
}
impl Log {
    pub fn open<S: ReadStore>(
        repo: &Repository<S>,
        path: &Path,
        r: &mut AuditReport,
    ) -> Result<Self> {
        let disk = Disk::new(path)?;
        if let (Some(a), Some(b)) = (repo.store.local_root(), disk.local_root())
            && (a.starts_with(b) || b.starts_with(a))
        {
            return Err(invalid("audit directory overlaps source"));
        }
        let context = encode(
            1101,
            &[
                &r.location,
                &disk.location()?,
                &r.snapshot.to_bytes(),
                &binding(r.target, r.options),
            ],
        );
        let root = repo.owner.derive(b"AUDIT001")?;
        Self::bound(disk, root, &context, &mut r.started)
    }
    pub(crate) fn preview(disk: Disk, root: Key, scope: &Id) -> Result<Self> {
        let context = encode(1200, &[scope, &disk.location()?]);
        Self::bound(disk, root, &context, &mut SystemTime::now())
    }
    fn bound(disk: Disk, root: Key, context: &[u8], started: &mut SystemTime) -> Result<Self> {
        let seed = if let Some(raw) = disk.get(MARKER)? {
            let plain = open(&root, context, &raw)
                .map_err(|_| invalid("invalid audit progress or scope"))?;
            let [seed, time] = decode(&plain, 1102)?;
            *started = UNIX_EPOCH
                .checked_add(Duration::from_secs(u64::from_be_bytes(array(time)?)))
                .ok_or_else(|| invalid("invalid audit start"))?;
            array(seed)?
        } else {
            if !disk.is_empty()? {
                return Err(invalid("expected empty audit directory or valid progress"));
            }
            let seed = random_id();
            let time = started
                .duration_since(UNIX_EPOCH)
                .map_err(|_| invalid("invalid audit clock"))?
                .as_secs();
            *started = UNIX_EPOCH + Duration::from_secs(time);
            disk.create(
                MARKER,
                &seal(&root, context, &encode(1102, &[&seed, &time.to_be_bytes()]))?,
            )?;
            seed
        };
        let key = Zeroizing::new(hash(&encode(1103, &[context, &seed]), Some(root.as_ref()))?);
        Ok(Self { disk, key, seed })
    }
    fn name(&self, aad: &[u8]) -> Result<String> {
        Ok(format!(
            "a{}",
            bin2hex(&hash(aad, Some(self.key.as_ref()))?)
        ))
    }
    fn read(&self, aad: &[u8]) -> Result<Option<crypto::Plain>> {
        let Some(raw) = self.disk.get(&self.name(aad)?)? else {
            return Ok(None);
        };
        open(&self.key, aad, &raw).map(Some)
    }
    fn write(&self, aad: &[u8], bytes: &[u8]) -> Result<()> {
        let name = self.name(aad)?;
        match self.disk.create(&name, &seal(&self.key, aad, bytes)?) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if self.read(aad)?.as_deref().map(Vec::as_slice) != Some(bytes) {
                    return Err(invalid("conflicting audit observations"));
                }
                self.disk.confirm_existing(&name)
            }
            result => result,
        }
    }
    // A maximum-sized object needs a separate tail to fit the AEAD overhead.
    // Bind that tail by digest and commit the first record last.
    fn save(&self, id: &[u8], value: &Observation) -> Result<()> {
        let mut row = vec![value.code];
        if value.bytes.len() > MAX_OBJECT - 41 {
            let (part, tail) = value.bytes.split_at(MAX_OBJECT - 73);
            let digest = hash(tail, None)?;
            self.write(&encode(1104, &[id, &digest]), tail)?;
            row[0] = 4;
            row.extend(digest);
            row.extend(part);
        } else {
            row.extend(&value.bytes)
        }
        self.write(id, &row)
    }
    fn load(&self, id: &[u8]) -> Result<Option<Observation>> {
        let Some(row) = self.read(id)? else {
            return Ok(None);
        };
        let (&code, data) = row
            .split_first()
            .ok_or_else(|| invalid("empty observation"))?;
        match code {
            0..=3 => Ok(Some(Observation {
                code,
                bytes: data.to_vec(),
            })),
            4 => {
                let (digest, part) = data
                    .split_at_checked(32)
                    .ok_or_else(|| invalid("short observation"))?;
                let tail = self
                    .read(&encode(1104, &[id, digest]))?
                    .ok_or_else(|| invalid("incomplete audit observation"))?;
                if hash(&tail, None)? != digest || part.len() + tail.len() > MAX_OBJECT {
                    return Err(invalid("invalid observation tail"));
                }
                Ok(Some(Observation {
                    code: 0,
                    bytes: [part, tail.as_slice()].concat(),
                }))
            }
            _ => Err(invalid("invalid audit observation")),
        }
    }
}
impl decision::Checkpoints for Log {
    type Error = io::Error;
    fn read_offset(&self, i: u64) -> Result<Option<u64>> {
        self.read(&encode(1105, &[&i.to_be_bytes()]))?
            .map(|v| Ok(u64::from_be_bytes(array(&v)?)))
            .transpose()
    }
    fn exhausted(&self) -> io::Error {
        invalid("too many passes")
    }
}
#[derive(Clone)]
struct Observation {
    code: u8,
    bytes: Vec<u8>,
}
impl Observation {
    fn result(self) -> Result<Option<Vec<u8>>> {
        match self.code {
            0 => Ok(Some(self.bytes)),
            1 => Ok(None),
            2 => Err(io::ErrorKind::UnexpectedEof.into()),
            _ => Err(invalid("invalid source response")),
        }
    }
}
#[derive(Default)]
struct State {
    traffic: AuditTraffic,
    paused: bool,
    damage: Option<(String, Damage)>,
    confirmed_damage: bool,
    cache: BTreeMap<Vec<u8>, Observation>,
    used: usize,
    reserved: u64,
    scratch: Option<std::path::PathBuf>,
    spill: Option<(Log, crate::preview::PrivateDir)>,
    lost_prefix: bool,
    fault: bool,
    #[cfg(test)]
    evict: bool,
}
impl State {
    fn record(&mut self, name: &str, damage: Damage) {
        self.confirmed_damage |= damage != Damage::Unreadable;
        self.damage.get_or_insert_with(|| (name.into(), damage));
    }
    fn would_evict(&self, id: &[u8], value: &Observation) -> bool {
        self.used + value.bytes.len() + id.len() + 128 > 48 << 20 || self.cache.len() >= 4096
    }
    fn remember(&mut self, id: Vec<u8>, value: Observation) {
        #[cfg(test)]
        if self.evict {
            return;
        }
        let cost = value.bytes.len() + id.len() + 128;
        if self.would_evict(&id, &value) {
            self.cache.clear();
            self.used = 0
        }
        self.used += cost;
        self.cache.insert(id, value);
    }
}
pub(crate) struct Source<'a> {
    inner: &'a dyn ReadStore,
    pub(super) log: Option<Log>,
    budget: AuditBudget,
    state: Mutex<State>,
}
fn key(name: &str, range: Option<(usize, usize)>) -> Vec<u8> {
    let (start, len) = range.unwrap_or_default();
    encode(
        1106,
        &[
            name.as_bytes(),
            &[range.is_some() as u8],
            &(start as u64).to_be_bytes(),
            &(len as u64).to_be_bytes(),
        ],
    )
}
impl<'a> Source<'a> {
    pub(crate) fn fresh(inner: &'a dyn ReadStore) -> Self {
        Self::new(inner, None, AuditBudget::default())
    }
    pub(crate) fn new(inner: &'a dyn ReadStore, log: Option<Log>, budget: AuditBudget) -> Self {
        Self {
            inner,
            log,
            budget,
            state: Mutex::default(),
        }
    }
    pub(crate) fn next_pass(
        &mut self,
        budget: AuditBudget,
        scratch: Option<std::path::PathBuf>,
    ) -> Result<()> {
        self.budget = budget;
        let mut s = self.state()?;
        s.scratch = scratch;
        s.traffic = AuditTraffic::default();
        s.paused = false;
        s.lost_prefix = false;
        s.damage = None;
        s.confirmed_damage = false;
        if s.fault {
            return Err(invalid("invalid local progress"));
        }
        Ok(())
    }
    pub(crate) fn lost_prefix(&self) -> Result<bool> {
        Ok(self.state()?.lost_prefix)
    }
    pub(crate) fn interrupted(&self) -> bool {
        self.state().is_ok_and(|s| s.paused || s.fault)
    }
    fn state(&self) -> Result<MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| invalid("audit state poisoned"))
    }
    pub fn traffic(&self) -> Result<AuditTraffic> {
        Ok(self.state()?.traffic)
    }
    pub fn paused(&self) -> Result<bool> {
        Ok(self.state()?.paused)
    }
    pub fn confirmed_damage(&self) -> Result<bool> {
        Ok(self.state()?.confirmed_damage)
    }
    pub fn damage(&self) -> Result<Option<(String, Damage)>> {
        Ok(self.state()?.damage.clone())
    }
    fn progress<T>(&self, result: Result<T>) -> Result<T> {
        // Scratch corruption must never enter source recovery.
        result.map_err(|e| io::Error::other(format!("audit progress unavailable ({:?})", e.kind())))
    }
    fn request(&self, name: &str, range: Option<(usize, usize)>) -> Result<Option<Vec<u8>>> {
        let id = key(name, range);
        let max = range.map_or(MAX_OBJECT, |(_, n)| n) as u64;
        let mut state = self.state()?;
        if let Some(v) = state.cache.get(&id) {
            return v.clone().result();
        }
        if let Some((a, n)) = range
            && let Some(v) = state.cache.get(&key(name, None))
            && v.code == 0
        {
            return v
                .bytes
                .get(a..a + n)
                .map(|p| Some(p.to_vec()))
                .ok_or_else(|| io::ErrorKind::UnexpectedEof.into());
        }
        let saved = self
            .log
            .as_ref()
            .or_else(|| state.spill.as_ref().map(|p| &p.0));
        if let Some(log) = saved
            && let Some(v) = self
                .progress(log.load(&id))
                .inspect_err(|_| state.fault = true)?
        {
            state.traffic.replayed_bytes += v.bytes.len() as u64;
            if self.log.is_some() {
                state.remember(id, v.clone());
            }
            return v.result();
        }
        if state.paused
            || !decision::fits(
                state.traffic.gets,
                state.traffic.ranges,
                self.budget.requests,
                state.traffic.bytes,
                state.reserved,
                max,
                self.budget.bytes,
            )
        {
            state.paused = true;
            return Err(io::ErrorKind::WouldBlock.into());
        }
        state.reserved += max;
        if range.is_some() {
            state.traffic.ranges += 1
        } else {
            state.traffic.gets += 1
        }
        drop(state);
        let response = match range {
            Some((a, n)) => self.inner.range(name, a, n).map(Some),
            None => self.inner.get(name),
        };
        let mut state = self.state()?;
        state.reserved -= max;
        let value = match response {
            Ok(Some(bytes)) => {
                state.traffic.bytes += bytes.len() as u64;
                if bytes.len() > MAX_OBJECT || range.is_some_and(|(_, n)| bytes.len() != n) {
                    return Err(invalid("wrong response length"));
                }
                Observation { code: 0, bytes }
            }
            Ok(None) => {
                state.traffic.absent += 1;
                Observation {
                    code: 1,
                    bytes: vec![],
                }
            }
            Err(e) => {
                state.traffic.failed += 1;
                let code = match e.kind() {
                    io::ErrorKind::NotFound => 1,
                    io::ErrorKind::UnexpectedEof => 2,
                    io::ErrorKind::InvalidData => 3,
                    _ => {
                        state.record(name, Damage::Unreadable);
                        return Err(e);
                    }
                };
                Observation {
                    code,
                    bytes: vec![],
                }
            }
        };
        let saved = (|| {
            if let Some(log) = &self.log {
                return log.save(&id, &value);
            }
            // Only budgeted previews opt in. Preserve cached responses before
            // eviction, or a later pass might spend its entire budget repeating
            // the same prefix. The temporary key dies with this session.
            if let Some(dir) = &state.scratch
                && state.would_evict(&id, &value)
            {
                if state.spill.is_none() {
                    let tmp = crate::preview::PrivateDir::new(dir)?;
                    let log = Log {
                        disk: Disk::new(&tmp.0)?,
                        key: Zeroizing::new(random_id()),
                        seed: random_id(),
                    };
                    state.spill = Some((log, tmp));
                }
                let log = &state.spill.as_ref().unwrap().0;
                for (k, v) in &state.cache {
                    log.save(k, v)?;
                }
            }
            Ok(())
        })();
        self.progress(saved).inspect_err(|_| state.fault = true)?;
        if self.log.is_none() && state.scratch.is_none() && state.would_evict(&id, &value) {
            state.lost_prefix = true;
        }
        state.remember(id, value.clone());
        value.result()
    }
    fn read(&self, name: &str, range: Option<(usize, usize)>) -> Result<Option<Vec<u8>>> {
        let result = self.request(name, range);
        let damage = match &result {
            Ok(None)
                if range.is_some()
                    || matches!(name.as_bytes().first(), Some(b'o' | b'p' | b'c' | b'g')) =>
            {
                Some(Damage::Missing)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
                ) =>
            {
                Some(Damage::Corrupt)
            }
            _ => None,
        };
        if let Some(d) = damage {
            self.state()?.record(name, d);
        }
        result
    }
    pub fn stage<S: ReadStore>(
        &self,
        repo: &Repository<S>,
        m: &Manifest,
        r: &mut AuditReport,
    ) -> Result<()> {
        let Some(log) = &self.log else { return Ok(()) };
        let (next, start) = self.progress(decision::cursor(log))?;
        if start > m.info.size {
            return Err(invalid("invalid file progress"));
        }
        r.staged_bytes = start;
        let result = pack::walk_extents(
            &repo.store,
            &repo.head.repository,
            m.depth,
            m.refs(),
            (0, m.info.size),
            start,
            &mut |part, begin, end| {
                let bytes = file::chunk(&repo.store, &repo.head.repository, part, None)?;
                r.staged_bytes =
                    decision::advance(r.staged_bytes, m.info.size, begin, end, bytes.len() as u64)
                        .ok_or_else(|| invalid("discontinuous staged block"))?;
                Ok(())
            },
        );
        if r.staged_bytes > start {
            self.progress(log.write(
                &encode(1105, &[&next.to_be_bytes()]),
                &r.staged_bytes.to_be_bytes(),
            ))?;
        }
        result?;
        if r.staged_bytes != m.info.size {
            return Err(invalid("incomplete staging"));
        }
        Ok(())
    }
}
impl ReadStore for Source<'_> {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.read(name, None)
    }
    fn range(&self, name: &str, start: usize, len: usize) -> Result<Vec<u8>> {
        if start.checked_add(len).is_none_or(|n| n > MAX_OBJECT) {
            return Err(invalid("bad range"));
        }
        self.read(name, Some((start, len)))?
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
    fn repair_object(
        &self,
        _: crate::audit::Repair,
        name: &str,
        error: io::Error,
    ) -> Result<Vec<u8>> {
        self.state()?.record(name, Damage::Corrupt);
        Err(error)
    }
    fn repair_range(&self, name: &str, _: usize, _: usize, error: io::Error) -> Result<Vec<u8>> {
        self.state()?.record(name, Damage::Corrupt);
        Err(error)
    }
    fn location(&self) -> Result<Id> {
        self.inner.location()
    }
    fn local_root(&self) -> Option<&Path> {
        self.inner.local_root()
    }
    fn last_protection(&self) -> Result<u64> {
        if self.interrupted() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let id = encode(1107, &[]);
        if let Some(log) = &self.log
            && let Some(n) = self.progress(log.read(&id))?
        {
            return Ok(u64::from_be_bytes(array(&n)?));
        }
        self.state()?.traffic.protection_lookups += 1;
        let n = self.inner.last_protection()?;
        if let Some(log) = &self.log {
            self.progress(log.write(&id, &n.to_be_bytes()))?;
        }
        Ok(n)
    }
}

#[cfg(test)]
#[path = "resume_tests.rs"]
mod tests;

// A borrowed meter lets a preview reopen read sessions without cloning the
// budget or losing the bounded cache between passes.
impl ReadStore for &Source<'_> {
    fn get(&self, name: &str) -> Result<Option<Vec<u8>>> {
        (**self).get(name)
    }
    fn range(&self, name: &str, start: usize, len: usize) -> Result<Vec<u8>> {
        (**self).range(name, start, len)
    }
    fn location(&self) -> Result<Id> {
        (**self).location()
    }
    fn last_protection(&self) -> Result<u64> {
        (**self).last_protection()
    }
    fn local_root(&self) -> Option<&Path> {
        (**self).local_root()
    }
}
