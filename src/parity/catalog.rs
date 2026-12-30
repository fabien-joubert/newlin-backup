use super::*;

pub(super) const COPIES: u8 = 5;
pub(super) const LEVELS: [Parity; 4] = [Parity::Twenty, Parity::Fifteen, Parity::Ten, Parity::Five];
const CODEC: &[u8] = b"rs8-v1";
const PAGE_LIMIT: usize = 256 * 1024;
pub(crate) fn bootstrap(i: u8) -> String {
    format!("b{i:016x}")
}
pub(super) fn root_name(sequence: u64, level: Parity, i: u8) -> String {
    format!("q{sequence:016x}{:046x}{i:02x}", level as u8)
}
pub(crate) fn root_sequence(name: &str) -> Result<u64> {
    let seq = name
        .get(1..17)
        .and_then(|s| u64::from_str_radix(s, 16).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("invalid protection sequence"))?;
    if !LEVELS
        .iter()
        .any(|&p| (0..COPIES).any(|i| name == root_name(seq, p, i)))
    {
        return Err(invalid("invalid protection key"));
    }
    Ok(seq)
}
pub(super) fn page_name(id: &Id, i: u8) -> Result<String> {
    Ok(format!(
        "k{}",
        bin2hex(&hash(&encode(45, &[id, &[i]]), None)?)
    ))
}
pub(super) fn enabled(store: &dyn ReadStore) -> Result<bool> {
    for i in 0..COPIES {
        if read::candidate(store, &bootstrap(i))?.0.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Listings can only suggest a sequence. The opener authenticates each
/// publication, including the additional ones suggested by the catalog.
pub(crate) fn last_hint(store: &dyn ReadStore, owner: &ViewKey, listed: u64) -> Result<u64> {
    let active = enabled(store)?;
    // Genesis was validated before discovery, even when its primary is gone.
    let listed = listed.max(1);
    let hint = store.last_protection()?;
    if hint > listed {
        Directory::at(store, owner, hint)?
            .ok_or_else(|| invalid("missing advertised protection"))?;
        return Ok(hint);
    }
    // Custom stores without a parity listing can still discover a missing tip.
    if active
        && let Some(next) = listed.checked_add(1)
        && Directory::at(store, owner, next)?.is_some()
    {
        return Ok(next);
    }
    Ok(listed)
}

pub(super) struct Directory {
    pub head: Snapshot,
    pub level: Parity,
    pub tail: Id,
    pub raw: Vec<u8>,
}
impl Directory {
    pub fn body(head: Snapshot, level: Parity, tail: &Id) -> Vec<u8> {
        encode(44, &[&head.to_bytes(), &[level as u8], CODEC, tail])
    }
    fn parse(owner: &ViewKey, seq: u64, level: Parity, raw: &[u8]) -> Result<Self> {
        let [body, sig] = decode(raw, 2)?;
        crypto::verify(&owner.repository, body, sig)?;
        let [pin, rate, codec, tail] = decode(body, 44)?;
        let head = Snapshot::from_bytes(pin)?;
        if head.repository != owner.repository
            || head.sequence != seq
            || rate != [level as u8]
            || codec != CODEC
            || tail == [0; 32]
        {
            return Err(invalid("invalid protection binding"));
        }
        Ok(Self {
            head,
            level,
            tail: array(tail)?,
            raw: raw.to_vec(),
        })
    }
    pub fn at(store: &dyn ReadStore, owner: &ViewKey, seq: u64) -> Result<Option<Self>> {
        for p in LEVELS {
            let mut bad = false;
            for i in 0..COPIES {
                let (value, damage) = read::candidate(store, &root_name(seq, p, i))?;
                if damage != Damage::Missing {
                    bad = true;
                }
                if let Some(raw) = value
                    && let Ok(d) = Self::parse(owner, seq, p, &raw)
                {
                    return Ok(Some(d));
                }
            }
            if bad {
                return Err(invalid("all protection heads damaged"));
            }
        }
        Ok(None)
    }
    pub fn find(store: &dyn ReadStore, owner: &ViewKey, pin: Snapshot) -> Result<Option<Self>> {
        // Always check the requested head directly, even if a listing is stale.
        if let Some(dir) = Self::at(store, owner, pin.sequence)? {
            if dir.head != pin {
                return Err(invalid("unrelated protection head"));
            }
            return Ok(Some(dir));
        }
        let hint = store.last_protection()?;
        if hint > 0 && hint < pin.sequence {
            return Self::at(store, owner, hint)?
                .map(Some)
                .ok_or_else(|| invalid("missing advertised protection"));
        }
        if hint == 0 && !enabled(store)? {
            return Ok(None);
        }
        for n in (1..pin.sequence).rev() {
            if let Some(dir) = Self::at(store, owner, n)? {
                return Ok(Some(dir));
            }
        }
        Ok(None)
    }
}

/// Bounded page decoding for incremental operations and one-object restores.
/// Keep addresses for cycle detection, but release each descriptor page.
pub(super) struct Pages<'a> {
    store: &'a dyn ReadStore,
    owner: &'a ViewKey,
    tail: Id,
    level: Parity,
    seen: BTreeSet<Id>,
}
pub(super) struct Page {
    pub id: Id,
    pub size: usize,
    pub groups: Vec<Group>,
}
impl Directory {
    pub fn pages<'a>(&self, store: &'a dyn ReadStore, owner: &'a ViewKey) -> Pages<'a> {
        Pages {
            store,
            owner,
            tail: self.tail,
            level: self.level,
            seen: BTreeSet::new(),
        }
    }
    /// Locate the directory for a targeted read, without retaining its entire index.
    pub fn for_read(store: &dyn ReadStore, owner: &ViewKey, pin: Snapshot) -> Result<Option<Self>> {
        let at = Self::find(store, owner, pin)?;
        if at.as_ref().is_some_and(|d| d.head == pin) {
            return Ok(at);
        }
        let hint = store.last_protection()?;
        if hint > pin.sequence
            && let Some(later) = Self::at(store, owner, hint)?
        {
            let name = commit_name(pin.sequence);
            if let Some(g) = later.group_for(store, owner, &name)?
                && g.objects()
                    .any(|o| o.name == name && o.digest == pin.digest)
            {
                return Ok(Some(later));
            }
        }
        Ok(at)
    }
    pub fn group_for(
        &self,
        store: &dyn ReadStore,
        owner: &ViewKey,
        name: &str,
    ) -> Result<Option<Group>> {
        for page in self.pages(store, owner) {
            for group in page?.groups {
                if group.objects().any(|o| o.name == name) {
                    return Ok(Some(group));
                }
            }
        }
        Ok(None)
    }
}
impl Pages<'_> {
    fn decode(&mut self) -> Result<Page> {
        let id = self.tail;
        if !self.seen.insert(id) {
            return Err(invalid("cyclic protection catalog"));
        }
        let (raw, plain) = read_page(self.store, self.owner, &id)?;
        let [prev, mut data] = decode(&plain, 47)?;
        self.tail = array(prev)?;
        if data.is_empty() || data.len() > PAGE_LIMIT {
            return Err(invalid("invalid protection page length"));
        }
        let mut groups = Vec::new();
        while !data.is_empty() {
            let group = parse_group(&mut data)?;
            if group.parity.len() < self.level.shards(group.units.len())? {
                return Err(invalid("underprotected group"));
            }
            groups.push(group);
        }
        Ok(Page {
            id,
            size: raw.len(),
            groups,
        })
    }
}
impl Iterator for Pages<'_> {
    type Item = Result<Page>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.tail == [0; 32] {
            return None;
        }
        let result = self.decode();
        if result.is_err() {
            self.tail = [0; 32];
        }
        Some(result)
    }
}

pub(super) struct Catalog {
    pub dir: Directory,
    pub pages: Vec<(Id, usize)>,
    pub offsets: Vec<usize>,
    pub groups: Vec<Group>,
    pub members: BTreeMap<String, usize>,
}

pub(super) fn page_id(owner: &ViewKey, bytes: &[u8]) -> Result<Id> {
    hash(bytes, Some(owner.derive(b"PRTYID01")?.as_ref()))
}
pub(super) fn page_aad(owner: &ViewKey, id: &Id) -> Vec<u8> {
    encode(46, &[&owner.repository, id])
}
pub(super) fn decrypt(owner: &ViewKey, id: &Id, bytes: &[u8]) -> Result<Plain> {
    if bytes.len() > PAGE_LIMIT + 128 {
        return Err(invalid("oversized protection page"));
    }
    let plain = crypto::open(&*owner.derive(b"PRTYPG01")?, &page_aad(owner, id), bytes)?;
    if page_id(owner, &plain)? != *id {
        return Err(invalid("protection page mismatch"));
    }
    Ok(plain)
}

pub(super) fn read_page(
    store: &dyn ReadStore,
    owner: &ViewKey,
    id: &Id,
) -> Result<(Vec<u8>, Plain)> {
    for i in 0..COPIES {
        if let Some(raw) = read::candidate(store, &page_name(id, i)?)?.0
            && let Ok(plain) = decrypt(owner, id, &raw)
        {
            return Ok((raw, plain));
        }
    }
    Err(invalid("no intact protection page"))
}
impl Catalog {
    pub fn load(store: &dyn ReadStore, owner: &ViewKey, dir: Directory) -> Result<Self> {
        let mut pages = Vec::new();
        let mut offsets = Vec::new();
        let mut groups = Vec::new();
        let mut members = BTreeMap::new();
        for page in dir.pages(store, owner) {
            let page = page?;
            pages.push((page.id, page.size));
            offsets.push(groups.len());
            for group in page.groups {
                for obj in group.objects() {
                    if members.insert(obj.name.clone(), groups.len()).is_some() {
                        return Err(invalid("duplicate protected object"));
                    }
                }
                groups.push(group);
            }
        }
        let catalog = Self {
            dir,
            pages,
            offsets,
            groups,
            members,
        };
        if catalog
            .member(&commit_name(catalog.dir.head.sequence))
            .is_none_or(|(_, obj)| obj.digest != catalog.dir.head.digest)
        {
            return Err(invalid("protection head missing from catalog"));
        }
        Ok(catalog)
    }
    pub fn find(store: &dyn ReadStore, owner: &ViewKey, pin: Snapshot) -> Result<Option<Self>> {
        Directory::find(store, owner, pin)?
            .map(|dir| Self::load(store, owner, dir))
            .transpose()
    }
    /// A later signed catalog can supply bytes for a trusted historical pin.
    /// Its directory is never published to a destination at the older pin.
    pub fn later(store: &dyn ReadStore, owner: &ViewKey, pin: Snapshot) -> Result<Option<Self>> {
        let n = store.last_protection()?;
        if n <= pin.sequence {
            return Ok(None);
        }
        let Some(dir) = Directory::at(store, owner, n)? else {
            return Ok(None);
        };
        let c = Self::load(store, owner, dir)?;
        Ok(c.member(&commit_name(pin.sequence))
            .is_some_and(|(_, o)| o.digest == pin.digest)
            .then_some(c))
    }
    pub fn for_restore(
        store: &dyn ReadStore,
        owner: &ViewKey,
        pin: Snapshot,
    ) -> Result<Option<Self>> {
        let at = Self::find(store, owner, pin)?;
        if at.as_ref().is_some_and(|c| c.dir.head == pin) {
            return Ok(at);
        }
        match Self::later(store, owner, pin) {
            Ok(c) => Ok(c.or(at)),
            Err(_) if at.is_some() => Ok(at),
            Err(e) => Err(e),
        }
    }
    pub fn member(&self, name: &str) -> Option<(&Group, &Object)> {
        let group = &self.groups[*self.members.get(name)?];
        group.objects().find(|o| o.name == name).map(|o| (group, o))
    }
}

/// Each page describes whole groups. Appending a new page leaves the
/// immutable chain already covering older publications untouched.
pub(super) fn pages(
    groups: &[Group],
    mut prev: Id,
    mut emit: impl FnMut(&[u8]) -> Result<Id>,
) -> Result<Id> {
    let mut data = Vec::new();
    for g in groups {
        let mut row = vec![g.units.len() as u8, g.parity.len() as u8];
        for u in &g.units {
            row.push(u.len() as u8);
            for o in u {
                row.push(o.name.len() as u8);
                row.extend(o.name.as_bytes());
                row.extend(o.digest);
                row.extend((o.size as u32).to_be_bytes());
            }
        }
        for d in &g.parity {
            row.extend(d);
        }
        if data.len() + row.len() > PAGE_LIMIT {
            prev = emit(&encode(47, &[&prev, &data]))?;
            data.clear();
        }
        data.extend(row);
    }
    if !data.is_empty() {
        prev = emit(&encode(47, &[&prev, &data]))?;
    }
    Ok(prev)
}
fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let (a, b) = data
        .split_at_checked(len)
        .ok_or_else(|| invalid("short parity descriptor"))?;
    *data = b;
    Ok(a)
}
fn number(data: &mut &[u8]) -> Result<usize> {
    Ok(take(data, 1)?[0] as usize)
}
fn parse_group(data: &mut &[u8]) -> Result<Group> {
    let n = number(data)?;
    let m = number(data)?;
    if !(1..=20).contains(&n) || !(1..=Parity::Twenty.shards(n)?).contains(&m) {
        return Err(invalid("invalid group dimensions"));
    }
    let mut g = Group::default();
    for _ in 0..n {
        let count = number(data)?;
        if !(1..=8).contains(&count) {
            return Err(invalid("invalid virtual unit"));
        }
        let mut unit = Vec::new();
        for _ in 0..count {
            let len = number(data)?;
            let name = std::str::from_utf8(take(data, len)?)
                .map_err(|_| invalid("invalid protected name"))?;
            disk::check_name(name)?;
            match name.as_bytes()[0] {
                b'c' => {
                    repository::sequence(name)?;
                }
                b'p' | b'o' | b'g'
                    if len == 65 && name.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) => {}
                _ => return Err(invalid("invalid protected object kind")),
            }
            let digest = array(take(data, 32)?)?;
            let size = u32::from_be_bytes(array(take(data, 4)?)?) as usize;
            if !(1..=MAX_OBJECT).contains(&size)
                || (name.starts_with('o') && file::object(&digest) != name)
            {
                return Err(invalid("invalid protected length or address"));
            }
            unit.push(Object {
                name: name.to_owned(),
                digest,
                size,
            });
        }
        if length(&unit) > MAX_OBJECT {
            return Err(invalid("oversized virtual unit"));
        }
        g.units.push(unit);
    }
    for _ in 0..m {
        g.parity.push(array(take(data, 32)?)?);
    }
    Ok(g)
}
