use super::*;
static PRODUCTS: weights::Products = weights::products_table();

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Object {
    pub name: String,
    pub digest: Id,
    pub size: usize,
}
impl Object {
    pub fn valid(&self, bytes: &[u8]) -> Result<bool> {
        Ok(bytes.len() == self.size && hash(bytes, None)? == self.digest)
    }
    pub fn read(&self, store: &dyn ReadStore) -> Result<Vec<u8>> {
        let bytes = store
            .get(&self.name)?
            .ok_or_else(|| invalid("missing protected object"))?;
        if !self.valid(&bytes)? {
            return Err(invalid("protected object mismatch"));
        }
        Ok(bytes)
    }
}
pub(super) type Unit = Vec<Object>;
pub(super) fn length(unit: &Unit) -> usize {
    unit.iter().map(|o| o.size).sum()
}

#[derive(Default)]
pub(super) struct Group {
    pub units: Vec<Unit>,
    pub parity: Vec<Id>,
}

impl Group {
    pub fn width(&self) -> usize {
        self.units.iter().map(length).max().unwrap_or(0)
    }
    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.units.iter().flatten()
    }
    pub fn check_shards(&self) -> impl Iterator<Item = Object> + '_ {
        let size = self.width();
        self.parity.iter().map(move |digest| Object {
            name: parity_name(digest),
            size,
            digest: *digest,
        })
    }
    // The first n rows of the systematic code are the identity. Generate
    // columns incrementally so at most four full parity outputs are live.
    pub fn generate(
        &self,
        m: usize,
        mut load: impl FnMut(&Object) -> Result<Vec<u8>>,
    ) -> Result<Vec<Vec<u8>>> {
        let n = self.units.len();
        let width = self.width();
        if n == 0 || n > 20 || m == 0 || m > 4 {
            return Err(codec_error());
        }
        // Interpolate at the check positions from the identity rows 0..n.
        // Unwritten suffixes of short units contribute zero to every output.
        let positions: Vec<_> = (0..n as u8).collect();
        let coefficients = (0..m)
            .map(|i| weights::row(n, m, n + i, &positions).ok_or_else(codec_error))
            .collect::<Result<Vec<_>>>()?;
        let mut output = vec![vec![0; width]; m];
        for (i, unit) in self.units.iter().enumerate() {
            let mut start = 0;
            for object in unit {
                let input = load(object)?;
                if input.len() != object.size {
                    return Err(invalid("unexpected protection input length"));
                }
                let end = start + object.size;
                for (buf, row) in output.iter_mut().zip(&coefficients) {
                    weights::mul_slice_xor(&PRODUCTS, &mut buf[start..end], &input, row[i])
                        .ok_or_else(codec_error)?;
                }
                start = end;
            }
        }
        Ok(output)
    }

    /// Interpolate the requested data position from the first n complete
    /// survivors. Stream one stored object at a time into the output unit.
    pub fn recover(
        &self,
        wanted: &Object,
        mut load: impl FnMut(&Object) -> Result<Option<Vec<u8>>>,
    ) -> Result<Vec<u8>> {
        let n = self.units.len();
        let row = self
            .units
            .iter()
            .position(|u| u.contains(wanted))
            .ok_or_else(|| invalid("unknown parity member"))?;
        let checks: Vec<_> = self.check_shards().map(|o| vec![o]).collect();
        let units: Vec<_> = self.units.iter().chain(&checks).collect();
        let mut positions = Vec::with_capacity(n);
        for (i, u) in units.iter().enumerate() {
            let mut good = i != row;
            if good {
                for o in u.iter() {
                    if load(o)?.is_none() {
                        good = false;
                    }
                }
            }
            // Still inspect all positions so damage reporting is unchanged.
            if good && positions.len() < n {
                positions.push(i as u8);
            }
        }
        let coefficients =
            weights::row(n, checks.len(), row, &positions).ok_or_else(codec_error)?;
        let mut bytes = vec![0; self.width()];
        for (&position, coefficient) in positions.iter().zip(coefficients) {
            let unit = units[position as usize];
            let mut start = 0;
            for object in unit.iter() {
                let input = load(object)?.ok_or_else(|| invalid("parity source changed"))?;
                let end = start + object.size;
                if input.len() != object.size {
                    return Err(invalid("unexpected recovery input length"));
                }
                weights::mul_slice_xor(&PRODUCTS, &mut bytes[start..end], &input, coefficient)
                    .ok_or_else(codec_error)?;
                start = end;
            }
        }
        let offset: usize = self.units[row]
            .iter()
            .take_while(|o| *o != wanted)
            .map(|o| o.size)
            .sum();
        let result = bytes[offset..offset + wanted.size].to_vec();
        if !wanted.valid(&result)? {
            return Err(invalid("reconstruction digest mismatch"));
        }
        Ok(result)
    }
}
fn codec_error() -> io::Error {
    invalid("insufficient or inconsistent parity shards")
}
pub(super) fn parity_name(digest: &Id) -> String {
    format!("y{}", bin2hex(digest))
}

/// Keep packs whole. For numerous tiny metadata objects, combine up to
/// eight adjacent objects into one virtual input, never splitting an object.
pub(super) fn group(objects: Vec<Object>) -> Vec<Group> {
    let (packs, mut small): (Vec<_>, Vec<_>) =
        objects.into_iter().partition(|o| o.name.starts_with('p'));
    let mut groups = Vec::new();
    let mut append = |mut units: Vec<Unit>| {
        units.sort_by_key(|u| std::cmp::Reverse(length(u)));
        let mut current = Group::default();
        for unit in units {
            current.units.push(unit);
            if current.units.len() == 20 {
                groups.push(std::mem::take(&mut current));
            }
        }
        if !current.units.is_empty() {
            groups.push(current);
        }
    };
    append(packs.into_iter().map(|o| vec![o]).collect());
    small.sort_by_key(|o| o.size);
    let mut units = Vec::new();
    let max = small.len().div_ceil(20).min(8);
    let mut unit = Vec::new();
    for o in small {
        if !unit.is_empty() && (unit.len() >= max || length(&unit) + o.size > 65536) {
            units.push(std::mem::take(&mut unit));
        }
        unit.push(o);
    }
    if !unit.is_empty() {
        units.push(unit);
    }
    append(units);
    groups
}

#[cfg(test)]
#[path = "erasure_tests.rs"]
mod erasure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_format_3_vectors_encode_and_recover() -> Result<()> {
        crypto::init()?;
        let oracle = weights::tests::Reference::new();
        let mut reference = include_bytes!("../../tests/fixtures/rs8-v1.bin").as_slice();
        for n in 1usize..=20 {
            let width = n + 256;
            let mut group = Group::default();
            let mut data = BTreeMap::new();
            for i in 0..n {
                // A basis vector exposes every coefficient. Each remaining
                // row visits all byte values, in a different permutation.
                let mut input = vec![0; n];
                input[i] = 1;
                input.extend((0..256).map(|b| ((b * (2 * i + 1) + i * 31) % 256) as u8));
                let name = format!("p{i}");
                group.units.push(vec![Object {
                    name: name.clone(),
                    size: width,
                    digest: hash(&input, None)?,
                }]);
                data.insert(name, input);
            }
            let (rows, rest) = reference.split_at(width * Parity::Twenty.shards(n)?);
            reference = rest;
            let xs: Vec<_> = (0..n as u8).collect();
            for (i, expected) in rows.chunks_exact(width).enumerate() {
                let mut actual = vec![0; width];
                for (unit, c) in group.units.iter().zip(oracle.weights(&xs, (n + i) as u8)) {
                    for (dst, &x) in actual.iter_mut().zip(&data[&unit[0].name]) {
                        *dst ^= weights::tests::product(c, x);
                    }
                }
                assert_eq!(actual, expected, "independent V3 check n={n} row={i}");
            }
            for rate in LEVELS {
                let m = rate.shards(n)?;
                let encoded = group.generate(m, |o| Ok(data[&o.name].clone()))?;
                assert_eq!(encoded.concat(), rows[..m * width]);
                group.parity.clear();
                let mut survivors = data.clone();
                for row in rows.chunks_exact(width).take(m) {
                    let digest = hash(row, None)?;
                    group.parity.push(digest);
                    survivors.insert(parity_name(&digest), row.to_vec());
                }
                for unit in &group.units[..m] {
                    survivors.remove(&unit[0].name);
                }
                for unit in &group.units[..m] {
                    let raw = group.recover(&unit[0], |o| Ok(survivors.get(&o.name).cloned()))?;
                    assert_eq!(raw, data[&unit[0].name]);
                }
            }
        }
        assert!(reference.is_empty());
        Ok(())
    }

    #[test]
    fn maximum_odd_and_virtual_units() -> Result<()> {
        crypto::init()?;
        let bytes = vec![42; MAX_OBJECT];
        let object = Object {
            name: "p".into(),
            size: MAX_OBJECT,
            digest: hash(&bytes, None)?,
        };
        let short = Object {
            name: "o".into(),
            size: 3,
            digest: hash(b"abc", None)?,
        };
        let mut group = Group {
            units: vec![vec![object.clone()], vec![short.clone(), short.clone()]],
            parity: vec![],
        };
        let mut generated = group.generate(1, |o| {
            if o.name == "p" {
                Ok(bytes.clone())
            } else {
                Ok(b"abc".to_vec())
            }
        })?;
        let shard = generated.pop().unwrap();
        assert_eq!(shard.len(), MAX_OBJECT);
        group.parity.push(hash(&shard, None)?);
        let repaired = group.recover(&object, |o| {
            Ok(Some(if o.name == "o" {
                b"abc".to_vec()
            } else {
                shard.clone()
            }))
        })?;
        assert!(bytes == repaired);
        Ok(())
    }
    #[test]
    fn rates_and_erasures() -> Result<()> {
        crypto::init()?;
        for n in 1..=20 {
            let mut map = BTreeMap::new();
            let mut g = Group::default();
            for i in 0..n {
                let bytes = vec![i as u8; 7 + i];
                let o = Object {
                    name: format!("p{i}"),
                    digest: hash(&bytes, None)?,
                    size: bytes.len(),
                };
                map.insert(o.name.clone(), bytes);
                g.units.push(vec![o]);
            }
            for level in [
                Parity::Off,
                Parity::Five,
                Parity::Ten,
                Parity::Fifteen,
                Parity::Twenty,
            ] {
                let m = level.shards(n)?;
                assert_eq!(m, (n * level.percent() as usize).div_ceil(100));
                if m == 0 {
                    continue;
                }
                let checks = g.generate(m, |o| Ok(map[&o.name].clone()))?;
                for (i, buf) in checks.into_iter().enumerate() {
                    let digest = hash(&buf, None)?;
                    if i < g.parity.len() {
                        assert_eq!(g.parity[i], digest)
                    } else {
                        g.parity.push(digest);
                    }
                    map.insert(parity_name(&digest), buf);
                }
                let names: Vec<_> = g
                    .objects()
                    .cloned()
                    .chain(g.check_shards())
                    .map(|o| o.name)
                    .collect();
                for start in 0..n {
                    let wanted = &g.units[start][0];
                    let lost = &names[start..start + m];
                    let actual = g.recover(wanted, |o| {
                        Ok((!lost.contains(&o.name)).then(|| map[&o.name].clone()))
                    })?;
                    assert_eq!(actual, map[&wanted.name]);
                    let lost = &names[start..=start + m];
                    assert!(
                        g.recover(wanted, |o| Ok(
                            (!lost.contains(&o.name)).then(|| map[&o.name].clone())
                        ))
                        .is_err()
                    );
                }
            }
        }
        Ok(())
    }
}
