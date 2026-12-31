use std::{
    collections::BTreeMap,
    io::{ErrorKind, Result},
    sync::{Arc, Mutex},
};
use steady_backup::{backup::*, store::*, *};
#[derive(Clone, Default)]
pub struct Memory(pub Arc<Mutex<BTreeMap<String, Vec<u8>>>>);
impl WriteStore for Memory {
    fn is_empty(&self) -> Result<bool> {
        Ok(self.0.lock().unwrap().is_empty())
    }
    fn create(&self, key: &str, bytes: &[u8]) -> Result<()> {
        assert!(bytes.len() <= MAX_OBJECT);
        let mut map = self.0.lock().unwrap();
        if map.contains_key(key) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        map.insert(key.into(), bytes.to_vec());
        Ok(())
    }
}
impl ReadStore for Memory {
    fn last_protection(&self) -> Result<u64> {
        self.0
            .lock()
            .unwrap()
            .keys()
            .filter(|s| s.starts_with('q'))
            .map(|s| u64::from_str_radix(&s[1..17], 16).map_err(std::io::Error::other))
            .try_fold(0, |n, r| r.map(|v| n.max(v)))
    }
    fn last_publication(&self) -> Result<u64> {
        self.0
            .lock()
            .unwrap()
            .keys()
            .filter_map(|s| s.strip_prefix('c'))
            .map(|s| u64::from_str_radix(s, 16).map_err(std::io::Error::other))
            .try_fold(0, |n, r| r.map(|v| n.max(v)))
    }
    fn location(&self) -> Result<Id> {
        Ok(Digest::of(&(Arc::as_ptr(&self.0) as usize).to_le_bytes())?.0)
    }
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn range(&self, key: &str, off: usize, len: usize) -> Result<Vec<u8>> {
        self.0
            .lock()
            .unwrap()
            .get(key)
            .and_then(|b| b.get(off..off + len))
            .map(Vec::from)
            .ok_or_else(|| ErrorKind::UnexpectedEof.into())
    }
}

#[derive(Default, Clone)]
pub struct TestAnchor(pub Arc<Mutex<Option<Vec<u8>>>>);
impl AnchorStore for TestAnchor {
    fn load(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn save(&mut self, data: &[u8]) -> Result<()> {
        *self.0.lock().unwrap() = Some(data.to_vec());
        Ok(())
    }
}
