//! The caller owns the name mapping. Paths never reach the host filesystem.
use crate::*;

/// A directory or file ID in the caller’s virtual namespace.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Node {
    Directory(Id),
    File(Id),
}
/// Directory names themselves are caller-supplied metadata. Scope them to the
/// session, including empty directories. File authority is always checked here.
pub trait Namespace: Sync {
    /// Supply the scoped root directory ID. One adapter lookup and an O(1) result. Lookup costs
    /// depend on the name store.
    fn root(&self) -> Id;
    /// Resolve a single child or report absence. One adapter lookup with an O(1) node result. The
    /// session separately checks file access.
    fn lookup(&self, parent: Id, name: &str) -> Result<Option<Node>>;
    /// Streaming enumeration, strictly increasing bytewise after the cursor.
    /// Stop immediately when the visitor returns false.
    /// Make O(visited names) callbacks with a streaming cursor. Ordering and storage costs depend
    /// on the adapter.
    fn list(
        &self,
        parent: Id,
        after: Option<&str>,
        visit: &mut dyn FnMut(&str, Node) -> Result<bool>,
    ) -> Result<()>;
}
fn component(s: &str) -> Result<()> {
    if matches!(s, "" | "." | "..")
        || s.len() > 255
        || s.contains(['/', '\\', ':'])
        || s.chars().any(char::is_control)
    {
        return Err(invalid("invalid virtual name"));
    }
    Ok(())
}
/// Portable adapter surface for presenting a session as a read-only tree.
pub struct VirtualFs<'a, 'store, S, N> {
    session: &'a ReadSession<'store, S>,
    names: &'a N,
}
impl<'store, S: ReadStore> ReadSession<'store, S> {
    /// Borrow the session and caller’s namespace as a read-only tree. O(1) setup without I/O.
    pub fn filesystem<'a, N: Namespace>(&'a self, names: &'a N) -> VirtualFs<'a, 'store, S, N> {
        VirtualFs {
            session: self,
            names,
        }
    }
}
impl<S: ReadStore, N: Namespace> VirtualFs<'_, '_, S, N> {
    fn allowed(&self, node: Node) -> Result<bool> {
        match node {
            Node::Directory(_) => Ok(true),
            Node::File(v) => Ok(self.session.capability(v)?.is_some()),
        }
    }
    /// Paths are relative to the virtual root. The empty string denotes root.
    /// Validate each component and hide unauthorized files. O(path bytes) parsing, one lookup per
    /// component plus file authorization. O(1) traversal state.
    pub fn lookup(&self, path: &str) -> Result<Option<Node>> {
        let mut node = Node::Directory(self.names.root());
        if !path.is_empty() {
            for name in path.split('/') {
                component(name)?;
                let Node::Directory(dir) = node else {
                    return Ok(None);
                };
                let Some(child) = self.names.lookup(dir, name)? else {
                    return Ok(None);
                };
                if !self.allowed(child)? {
                    return Ok(None);
                }
                node = child;
            }
        }
        Ok(Some(node))
    }
    /// Check name order and filter files by capability before visiting them. O(name bytes)
    /// validation plus path, listing and access checks. Keep one previous name.
    pub fn read_dir(
        &self,
        path: &str,
        after: Option<&str>,
        mut visit: impl FnMut(&str, Node) -> Result<bool>,
    ) -> Result<()> {
        if let Some(cursor) = after {
            component(cursor)?
        }
        let Some(Node::Directory(dir)) = self.lookup(path)? else {
            return Err(invalid("directory unavailable"));
        };
        let mut last = after.map(str::to_owned);
        self.names.list(dir, after, &mut |name, node| {
            component(name)?;
            if last.as_deref().is_some_and(|s| s >= name) {
                return Err(invalid("unordered names"));
            }
            last = Some(name.to_owned());
            if !self.allowed(node)? {
                return Ok(true);
            }
            visit(name, node)
        })
    }
    /// Resolve one authorized path and authenticate its manifest. O(path bytes) validation plus
    /// adapter and capability lookups. Keep one manifest and session cache.
    pub fn open(&self, path: &str) -> Result<VirtualFile<'_, S>> {
        let Some(Node::File(id)) = self.lookup(path)? else {
            return Err(invalid("file unavailable"));
        };
        self.session.open_file(id)
    }
}
