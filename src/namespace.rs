//! The caller owns the name mapping. Paths never reach the host filesystem.
use crate::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Node {
    Directory(Id),
    File(Id),
}
/// Directory names themselves are caller-supplied metadata. Scope them to the
/// session, including empty directories. File authority is always checked here.
pub trait Namespace: Sync {
    fn root(&self) -> Id;
    fn lookup(&self, parent: Id, name: &str) -> Result<Option<Node>>;
    /// Streaming enumeration, strictly increasing bytewise after the cursor.
    /// Stop immediately when the visitor returns false.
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
    pub fn open(&self, path: &str) -> Result<VirtualFile<'_, S>> {
        let Some(Node::File(id)) = self.lookup(path)? else {
            return Err(invalid("file unavailable"));
        };
        self.session.open_file(id)
    }
}
