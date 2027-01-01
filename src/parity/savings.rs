use super::*;

/// A published directory may reuse an entire tail, even across changes of rate.
#[derive(Default)]
pub(crate) struct ParityInventory {
    pages: BTreeSet<Id>,
    shards: BTreeMap<Id, usize>,
    bytes: u64,
}

impl ParityInventory {
    fn add(&mut self, size: usize) -> Result<()> {
        self.bytes = self
            .bytes
            .checked_add(size as u64)
            .ok_or_else(|| invalid("parity size overflow"))?;
        Ok(())
    }

    pub(crate) fn visit(
        &mut self,
        store: &dyn ReadStore,
        owner: &ViewKey,
        head: Snapshot,
    ) -> Result<()> {
        for level in LEVELS {
            let Some(dir) = Directory::at_level(store, owner, head.sequence, level)? else {
                continue;
            };
            if dir.head != head {
                return Err(invalid("unrelated protection history"));
            }
            for i in 0..COPIES {
                if let Some(raw) = store.get(&root_name(head.sequence, level, i))? {
                    if raw != dir.raw {
                        return Err(invalid("conflicting protection heads"));
                    }
                    self.add(raw.len())?;
                }
            }
            let mut cursor = dir.pages(store, owner);
            while cursor.next_id() != [0; 32] && !self.pages.contains(&cursor.next_id()) {
                let page = cursor.decode(None)?;
                for i in 0..COPIES {
                    let raw = required(store, &page_name(&page.id, i)?)?;
                    decrypt(owner, &page.id, &raw)?;
                    self.add(raw.len())?;
                }
                for shard in page.groups.iter().flat_map(Group::check_shards) {
                    if let Some(size) = self.shards.insert(shard.digest, shard.size) {
                        if size != shard.size {
                            return Err(invalid("conflicting shard length"));
                        }
                    } else {
                        shard.read(store)?;
                        self.add(shard.size)?;
                    }
                }
                self.pages.insert(page.id);
            }
        }
        Ok(())
    }

    pub(crate) fn finish(mut self, store: &dyn ReadStore) -> Result<u64> {
        if !self.pages.is_empty() {
            let genesis = required(store, &commit_name(1))?;
            for i in 0..COPIES {
                if required(store, &bootstrap(i))? != genesis {
                    return Err(invalid("invalid protection bootstrap"));
                }
                self.add(genesis.len())?;
            }
        }
        Ok(self.bytes)
    }
}
