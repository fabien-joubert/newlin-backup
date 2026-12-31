use crate::{
    crypto::*,
    record::{array, encode},
    repository::publish,
    *,
};
use libsodium_rs::utils::bin2hex;
use zeroize::Zeroizing;

mod layout;
use layout::FANOUT;
pub(crate) use layout::{ENTRY, WIDTH, end};
const _: () = assert!(layout::MAX_BLOCK == codec::MAX as u64);

pub(crate) const BLOCK: u16 = 7;
pub(crate) const MANIFEST: u16 = 8;
pub(crate) const PAGE: u16 = 11;
pub(crate) fn name(id: &Id) -> String {
    format!("p{}", bin2hex(id))
}
pub(crate) fn digest(reference: &[u8]) -> Result<Id> {
    if reference.len() != WIDTH {
        return Err(invalid("invalid reference"));
    }
    array(&reference[..32])
}
// A version is an opaque lookup handle, never an integrity proof.
// Keep manifests in the same pack close in the ordered index. Verification
// always checks the full, independent 256-bit digest from the signed tree.
pub(crate) fn version(reference: &[u8]) -> Result<Id> {
    let mut id = digest(reference)?;
    id[..4].copy_from_slice(&reference[32..36]);
    Ok(id)
}
pub(crate) struct Pack {
    id: Id,
    data: Vec<u8>,
    inventory: Vec<u8>,
    last: Option<Id>,
}
impl Pack {
    pub fn new() -> Self {
        Self {
            id: random_id(),
            data: Vec::new(),
            inventory: Vec::new(),
            last: None,
        }
    }
    pub fn flush(&mut self, store: &impl WriteStore) -> Result<()> {
        if !self.data.is_empty() {
            publish(store, &name(&self.id), &self.data)?;
            let digest = hash(&self.data, None)?;
            self.track(store, self.id, digest, self.data.len())?;
            self.data.clear();
            self.id = random_id();
        }
        Ok(())
    }
    fn track(&mut self, store: &impl WriteStore, id: Id, digest: Id, size: usize) -> Result<()> {
        if self.inventory.is_empty() {
            self.inventory.extend([0; 32])
        }
        if self.inventory.len() >= 64 * 1024 {
            let previous = file::put(store, &self.inventory)?;
            self.inventory.clear();
            self.inventory.extend(previous);
        }
        self.inventory.extend(id);
        self.inventory.extend(digest);
        self.inventory.extend((size as u64).to_be_bytes());
        self.last = Some(id);
        Ok(())
    }
    pub fn adopt(&mut self, store: &impl WriteStore, r: &[u8]) -> Result<()> {
        let id = Reference::parse(r)?.id;
        if self.last != Some(id) {
            let data = repository::required(store, &name(&id))?;
            self.track(store, id, hash(&data, None)?, data.len())?;
        }
        Ok(())
    }
    pub fn inventory(self) -> Vec<u8> {
        self.inventory
    }
    pub fn append(&mut self, store: &impl WriteStore, segment: Segment) -> Result<Plain> {
        let Segment { bytes, key } = segment;
        if bytes.len() > MAX_OBJECT {
            return Err(invalid("segment size limit"));
        }
        if self.data.len() + bytes.len() > MAX_OBJECT {
            self.flush(store)?
        }
        let mut r = Zeroizing::new(Vec::with_capacity(WIDTH));
        r.extend(hash(&bytes, None)?);
        r.extend(self.id);
        r.extend((self.data.len() as u64).to_be_bytes());
        r.extend((bytes.len() as u64).to_be_bytes());
        r.extend_from_slice(key.as_ref());
        self.data.extend(bytes);
        Ok(r)
    }
}
pub(crate) struct Segment {
    bytes: Vec<u8>,
    key: Key,
}
impl Segment {
    pub fn new(repo: &Id, kind: u16, plain: &[u8]) -> Result<Self> {
        let key = Zeroizing::new(random_id());
        let bytes = seal(&key, &encode(kind, &[repo]), plain)?;
        Ok(Self { bytes, key })
    }
}

pub(crate) fn read(
    store: &impl ReadStore,
    repo: &Id,
    kind: u16,
    r: &[u8],
    pending: Option<&Pack>,
) -> Result<Plain> {
    let part = Reference::parse(r)?;
    if let Some(p) = pending.filter(|p| p.id == part.id) {
        let data = p
            .data
            .get(part.offset..part.offset + part.len)
            .ok_or_else(|| invalid("missing staged block"))?;
        part.unseal(repo, kind, data)
    } else {
        let name = name(&part.id);
        let bytes = store.range(&name, part.offset, part.len)?;
        part.unseal(repo, kind, &bytes).or_else(|error| {
            let repaired = store.repair_range(&name, part.offset, part.len, error)?;
            part.unseal(repo, kind, &repaired)
        })
    }
}
pub(crate) struct Reference<'a> {
    pub id: Id,
    pub offset: usize,
    pub len: usize,
    digest: Id,
    secret: &'a Id,
}
impl<'a> Reference<'a> {
    pub fn parse(r: &'a [u8]) -> Result<Self> {
        let digest = digest(r)?;
        let off = u64::from_be_bytes(array(&r[64..72])?);
        let len = u64::from_be_bytes(array(&r[72..80])?);
        if len < 40 || off.checked_add(len).is_none_or(|n| n > MAX_OBJECT as u64) {
            return Err(invalid("invalid extent"));
        }
        Ok(Self {
            digest,
            id: array(&r[32..64])?,
            offset: off as usize,
            len: len as usize,
            secret: r[80..]
                .try_into()
                .map_err(|_| invalid("invalid segment key"))?,
        })
    }
    pub fn unseal(&self, repo: &Id, kind: u16, bytes: &[u8]) -> Result<Plain> {
        if bytes.len() != self.len || hash(bytes, None)? != self.digest {
            return Err(invalid("segment digest mismatch"));
        }
        open(self.secret, &encode(kind, &[repo]), bytes)
    }
}

// Small manifests inline their references. Large streams spill encrypted pages
// from bottom to top, retaining at most one unfinished page per level.
#[derive(Default)]
pub(crate) struct Parts(Vec<Plain>, u64);
impl Parts {
    pub fn push(
        &mut self,
        store: &impl WriteStore,
        pack: &mut Pack,
        repo: &Id,
        mut r: Plain,
        len: u64,
    ) -> Result<()> {
        self.1 = self
            .1
            .checked_add(len)
            .ok_or_else(|| invalid("size overflow"))?;
        for depth in 0..=8 {
            if depth == self.0.len() {
                self.0.push(Zeroizing::new(vec![]))
            }
            self.0[depth].extend(self.1.to_be_bytes());
            self.0[depth].extend_from_slice(&r);
            if self.0[depth].len() < FANOUT * ENTRY {
                return Ok(());
            }
            let page = std::mem::take(&mut self.0[depth]);
            r = pack.append(store, Segment::new(repo, PAGE, &page)?)?;
        }
        Err(invalid("manifest depth exceeded"))
    }
    pub fn finish(
        mut self,
        store: &impl WriteStore,
        pack: &mut Pack,
        repo: &Id,
    ) -> Result<(u8, Plain)> {
        let mut tail = Zeroizing::new(vec![]);
        let depth = self.0.len().saturating_sub(1);
        for (i, page) in self.0.iter_mut().enumerate() {
            if !tail.is_empty() {
                page.extend(self.1.to_be_bytes());
                page.extend_from_slice(&tail);
            }
            tail = if i == depth || page.is_empty() {
                std::mem::take(page)
            } else {
                pack.append(store, Segment::new(repo, PAGE, page)?)?
            };
        }
        Ok((depth as u8, tail))
    }
}
pub(crate) fn entries(refs: &[u8], depth: u8, bounds: (u64, u64)) -> Result<&[[u8; ENTRY]]> {
    layout::entries(refs, depth, bounds).map_err(invalid)
}
pub(crate) fn walk(
    store: &impl ReadStore,
    repo: &Id,
    depth: u8,
    refs: &[u8],
    bounds: (u64, u64),
    visit: &mut impl FnMut(&[u8], u64) -> Result<()>,
) -> Result<()> {
    walk_from(store, repo, depth, refs, bounds, 0, visit)
}
pub(crate) fn walk_from(
    store: &impl ReadStore,
    repo: &Id,
    depth: u8,
    refs: &[u8],
    bounds: (u64, u64),
    after: u64,
    visit: &mut impl FnMut(&[u8], u64) -> Result<()>,
) -> Result<()> {
    walk_extents(
        store,
        repo,
        depth,
        refs,
        bounds,
        after,
        &mut |part, start, end| visit(part, end - start),
    )
}

// Keep absolute endpoints across page and stripe boundaries. A full restore
// checks them a second time in delivery order, after parallel decoding.
pub(crate) fn walk_extents(
    store: &impl ReadStore,
    repo: &Id,
    depth: u8,
    refs: &[u8],
    bounds: (u64, u64),
    after: u64,
    visit: &mut impl FnMut(&[u8], u64, u64) -> Result<()>,
) -> Result<()> {
    let mut start = bounds.0;
    for row in entries(refs, depth, bounds)? {
        let r = &row[8..];
        let limit = end(row);
        if limit <= after {
            start = limit;
            continue;
        }
        if depth == 0 {
            visit(r, start, limit)?
        } else {
            let page = read(store, repo, PAGE, r, None)?;
            walk_extents(store, repo, depth - 1, &page, (start, limit), after, visit)?;
        }
        start = limit;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, sync::Mutex};
    #[derive(Default)]
    struct Ram(Mutex<HashMap<String, Vec<u8>>>);
    impl WriteStore for Ram {
        fn is_empty(&self) -> Result<bool> {
            Ok(true)
        }
        fn create(&self, key: &str, b: &[u8]) -> Result<()> {
            assert!(
                self.0
                    .lock()
                    .unwrap()
                    .insert(key.into(), b.to_vec())
                    .is_none()
            );
            Ok(())
        }
    }
    impl ReadStore for Ram {
        fn location(&self) -> Result<Id> {
            Ok([1; 32])
        }
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }

        fn range(&self, key: &str, a: usize, n: usize) -> Result<Vec<u8>> {
            Ok(self.0.lock().unwrap()[key][a..a + n].to_vec())
        }
    }
    #[test]
    fn restore_across_pages_stripes_and_short_writes() -> Result<()> {
        #[derive(Default)]
        struct Destination {
            bytes: Vec<u8>,
            flushes: usize,
            fail_flush: bool,
        }
        impl io::Write for Destination {
            fn write(&mut self, data: &[u8]) -> Result<usize> {
                let n = data.len().min(137);
                self.bytes.extend_from_slice(&data[..n]);
                Ok(n)
            }
            fn flush(&mut self) -> Result<()> {
                self.flushes += 1;
                if self.fail_flush {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                Ok(())
            }
        }

        init()?;
        let repo = random_id();
        let store = Ram::default();
        let mut writer = Pack::new();
        let mut parts = Parts::default();
        // Two shared references, 513 logical blocks, two pages and a final
        // one-block stripe. Exceed the threshold for actual parallel reads.
        let mut shared = Vec::new();
        for value in [0x00, 0xff] {
            let bytes = codec::compress(&mut None, &[value; 8192])?;
            shared.push(writer.append(&store, Segment::new(&repo, BLOCK, &bytes)?)?);
        }
        let mut saved = Vec::new();
        for i in 0..=FANOUT {
            let part = shared[i % 2].clone();
            parts.push(&store, &mut writer, &repo, part, 8192)?;
            saved.extend([if i % 2 == 0 { 0x00 } else { 0xff }; 8192]);
        }
        let (depth, refs) = parts.finish(&store, &mut writer, &repo)?;
        assert_eq!(depth, 1);
        let size = (saved.len() as u64).to_be_bytes();
        let expected = Digest::of(&saved)?.0;
        for (workers, wrong_digest, fail_flush) in [
            (1, false, false),
            (4, false, false),
            (4, true, false),
            (4, false, true),
        ] {
            let mut digest = expected;
            if wrong_digest {
                digest[31] ^= 1;
            }
            let raw = encode(9, &[&[], &[], &size, &digest, &[depth], &refs]);
            let cap = writer.append(&store, Segment::new(&repo, MANIFEST, &raw)?)?;
            writer.flush(&store)?;
            let mut dest = Destination {
                fail_flush,
                ..Destination::default()
            };
            let mut observed = 0;
            let result = file::restore(
                &store,
                &repo,
                version(&cap)?,
                &cap,
                &mut dest,
                Parallelism {
                    workers,
                    ..Parallelism::default()
                },
                |part, bytes| {
                    assert_eq!(part, shared[observed % 2].as_slice());
                    assert_eq!(bytes, &saved[observed * 8192..(observed + 1) * 8192]);
                    observed += 1;
                    Ok(())
                },
            );
            assert_eq!(observed, FANOUT + 1);
            assert_eq!(dest.bytes, saved);
            assert_eq!(dest.flushes, usize::from(!wrong_digest));
            let error = result.err().map(|e| e.kind());
            assert_eq!(
                error,
                if wrong_digest {
                    Some(io::ErrorKind::InvalidData)
                } else if fail_flush {
                    Some(io::ErrorKind::BrokenPipe)
                } else {
                    None
                }
            );
        }
        Ok(())
    }

    #[test]
    fn large_manifest_boundaries() -> Result<()> {
        init()?;
        let repo = random_id();
        let store = Ram::default();
        for n in [FANOUT - 1, FANOUT, FANOUT + 1, FANOUT * FANOUT + 17] {
            let mut writer = Pack::new();
            let mut parts = Parts::default();
            for i in 0..n {
                let mut reference = Zeroizing::new(vec![0; WIDTH]);
                reference[..8].copy_from_slice(&(i as u64).to_be_bytes());
                parts.push(&store, &mut writer, &repo, reference, 1)?;
            }
            let (depth, refs) = parts.finish(&store, &mut writer, &repo)?;
            writer.flush(&store)?;
            let mut seen = 0u64;
            walk(
                &store,
                &repo,
                depth,
                &refs,
                (0, n as u64),
                &mut |part, len| {
                    assert_eq!(len, 1);
                    assert_eq!(seen.to_be_bytes(), &part[..8]);
                    seen += 1;
                    Ok(())
                },
            )?;
            assert_eq!(seen, n as u64);
        }
        // Worst case for a file over 100 TiB at the minimum cut size.
        let bytes = 101u64 << 40;
        let blocks = bytes.div_ceil(256 * 1024);
        assert!(blocks > 100_000_000);
        assert!(blocks < (FANOUT as u64).pow(4));
        assert_eq!(u64::from_be_bytes(bytes.to_be_bytes()), bytes);
        Ok(())
    }
}
