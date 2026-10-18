//! Folding collection and folder settings into a single request.

use crate::collection::{Collection, RelPath};
use crate::model::{Auth, KeyValue, Request, Scripts};

/// A request with inherited headers merged in and auth resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveRequest {
    /// Headers merged; `auth` is never `Auth::Inherit`.
    pub request: Request,
    /// Outermost first, the request's own script last. Blank scripts are dropped.
    pub pre_scripts: Vec<String>,
    pub post_scripts: Vec<String>,
}

/// Resolve `request`, located at `location`, against its collection and folders.
///
/// `location` need not exist in the tree: a draft uses the deepest existing
/// folders along its path. The collection level comes from `collection.meta`;
/// the tree root mirrors it and is skipped so nothing is counted twice.
pub fn resolve_effective(
    collection: &Collection,
    location: &RelPath,
    request: &Request,
) -> EffectiveRequest {
    let m = &collection.meta;
    let mut levels: Vec<(&[KeyValue], &Auth, &Scripts)> = vec![(&m.headers, &m.auth, &m.scripts)];
    for f in collection.folder_chain(location) {
        if !f.path.is_root() {
            levels.push((&f.meta.headers, &f.meta.auth, &f.meta.scripts));
        }
    }

    let mut headers: Vec<KeyValue> = Vec::new();
    for (own, _, _) in &levels {
        merge_enabled(&mut headers, own);
    }
    merge_enabled(&mut headers, &request.headers);
    headers.extend(request.headers.iter().filter(|h| !h.enabled).cloned());

    let auth = std::iter::once(&request.auth)
        .chain(levels.iter().rev().map(|(_, a, _)| *a))
        .find(|a| !matches!(a, Auth::Inherit))
        .cloned()
        .unwrap_or(Auth::None);

    let scripts = |pick: fn(&Scripts) -> &String| -> Vec<String> {
        levels
            .iter()
            .map(|(_, _, s)| pick(s))
            .chain(std::iter::once(pick(&request.scripts)))
            // Whitespace-only counts as empty; real scripts keep their text.
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect()
    };

    EffectiveRequest {
        pre_scripts: scripts(|s| &s.pre),
        post_scripts: scripts(|s| &s.post),
        request: Request {
            headers,
            auth,
            ..request.clone()
        },
    }
}

/// Merge one level's enabled `incoming` headers into `acc` (the shallower
/// levels' result). A name present in `incoming` (ignoring case) replaces every
/// earlier entry of that name: all of this level's entries of that name take
/// the position of the first earlier one, in their own order. Names new to
/// `acc` are appended in `incoming`'s order. Repeats within a level are kept.
fn merge_enabled(acc: &mut Vec<KeyValue>, incoming: &[KeyValue]) {
    let own: Vec<&KeyValue> = incoming.iter().filter(|h| h.enabled).collect();
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    // Names of this level already placed over an earlier entry.
    let mut placed: Vec<String> = Vec::new();
    let mut merged = Vec::with_capacity(acc.len() + own.len());
    for e in acc.drain(..) {
        if !own.iter().any(|h| same(&h.name, &e.name)) {
            merged.push(e);
        } else if !placed.iter().any(|n| same(n, &e.name)) {
            merged.extend(
                own.iter()
                    .filter(|h| same(&h.name, &e.name))
                    .map(|h| (*h).clone()),
            );
            placed.push(e.name);
        }
    }
    merged.extend(
        own.iter()
            .filter(|h| !placed.iter().any(|n| same(n, &h.name)))
            .map(|h| (*h).clone()),
    );
    *acc = merged;
}
