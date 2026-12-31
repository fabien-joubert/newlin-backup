//! Single-writer, then single-reader queues for deferred siblings and renamed
//! directories. All live ancestor queues share one admission budget.
use super::*;
use std::{
    cell::Cell,
    collections::VecDeque,
    io::{BufReader, BufWriter, Read, Write},
    rc::Rc,
};
use zeroize::Zeroizing;

#[derive(Clone)]
pub(super) struct Budget {
    free: Rc<Cell<usize>>,
    temporary: bool,
    repository: Option<PathBuf>,
}
impl Budget {
    pub fn new(limit: usize, temporary: bool, repository: Option<&Path>) -> Self {
        Self {
            free: Rc::new(Cell::new(limit)),
            temporary,
            repository: repository.map(Path::to_owned),
        }
    }
    pub fn queue(&self) -> Queue {
        Queue {
            budget: self.clone(),
            memory: VecDeque::new(),
            spill: None,
            used: 0,
        }
    }
}
type Bytes = Zeroizing<Vec<u8>>;
pub(super) struct Queue {
    budget: Budget,
    memory: VecDeque<Bytes>,
    used: usize,
    spill: Option<Spill>,
}
impl Drop for Queue {
    fn drop(&mut self) {
        self.budget.free.set(self.budget.free.get() + self.used);
    }
}
impl Queue {
    pub fn push(&mut self, data: Vec<u8>) -> Result<()> {
        let data = Zeroizing::new(data);
        let cost = data.capacity() + 2 * size_of::<Bytes>();
        if self.spill.is_none() && cost <= self.budget.free.get() {
            self.used += cost;
            self.budget.free.set(self.budget.free.get() - cost);
            self.memory.push_back(data);
            return Ok(());
        }
        if self.spill.is_none() {
            if !self.budget.temporary {
                return Err(io::Error::other(
                    "insufficient memory for pending name changes, enable encrypted temporary storage or increase the budget",
                ));
            }
            let mut file = Spill::new(self.budget.repository.as_deref())?;
            for item in std::mem::take(&mut self.memory) {
                file.write(&item)?;
            }
            self.budget.free.set(self.budget.free.get() + self.used);
            self.used = 0;
            self.spill = Some(file);
        }
        self.spill.as_mut().unwrap().write(&data)
    }
    pub fn next(&mut self) -> Result<Option<Bytes>> {
        if let Some(spill) = &mut self.spill {
            return spill.next();
        }
        Ok(self.memory.pop_front())
    }
}

struct Spill {
    path: PathBuf,
    key: crypto::Key,
    out: Option<BufWriter<File>>,
    input: Option<BufReader<File>>,
    count: u64,
    read: u64,
}
impl Drop for Spill {
    fn drop(&mut self) {
        drop(self.out.take());
        drop(self.input.take());
        let _ = fs::remove_file(&self.path);
    }
}
impl Spill {
    fn new(repository: Option<&Path>) -> Result<Self> {
        let dir = std::env::temp_dir().canonicalize()?;
        if repository.is_some_and(|p| dir.starts_with(p)) {
            return Err(invalid("temporary storage inside repository"));
        }
        let path = dir.join(format!(
            "steady-{}.names",
            libsodium_rs::utils::bin2hex(&crypto::random_id())
        ));
        let mut opts = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.create_new(true).write(true).open(&path)?;
        Ok(Self {
            path,
            key: Zeroizing::new(crypto::random_id()),
            out: Some(BufWriter::new(file)),
            input: None,
            count: 0,
            read: 0,
        })
    }
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let cipher = crypto::seal(&self.key, &self.count.to_be_bytes(), bytes)?;
        let out = self
            .out
            .as_mut()
            .ok_or_else(|| invalid("closed name queue"))?;
        out.write_all(
            &u32::try_from(cipher.len())
                .map_err(|_| invalid("name record too long"))?
                .to_be_bytes(),
        )?;
        out.write_all(&cipher)?;
        self.count += 1;
        Ok(())
    }
    fn next(&mut self) -> Result<Option<Bytes>> {
        if let Some(mut out) = self.out.take() {
            out.flush()?;
            drop(out);
            self.input = Some(BufReader::new(File::open(&self.path)?));
        }
        if self.read == self.count {
            return Ok(None);
        }
        let input = self.input.as_mut().unwrap();
        let mut n = [0; 4];
        input.read_exact(&mut n)?;
        let size = u32::from_be_bytes(n) as usize;
        if size > 128 * 1024 {
            return Err(invalid("oversized name record"));
        }
        let mut cipher = vec![0; size];
        input.read_exact(&mut cipher)?;
        let record = crypto::open(&self.key, &self.read.to_be_bytes(), &cipher)?;
        self.read += 1;
        Ok(Some(record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_fifo_checks_position_and_bounds_memory() -> Result<()> {
        crypto::init()?;
        let budget = Budget::new(1024, true, None);
        let mut q = budget.queue();
        for n in 0..400u64 {
            q.push(n.to_be_bytes().to_vec())?;
        }
        let path = q.spill.as_ref().unwrap().path.clone();
        for n in 0..400u64 {
            assert_eq!(q.next()?.unwrap().as_slice(), n.to_be_bytes());
        }
        assert!(q.next()?.is_none());
        drop(q);
        assert!(!path.exists());
        let mut q = budget.queue();
        q.push(vec![42; 2048])?;
        let spill = q.spill.as_mut().unwrap();
        spill.out.as_mut().unwrap().flush()?;
        let mut data = fs::read(&spill.path)?;
        assert!(!data.windows(64).any(|s| s == [42; 64]));
        data[50] ^= 1;
        fs::write(&spill.path, data)?;
        assert_eq!(q.next().unwrap_err().kind(), io::ErrorKind::InvalidData);
        let mut q = Budget::new(1024, false, None).queue();
        assert!(q.push(vec![0; 2048]).is_err());
        Ok(())
    }
}
