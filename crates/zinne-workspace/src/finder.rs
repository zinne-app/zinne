//! Fuzzy request finder over every open collection.

use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use zinne_core::collection::{Folder, Node, RelPath};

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

/// A request collected for matching, with its stem text (`users/get-by-id`).
struct Candidate {
    hit: FinderHit,
    stem: String,
}

/// Requests matching `query`, best first (ties by label). An empty query lists
/// every request in tree order.
pub fn find_requests(ws: &Workspace, query: &str, limit: usize) -> Vec<FinderHit> {
    let mut cands = Vec::new();
    for open in ws.collections() {
        collect(open.id, &open.collection.tree, &mut cands);
    }
    if query.is_empty() {
        cands.truncate(limit);
        return cands.into_iter().map(|c| c.hit).collect();
    }
    let matcher = SkimMatcherV2::default();
    let mut matched: Vec<FinderHit> = cands
        .into_iter()
        .filter_map(|Candidate { mut hit, stem }| {
            let label = matcher.fuzzy_indices(&hit.label, query);
            let stem = matcher.fuzzy_match(&stem, query);
            match (label, stem) {
                (Some((ls, indices)), s) if s.is_none_or(|s| ls >= s) => {
                    hit.score = ls;
                    hit.indices = indices;
                }
                (_, Some(s)) => {
                    hit.score = s;
                    hit.indices = Vec::new();
                }
                _ => return None,
            }
            Some(hit)
        })
        .collect();
    matched.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.label.cmp(&b.label)));
    matched.truncate(limit);
    matched
}

fn collect(id: CollectionId, folder: &Folder, out: &mut Vec<Candidate>) {
    for node in &folder.children {
        match node {
            Node::Folder(f) => collect(id, f, out),
            Node::Request(entry) => {
                let dir = entry.path.as_str().rsplit_once('/').map(|(d, _)| d);
                let label = match dir {
                    Some(dir) => format!("{dir} · {}", entry.request.name),
                    None => entry.request.name.clone(),
                };
                let stem = entry.path.as_str();
                let stem = stem.strip_suffix(".toml").unwrap_or(stem).to_string();
                out.push(Candidate {
                    hit: FinderHit {
                        collection: id,
                        path: entry.path.clone(),
                        label,
                        method: entry.request.method.as_str().to_string(),
                        score: 0,
                        indices: Vec::new(),
                    },
                    stem,
                });
            }
        }
    }
}
