use super::*;
use std::cell::RefCell;
impl<S: ReadStore> RestorePlan<'_, S> {
    /// Revalidate the destination and V5 selection, then install exclusively.
    /// O(n log(n+1) + bytes) tree work with scratch, bounded file buffers.
    /// Earlier files can remain on error. Inspect individual salvage outcomes.
    pub fn execute(
        self,
        mode: ExecutionMode,
        mut emit: impl FnMut(DryRunEvent) -> Result<()>,
    ) -> Result<PlanResult> {
        let run = self.0;
        let dest = run
            .dest
            .as_deref()
            .ok_or_else(|| invalid("use execute_stream for streams"))?;
        if absolute(dest)? != dest
            || inspect(
                run.target.store(),
                dest,
                matches!(run.target, Target::Tree(..)),
            )?
            .is_some()
        {
            return Err(invalid("destination no longer usable"));
        }
        match &run.target {
            Target::Tree(repo, id) => {
                if let Some(p) = &run.options.tree.report_path
                    && !inside_new_root(dest, p)
                    && inspect(&repo.store, &absolute(p)?, false)?.is_some()
                {
                    return Err(invalid("report destination no longer usable"));
                }
                let callback = RefCell::new(&mut emit);
                let (tree, integrity) = repo
                    .with_recovery(CheckScope::Tree, None, |view| {
                        view.install_tree(
                            *id,
                            dest,
                            run.options.tree.clone(),
                            &mut |e| callback.borrow_mut()(DryRunEvent::Renamed(e.clone())),
                            filesystem::tree::Policy::Planned(&run.names, mode, &mut |e| {
                                callback.borrow_mut()(e)
                            }),
                        )
                    })
                    .map_err(|e| e.cause)?;
                Ok(PlanResult::Tree(tree, integrity))
            }
            Target::Salvage(s, ids) => s.extract(ids, dest).map(PlanResult::Salvage),
            _ => disk::atomic(dest, |file| {
                let info = run.write(&mut *file)?;
                if matches!(run.target, Target::Named(..) | Target::Scoped(..))
                    && let Some(t) = info.entry.as_ref().and_then(|e| e.modified)
                {
                    file.set_modified(t)?;
                }
                Ok(PlanResult::File(info))
            }),
        }
    }
    /// Deliver only a planned stream. O(bytes) decoding plus fresh selection checks.
    /// Discard output on error. Only complete success authenticates the stream.
    pub fn execute_stream(self, out: impl Write) -> Result<FileInfo> {
        if self.0.dest.is_some() {
            return Err(invalid("expected a stream plan"));
        }
        self.0.write(out)
    }
}
impl<S: ReadStore> DryRun<'_, S> {
    fn write(&self, out: impl Write) -> Result<FileInfo> {
        let expected = self.version.ok_or_else(|| invalid("no planned version"))?;
        let kind = if self.dest.is_some() {
            EntryKind::File
        } else {
            EntryKind::Stream
        };
        let options = BrowseOptions {
            sort_bytes: self.options.tree.metadata_bytes,
            temporary: self.options.tree.temporary,
            ..Default::default()
        };
        match &self.target {
            Target::Version(repo, id) => repo.restore(*id, out),
            Target::Grant(reader, n, id) => reader.restore(*n, *id, out),
            Target::Named(repo, id, name) => {
                repo.browse(*id, options)?
                    .extract_version(name, kind, Some(expected), out)
            }
            Target::Scoped(reader, id, g, name) => {
                let view =
                    reader.browse(*id, &g.iter().map(|(n, _)| *n).collect::<Vec<_>>(), options)?;
                if !view.matches_grants(g) {
                    return Err(invalid("changed selected grant"));
                }
                view.extract_version(name, kind, Some(expected), out)
            }
            _ => Err(invalid("expected one file or stream")),
        }
    }
}

impl<'a, S: ReadStore> RestorePlan<'a, S> {
    /// Execute a tree plan and retain confirmed name changes for repeatable
    /// read-back checks. Same work as execute plus O(r log(r+1)) comparisons
    /// and storage for r changed paths. Reject other targets before writing.
    pub fn execute_tree(
        self,
        mode: ExecutionMode,
        mut emit: impl FnMut(DryRunEvent) -> Result<()>,
    ) -> Result<RestoredTree<'a, S>> {
        let Target::Tree(repo, id) = self.0.target else {
            return Err(invalid("expected a tree restore plan"));
        };
        let root = self
            .0
            .dest
            .clone()
            .ok_or_else(|| invalid("missing destination"))?;
        let options = self.0.options.tree.clone();
        let mut changes = BTreeMap::new();
        let PlanResult::Tree(tree, integrity) = self.execute(mode, |event| {
            if let DryRunEvent::Renamed(change) = &event {
                changes.insert(
                    change.original.clone(),
                    (change.restored.clone(), change.reason),
                );
            }
            emit(event)
        })?
        else {
            unreachable!("checked tree target")
        };
        Ok(RestoredTree {
            repo,
            id,
            root,
            options,
            changes,
            tree,
            integrity,
        })
    }
}
