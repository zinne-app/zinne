use std::collections::HashMap;
use std::path::PathBuf;

use indexmap::IndexMap;
use zinne_core::collection::{Collection, Folder, Node, RelPath};
use zinne_core::format::meta::{CollectionMeta, FolderMeta};
use zinne_core::inherit::{
    InheritLevel, InheritedHeader, inherited_auth, inherited_headers, resolve_effective,
};
use zinne_core::model::{Auth, KeyValue, Request, Scripts};

fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled,
    }
}

fn folder(path: &str, meta: FolderMeta, children: Vec<Node>) -> Folder {
    Folder {
        path: path.into(),
        name: path.rsplit('/').next().unwrap_or("").into(),
        meta,
        children,
    }
}

fn pre(s: &str) -> Scripts {
    Scripts {
        pre: s.into(),
        post: String::new(),
    }
}

/// Collection with one folder `f`; both levels given explicitly.
fn build(cmeta: FolderMeta, fmeta: FolderMeta) -> Collection {
    let meta = CollectionMeta {
        version: 1,
        environments: Vec::new(),
        name: "t".into(),
        vars: IndexMap::new(),
        headers: cmeta.headers.clone(),
        auth: cmeta.auth.clone(),
        scripts: cmeta.scripts.clone(),
        openapi: Vec::new(),
    };
    let tree = folder(
        "",
        cmeta,
        vec![Node::Folder(folder("f", fmeta, Vec::new()))],
    );
    Collection {
        root: PathBuf::new(),
        meta,
        tree,
        environments: Vec::new(),
        secrets: HashMap::new(),
        problems: Vec::new(),
        fingerprints: HashMap::new(),
    }
}

fn fm() -> FolderMeta {
    FolderMeta::default()
}

fn loc() -> RelPath {
    "f/r.toml".into()
}

#[test]
fn headers_merge_case_insensitive() {
    let c = build(
        FolderMeta {
            headers: vec![kv("X-Team", "a", true), kv("Accept", "x", true)],
            ..fm()
        },
        FolderMeta {
            headers: vec![kv("x-team", "b", true)],
            ..fm()
        },
    );
    let e = resolve_effective(&c, &loc(), &Request::default());
    assert_eq!(
        e.request.headers,
        vec![kv("x-team", "b", true), kv("Accept", "x", true)]
    );
}

#[test]
fn disabled_headers_not_inherited_and_request_disabled_kept() {
    let c = build(
        FolderMeta {
            headers: vec![kv("A", "1", true), kv("Off", "1", false)],
            ..fm()
        },
        fm(),
    );
    let req = Request {
        headers: vec![kv("a", "2", false), kv("Own", "3", true)],
        ..Request::default()
    };
    let e = resolve_effective(&c, &loc(), &req);
    assert_eq!(
        e.request.headers,
        vec![
            kv("A", "1", true),
            kv("Own", "3", true),
            kv("a", "2", false)
        ]
    );
}

#[test]
fn auth_nearest_wins() {
    let bearer = Auth::Bearer {
        token: "{{token}}".into(),
    };
    let c = build(
        FolderMeta {
            auth: bearer.clone(),
            ..fm()
        },
        fm(),
    );
    let mut req = Request::default();
    assert_eq!(resolve_effective(&c, &loc(), &req).request.auth, bearer);
    req.auth = Auth::None;
    assert_eq!(resolve_effective(&c, &loc(), &req).request.auth, Auth::None);
}

#[test]
fn auth_all_inherit_is_none() {
    let c = build(fm(), fm());
    let e = resolve_effective(&c, &loc(), &Request::default());
    assert_eq!(e.request.auth, Auth::None);
}

#[test]
fn scripts_ordered_outer_to_inner() {
    let c = build(
        FolderMeta {
            scripts: pre("c"),
            ..fm()
        },
        FolderMeta {
            scripts: pre(""),
            ..fm()
        },
    );
    let req = Request {
        scripts: Scripts {
            pre: "r".into(),
            post: "  \n".into(),
        },
        ..Request::default()
    };
    let e = resolve_effective(&c, &loc(), &req);
    assert_eq!(e.pre_scripts, ["c", "r"]);
    assert!(e.post_scripts.is_empty());
}

#[test]
fn draft_in_missing_folders_uses_deepest_existing() {
    let c = build(
        FolderMeta {
            headers: vec![kv("C", "1", true)],
            ..fm()
        },
        FolderMeta {
            headers: vec![kv("F", "2", true)],
            ..fm()
        },
    );
    let chain = c.folder_chain(&"f/new/deeper/r.toml".into());
    let paths: Vec<&str> = chain.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["", "f"]);
    let e = resolve_effective(&c, &"f/new/deeper/r.toml".into(), &Request::default());
    assert_eq!(
        e.request.headers,
        vec![kv("C", "1", true), kv("F", "2", true)]
    );
    // A draft directly at the root still gets collection-level values.
    let e = resolve_effective(&c, &"r.toml".into(), &Request::default());
    assert_eq!(e.request.headers, vec![kv("C", "1", true)]);
}

#[test]
fn repeated_headers_kept_within_level_and_replaced_across_levels() {
    let c = build(
        FolderMeta {
            headers: vec![
                kv("Accept", "c1", true),
                kv("X-Keep", "k", true),
                kv("accept", "c2", true),
            ],
            ..fm()
        },
        FolderMeta {
            headers: vec![kv("ACCEPT", "f1", true), kv("Accept", "f2", true)],
            ..fm()
        },
    );
    // Folder level replaces both collection entries at the first one's position.
    let e = resolve_effective(&c, &loc(), &Request::default());
    assert_eq!(
        e.request.headers,
        vec![
            kv("ACCEPT", "f1", true),
            kv("Accept", "f2", true),
            kv("X-Keep", "k", true)
        ]
    );

    // Repeats within the request level are all kept, in order; a new name
    // repeated around another one keeps its order when appended.
    let req = Request {
        headers: vec![
            kv("Accept", "a", true),
            kv("X-New", "1", true),
            kv("Accept", "b", true),
            kv("x-new", "2", true),
            kv("Accept", "off", false),
        ],
        ..Request::default()
    };
    let e = resolve_effective(&c, &loc(), &req);
    assert_eq!(
        e.request.headers,
        vec![
            kv("Accept", "a", true),
            kv("Accept", "b", true),
            kv("X-Keep", "k", true),
            kv("X-New", "1", true),
            kv("x-new", "2", true),
            kv("Accept", "off", false)
        ]
    );
}

#[test]
fn repeated_headers_in_one_parsed_level() {
    let req = zinne_core::format::parse_request(
        "name = \"R\"\nurl = \"http://x\"\n\n[headers]\nAccept = [\"a\", \"b\"]\n",
    )
    .unwrap();
    assert_eq!(req.headers.len(), 2);
    let c = build(fm(), fm());
    let e = resolve_effective(&c, &loc(), &req);
    assert_eq!(
        e.request.headers,
        vec![kv("Accept", "a", true), kv("Accept", "b", true)]
    );
}

#[test]
fn inherited_headers_name_their_level() {
    let c = build(
        FolderMeta {
            headers: vec![
                kv("Accept", "c", true),
                kv("X-Team", "c", true),
                kv("Off", "1", false),
            ],
            ..fm()
        },
        FolderMeta {
            headers: vec![kv("x-team", "f", true)],
            ..fm()
        },
    );
    let folder = InheritLevel::Folder {
        path: "f".into(),
        name: "f".into(),
    };
    let from = |name: &str, value: &str, level: &InheritLevel| InheritedHeader {
        header: kv(name, value, true),
        level: level.clone(),
    };
    assert_eq!(
        inherited_headers(&c, &loc()),
        vec![
            from("Accept", "c", &InheritLevel::Collection),
            from("x-team", "f", &folder),
        ]
    );
    // At the root only the collection level applies.
    assert_eq!(
        inherited_headers(&c, &"r.toml".into()),
        vec![
            from("Accept", "c", &InheritLevel::Collection),
            from("X-Team", "c", &InheritLevel::Collection),
        ]
    );
    assert_eq!(InheritLevel::Collection.label(), "collection");
    assert_eq!(folder.label(), "f");
}

#[test]
fn inherited_auth_names_the_nearest_level_that_sets_it() {
    let bearer = Auth::Bearer { token: "t".into() };
    let c = build(
        FolderMeta {
            auth: bearer.clone(),
            ..fm()
        },
        fm(),
    );
    // The folder inherits, so the collection's auth applies.
    assert_eq!(
        inherited_auth(&c, &loc()),
        (bearer.clone(), InheritLevel::Collection)
    );
    let c = build(
        FolderMeta {
            auth: bearer,
            ..fm()
        },
        FolderMeta {
            auth: Auth::None,
            ..fm()
        },
    );
    assert_eq!(
        inherited_auth(&c, &loc()),
        (
            Auth::None,
            InheritLevel::Folder {
                path: "f".into(),
                name: "f".into()
            }
        )
    );
    // Nothing sets it: none, from the collection.
    let c = build(fm(), fm());
    assert_eq!(
        inherited_auth(&c, &loc()),
        (Auth::None, InheritLevel::Collection)
    );
}
