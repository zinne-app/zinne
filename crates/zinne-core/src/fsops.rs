//! File operations on a loaded collection: create, rename, move, duplicate,
//! delete and reorder. Each updates disk, the in-memory tree and fingerprints.

use std::fs;
use std::io;

use crate::collection::{
    Collection, ENVIRONMENTS_DIR, FOLDER_FILE, Folder, Node, RelPath, find_folder_mut,
    invalid_input, sort_children,
};

/// A file-name-safe slug: lowercase ASCII letters and digits are kept, every
/// other character (including non-ASCII) becomes `-`, runs of `-` collapse and
/// the ends are trimmed. An empty result is `request`.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let slug = out.trim_matches('-');
    if slug.is_empty() {
        "request".to_string()
    } else {
        slug.to_string()
    }
}

fn parent_of(path: &RelPath) -> RelPath {
    match path.as_str().rsplit_once('/') {
        Some((parent, _)) => RelPath::from(parent),
        None => RelPath::root(),
    }
}

fn last_component(path: &RelPath) -> &str {
    path.components().last().unwrap_or_default()
}

/// The `order` key of a node: request file stem or folder directory name.
fn order_key(node: &Node) -> String {
    match node {
        Node::Folder(f) => f.name.clone(),
        Node::Request(r) => {
            let name = last_component(&r.path);
            name.strip_suffix(".toml").unwrap_or(name).to_string()
        }
    }
}

/// One plain name: non-empty, no `/` or `\`, not hidden, no NUL.
fn validate_component(name: &str) -> io::Result<()> {
    if name.is_empty() || name.contains(['/', '\\', '\0']) || name.starts_with('.') {
        return Err(invalid_input(format!("invalid name `{name}`")));
    }
    Ok(())
}

fn validate_folder_name(parent: &RelPath, name: &str) -> io::Result<()> {
    validate_component(name)?;
    if parent.is_root() && name == ENVIRONMENTS_DIR {
        return Err(invalid_input(format!("`{name}` is reserved")));
    }
    Ok(())
}

fn validate_request_stem(parent: &RelPath, stem: &str) -> io::Result<()> {
    validate_component(stem)?;
    parent.join(&format!("{stem}.toml")).validate_request_path()
}

fn find_node<'a>(tree: &'a Folder, path: &RelPath) -> Option<&'a Node> {
    let parent = path_folder(tree, &parent_of(path))?;
    parent.children.iter().find(|n| match n {
        Node::Folder(f) => f.path == *path,
        Node::Request(r) => r.path == *path,
    })
}

fn path_folder<'a>(tree: &'a Folder, path: &RelPath) -> Option<&'a Folder> {
    path.components().try_fold(tree, |folder, name| {
        folder.children.iter().find_map(|n| match n {
            Node::Folder(f) if f.name == name => Some(f),
            _ => None,
        })
    })
}

/// `path` re-rooted from `old` to `new` (`path` is `old` or below it).
fn reroot(path: &RelPath, old: &RelPath, new: &RelPath) -> RelPath {
    RelPath::from(format!("{}{}", new.as_str(), &path.as_str()[old.as_str().len()..]).as_str())
}

fn is_within(path: &RelPath, ancestor: &RelPath) -> bool {
    path == ancestor
        || path
            .as_str()
            .strip_prefix(ancestor.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

fn reroot_node(node: &mut Node, old: &RelPath, new: &RelPath) {
    match node {
        Node::Request(r) => r.path = reroot(&r.path, old, new),
        Node::Folder(f) => {
            f.path = reroot(&f.path, old, new);
            f.children.iter_mut().for_each(|c| reroot_node(c, old, new));
        }
    }
}

fn already_exists(path: &RelPath) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("`{}` already exists", path.as_str()),
    )
}

fn not_found(path: &RelPath) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("no `{}` in the collection", path.as_str()),
    )
}

impl Collection {
    /// Create the directory `name` under `parent` and return its path. Fails
    /// with `InvalidInput` for a bad name, `NotFound` for an unknown parent and
    /// `AlreadyExists` when the target exists.
    pub fn create_folder(&mut self, parent: &RelPath, name: &str) -> io::Result<RelPath> {
        validate_folder_name(parent, name)?;
        if path_folder(&self.tree, parent).is_none() {
            return Err(not_found(parent));
        }
        let path = parent.join(name);
        let dir = path.to_path(&self.root);
        if dir.symlink_metadata().is_ok() {
            return Err(already_exists(&path));
        }
        fs::create_dir(&dir)?;
        let folder = find_folder_mut(&mut self.tree, parent).expect("checked above");
        folder.children.push(Node::Folder(Folder {
            path: path.clone(),
            name: name.to_string(),
            meta: Default::default(),
            children: Vec::new(),
        }));
        sort_children(folder);
        Ok(path)
    }

    /// Rename a request file (`new_stem` without `.toml`) or a folder in place
    /// and return its new path. The parent's `order` entry is replaced in place.
    /// The request's display name is not changed.
    pub fn rename(&mut self, path: &RelPath, new_stem: &str) -> io::Result<RelPath> {
        if path.is_root() {
            return Err(invalid_input("cannot rename the collection root".into()));
        }
        let parent = parent_of(path);
        let node = find_node(&self.tree, path).ok_or_else(|| not_found(path))?;
        let old_key = order_key(node);
        let new_path = match node {
            Node::Folder(_) => {
                validate_folder_name(&parent, new_stem)?;
                parent.join(new_stem)
            }
            Node::Request(_) => {
                validate_request_stem(&parent, new_stem)?;
                parent.join(&format!("{new_stem}.toml"))
            }
        };
        if new_path == *path {
            return Ok(new_path);
        }
        if new_path.to_path(&self.root).symlink_metadata().is_ok() {
            return Err(already_exists(&new_path));
        }
        let new_order = self.order_with(&parent, |order| {
            if let Some(slot) = order.iter_mut().find(|e| **e == old_key) {
                *slot = new_stem.to_string();
            }
        })?;
        fs::rename(path.to_path(&self.root), new_path.to_path(&self.root))?;
        let node = self.detach(path);
        self.attach(&parent, node, path, &new_path);
        self.save_order(&parent, new_order)?;
        Ok(new_path)
    }

    /// Move a request or folder into `dest_folder` and return its new path. The
    /// entry leaves the source's `order` and joins the destination's only when
    /// that has an `order`. A folder cannot move into itself or its descendants.
    pub fn move_to(&mut self, path: &RelPath, dest_folder: &RelPath) -> io::Result<RelPath> {
        if path.is_root() {
            return Err(invalid_input("cannot move the collection root".into()));
        }
        let node = find_node(&self.tree, path).ok_or_else(|| not_found(path))?;
        let key = order_key(node);
        if matches!(node, Node::Folder(_)) && is_within(dest_folder, path) {
            return Err(invalid_input(format!(
                "cannot move `{}` into itself",
                path.as_str()
            )));
        }
        if path_folder(&self.tree, dest_folder).is_none() {
            return Err(not_found(dest_folder));
        }
        let new_path = dest_folder.join(last_component(path));
        match node {
            Node::Folder(_) => validate_folder_name(dest_folder, last_component(path))?,
            Node::Request(_) => new_path.validate_request_path()?,
        }
        if new_path.to_path(&self.root).symlink_metadata().is_ok() {
            return Err(already_exists(&new_path));
        }
        let source = parent_of(path);
        let new_source_order = self.order_with(&source, |order| order.retain(|e| *e != key))?;
        let new_dest_order = self.order_with(dest_folder, |order| {
            if !order.is_empty() {
                order.push(key.clone());
            }
        })?;
        fs::rename(path.to_path(&self.root), new_path.to_path(&self.root))?;
        let node = self.detach(path);
        self.attach(dest_folder, node, path, &new_path);
        self.save_order(&source, new_source_order)?;
        self.save_order(dest_folder, new_dest_order)?;
        Ok(new_path)
    }

    /// Copy a request next to the original as `<stem>-copy`, `<stem>-copy-2`, …
    /// with ` (copy)` appended to its name, and return the new path.
    pub fn duplicate_request(&mut self, path: &RelPath) -> io::Result<RelPath> {
        let Some(Node::Request(entry)) = find_node(&self.tree, path) else {
            return Err(invalid_input(format!(
                "`{}` is not a request",
                path.as_str()
            )));
        };
        let mut request = entry.request.clone();
        request.name = format!("{} (copy)", request.name);
        let parent = parent_of(path);
        let stem = last_component(path).trim_end_matches(".toml").to_string();
        let new_path = (1..)
            .map(|n| match n {
                1 => format!("{stem}-copy"),
                n => format!("{stem}-copy-{n}"),
            })
            .map(|s| parent.join(&format!("{s}.toml")))
            .find(|p| p.to_path(&self.root).symlink_metadata().is_err())
            .expect("unbounded range");
        self.save_request(&new_path, &request)?;
        Ok(new_path)
    }

    /// Delete a request file, or a folder with everything in it, and drop its
    /// `order` entry and fingerprints.
    pub fn delete(&mut self, path: &RelPath) -> io::Result<()> {
        if path.is_root() {
            return Err(invalid_input("cannot delete the collection root".into()));
        }
        let node = find_node(&self.tree, path).ok_or_else(|| not_found(path))?;
        let key = order_key(node);
        let is_dir = matches!(node, Node::Folder(_));
        let parent = parent_of(path);
        let new_order = self.order_with(&parent, |order| order.retain(|e| *e != key))?;
        let disk = path.to_path(&self.root);
        if is_dir {
            fs::remove_dir_all(disk)?;
        } else {
            fs::remove_file(disk)?;
        }
        self.detach(path);
        self.fingerprints.retain(|p, _| !is_within(p, path));
        self.save_order(&parent, new_order)
    }

    /// Write `order` as the child order of `folder` (the root for the empty path).
    pub fn reorder(&mut self, folder: &RelPath, order: Vec<String>) -> io::Result<()> {
        let mut meta = path_folder(&self.tree, folder)
            .ok_or_else(|| not_found(folder))?
            .meta
            .clone();
        meta.order = order;
        self.save_folder_meta(folder, &meta)
    }

    /// The `order` of `folder` after `edit`, or `None` when it did not change.
    /// Also checks up front that the folder's `_folder.toml` can be rewritten
    /// (valid TOML, unchanged on disk since we loaded or wrote it), so an
    /// operation fails before touching disk rather than half way.
    fn order_with(
        &self,
        folder: &RelPath,
        edit: impl FnOnce(&mut Vec<String>),
    ) -> io::Result<Option<Vec<String>>> {
        let current = &path_folder(&self.tree, folder)
            .ok_or_else(|| not_found(folder))?
            .meta
            .order;
        let mut order = current.clone();
        edit(&mut order);
        if order == *current {
            return Ok(None);
        }
        self.ensure_unchanged(&folder.join(FOLDER_FILE))?;
        Ok(Some(order))
    }

    fn save_order(&mut self, folder: &RelPath, order: Option<Vec<String>>) -> io::Result<()> {
        match order {
            Some(order) => self.reorder(folder, order),
            None => Ok(()),
        }
    }

    /// Remove the node at `path` from the tree.
    fn detach(&mut self, path: &RelPath) -> Node {
        let parent = find_folder_mut(&mut self.tree, &parent_of(path)).expect("parent exists");
        let idx = parent
            .children
            .iter()
            .position(|n| match n {
                Node::Folder(f) => f.path == *path,
                Node::Request(r) => r.path == *path,
            })
            .expect("node exists");
        parent.children.remove(idx)
    }

    /// Put a detached node, formerly at `old`, into `dest` as `new`, moving the
    /// fingerprints of every request under it along.
    fn attach(&mut self, dest: &RelPath, mut node: Node, old: &RelPath, new: &RelPath) {
        reroot_node(&mut node, old, new);
        if let Node::Folder(f) = &mut node {
            f.name = last_component(new).to_string();
        }
        let moved: Vec<_> = self
            .fingerprints
            .keys()
            .filter(|p| is_within(p, old))
            .cloned()
            .collect();
        for p in moved {
            if let Some(fp) = self.fingerprints.remove(&p) {
                self.fingerprints.insert(reroot(&p, old, new), fp);
            }
        }
        let folder = find_folder_mut(&mut self.tree, dest).expect("destination exists");
        folder.children.push(node);
        sort_children(folder);
    }
}
