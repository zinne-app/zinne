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

/// Where an inherited value is set.
#[derive(Clone, Debug, PartialEq)]
pub enum InheritLevel {
    Collection,
    Folder { path: RelPath, name: String },
}

impl InheritLevel {
    /// How the UI names the level: the folder's name, or `collection`.
    pub fn label(&self) -> &str {
        match self {
            InheritLevel::Collection => "collection",
            InheritLevel::Folder { name, .. } => name,
        }
    }
}

/// A header a request at some location inherits, and the level it comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct InheritedHeader {
    pub header: KeyValue,
    pub level: InheritLevel,
}

/// The scripts one level sets.
#[derive(Clone, Debug, PartialEq)]
pub struct InheritedScripts {
    pub level: InheritLevel,
    pub scripts: Scripts,
}

struct Level<'a> {
    level: InheritLevel,
    headers: &'a [KeyValue],
    auth: &'a Auth,
    scripts: &'a Scripts,
}

/// The collection level, then each folder down to `location`, outermost first.
/// The collection level comes from `collection.meta`; the tree root mirrors
/// it and is skipped so nothing is counted twice.
fn levels<'a>(collection: &'a Collection, location: &RelPath) -> Vec<Level<'a>> {
    let m = &collection.meta;
    let mut levels = vec![Level {
        level: InheritLevel::Collection,
        headers: &m.headers,
        auth: &m.auth,
        scripts: &m.scripts,
    }];
    for f in collection.folder_chain(location) {
        if !f.path.is_root() {
            levels.push(Level {
                level: InheritLevel::Folder {
                    path: f.path.clone(),
                    name: f.name.clone(),
                },
                headers: &f.meta.headers,
                auth: &f.meta.auth,
                scripts: &f.meta.scripts,
            });
        }
    }
    levels
}

/// The headers the collection and folders give a request at `location`,
/// merged as [`resolve_effective`] does, each with the level that set it.
pub fn inherited_headers(collection: &Collection, location: &RelPath) -> Vec<InheritedHeader> {
    let mut headers = Vec::new();
    for l in levels(collection, location) {
        let own: Vec<InheritedHeader> = l
            .headers
            .iter()
            .map(|h| InheritedHeader {
                header: h.clone(),
                level: l.level.clone(),
            })
            .collect();
        merge_enabled(&mut headers, &own, |h| &h.header);
    }
    headers
}

/// Collection, then each folder down to `location`; levels whose pre and post are both blank are left out.
pub fn inherited_scripts(collection: &Collection, location: &RelPath) -> Vec<InheritedScripts> {
    levels(collection, location)
        .into_iter()
        .filter(|l| !l.scripts.pre.trim().is_empty() || !l.scripts.post.trim().is_empty())
        .map(|l| InheritedScripts {
            level: l.level,
            scripts: l.scripts.clone(),
        })
        .collect()
}

/// The auth a request at `location` set to `Auth::Inherit` gets, and the
/// level it comes from: the nearest level that sets one. When none does it
/// is `Auth::None`, from the collection.
pub fn inherited_auth(collection: &Collection, location: &RelPath) -> (Auth, InheritLevel) {
    levels(collection, location)
        .into_iter()
        .rev()
        .find(|l| !matches!(l.auth, Auth::Inherit))
        .map(|l| (l.auth.clone(), l.level))
        .unwrap_or((Auth::None, InheritLevel::Collection))
}

/// Resolve `request`, located at `location`, against its collection and folders.
///
/// `location` need not exist in the tree: a draft uses the deepest existing
/// folders along its path.
pub fn resolve_effective(
    collection: &Collection,
    location: &RelPath,
    request: &Request,
) -> EffectiveRequest {
    let levels = levels(collection, location);

    let mut headers: Vec<KeyValue> = inherited_headers(collection, location)
        .into_iter()
        .map(|h| h.header)
        .collect();
    merge_enabled(&mut headers, &request.headers, |h| h);
    headers.extend(request.headers.iter().filter(|h| !h.enabled).cloned());

    let auth = match &request.auth {
        Auth::Inherit => inherited_auth(collection, location).0,
        own => own.clone(),
    };

    let scripts = |pick: fn(&Scripts) -> &String| -> Vec<String> {
        levels
            .iter()
            .map(|l| pick(l.scripts))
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
fn merge_enabled<T: Clone>(acc: &mut Vec<T>, incoming: &[T], kv: fn(&T) -> &KeyValue) {
    let own: Vec<&T> = incoming.iter().filter(|h| kv(h).enabled).collect();
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    // Names of this level already placed over an earlier entry.
    let mut placed: Vec<String> = Vec::new();
    let mut merged = Vec::with_capacity(acc.len() + own.len());
    for e in acc.drain(..) {
        let name = &kv(&e).name;
        if !own.iter().any(|h| same(&kv(h).name, name)) {
            merged.push(e);
        } else if !placed.iter().any(|n| same(n, name)) {
            let name = name.clone();
            merged.extend(
                own.iter()
                    .filter(|h| same(&kv(h).name, &name))
                    .map(|h| (*h).clone()),
            );
            placed.push(name);
        }
    }
    merged.extend(
        own.iter()
            .filter(|h| !placed.iter().any(|n| same(n, &kv(h).name)))
            .map(|h| (*h).clone()),
    );
    *acc = merged;
}
