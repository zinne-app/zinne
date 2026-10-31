//! Which saved requests a collection run executes, and in what order.

use crate::collection::{Collection, FOLDER_FILE, Folder, LoadProblem, Node, RelPath};

/// The requests of a run and the files it leaves out.
#[derive(Clone, Debug)]
pub struct RunPlan {
    /// Saved requests under the folder, depth-first, in tree (sidebar) order.
    pub requests: Vec<RelPath>,
    /// Load problems at or under the folder: request files that failed to
    /// load, and broken `_folder.toml`s (whose folders are skipped whole).
    pub skipped: Vec<LoadProblem>,
}

/// The plan for running `folder` (the root for the empty path). Subfolders
/// are included. A folder whose `_folder.toml` is broken is skipped whole; when
/// the run folder or any ancestor (the root included) is broken, nothing runs.
pub fn plan(c: &Collection, folder: &RelPath) -> RunPlan {
    let is_broken = |dir: &RelPath| {
        let file = dir.join(FOLDER_FILE);
        c.problems.iter().any(|p| p.path == file)
    };

    // The folder chain from the root down to `folder`.
    let mut chain = vec![RelPath::root()];
    for comp in folder.components() {
        let last = chain.last().expect("chain starts with the root");
        chain.push(last.join(comp));
    }
    let broken_ancestors: Vec<RelPath> = chain
        .iter()
        .filter(|d| is_broken(d))
        .map(|d| d.join(FOLDER_FILE))
        .collect();

    let mut requests = Vec::new();
    if broken_ancestors.is_empty()
        && let Some(start) = find_folder(&c.tree, folder)
    {
        collect(start, &is_broken, &mut requests);
    }

    let skipped = c
        .problems
        .iter()
        .filter(|p| is_under(&p.path, folder) || broken_ancestors.contains(&p.path))
        .filter(|p| !is_collection_support_file(&p.path))
        .cloned()
        .collect();
    RunPlan { requests, skipped }
}

fn collect(folder: &Folder, is_broken: &impl Fn(&RelPath) -> bool, out: &mut Vec<RelPath>) {
    for node in &folder.children {
        match node {
            Node::Request(r) => out.push(r.path.clone()),
            Node::Folder(f) if !is_broken(&f.path) => collect(f, is_broken, out),
            Node::Folder(_) => {}
        }
    }
}

fn find_folder<'a>(root: &'a Folder, path: &RelPath) -> Option<&'a Folder> {
    path.components().try_fold(root, |folder, name| {
        folder.children.iter().find_map(|n| match n {
            Node::Folder(f) if f.name == name => Some(f),
            _ => None,
        })
    })
}

/// Whether `path` is `folder` itself or inside it; everything is under the root.
fn is_under(path: &RelPath, folder: &RelPath) -> bool {
    folder.is_root()
        || path
            .as_str()
            .strip_prefix(folder.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Environment and local-state files load with the collection but are not
/// part of any run.
fn is_collection_support_file(path: &RelPath) -> bool {
    matches!(
        path.components().next(),
        Some("environments") | Some(".local")
    )
}
