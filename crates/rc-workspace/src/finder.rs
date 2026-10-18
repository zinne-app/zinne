//! Fuzzy request finder over every open collection.

use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use rc_core::collection::{Folder, Node, RelPath};

use crate::workspace::{CollectionId, Workspace};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinderHit {
    pub collection: CollectionId,
    pub path: RelPath,
    /// `folder/sub · Name`, or just `Name` for a request at the root.
    pub label: String,
    pub method: String,
    pub score: i64,
    /// Char indices into `label` that matched the query.
    pub indices: Vec<usize>,
}

/// Requests matching `query`, best first (ties by label). An empty query lists
/// every request in tree order.
pub fn find_requests(ws: &Workspace, query: &str, limit: usize) -> Vec<FinderHit> {
    let mut hits = Vec::new();
    for open in ws.collections() {
        collect(open.id, &open.collection.tree, &mut hits);
    }
    if query.is_empty() {
        hits.truncate(limit);
        return hits;
    }
    let matcher = SkimMatcherV2::default();
    let mut matched: Vec<FinderHit> = hits
        .into_iter()
        .filter_map(|mut hit| {
            let (score, indices) = matcher.fuzzy_indices(&hit.label, query)?;
            hit.score = score;
            hit.indices = indices;
            Some(hit)
        })
        .collect();
    matched.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
    matched.truncate(limit);
    matched
}

fn collect(id: CollectionId, folder: &Folder, out: &mut Vec<FinderHit>) {
    for node in &folder.children {
        match node {
            Node::Folder(f) => collect(id, f, out),
            Node::Request(entry) => {
                let dir = entry.path.as_str().rsplit_once('/').map(|(d, _)| d);
                let label = match dir {
                    Some(dir) => format!("{dir} · {}", entry.request.name),
                    None => entry.request.name.clone(),
                };
                out.push(FinderHit {
                    collection: id,
                    path: entry.path.clone(),
                    label,
                    method: entry.request.method.as_str().to_string(),
                    score: 0,
                    indices: Vec::new(),
                });
            }
        }
    }
}
