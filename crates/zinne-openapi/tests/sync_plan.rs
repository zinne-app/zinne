use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use pretty_assertions::assert_eq;
use tempfile::TempDir;
use zinne_core::collection::{Collection, Fingerprint, RelPath};
use zinne_core::model::{KeyValue, Source};
use zinne_openapi::{
    Choices, Field, FieldOutcome, ImportPlan, OpenApiError, Pick, SyncPlan, plan_sync,
};

const V1: &str = r#"openapi: 3.0.3
info:
  title: Shop
  version: '1'
servers:
  - url: https://api.shop.test
    description: Production
paths:
  /items:
    get:
      operationId: listItems
      summary: List items
      tags: [items]
      responses: {'200': {description: ok}}
    post:
      operationId: createItem
      summary: Create item
      tags: [items]
      responses: {'200': {description: ok}}
  /items/{id}:
    get:
      operationId: getItem
      summary: Get item
      tags: [items]
      parameters:
        - {name: id, in: path, required: true, schema: {type: string}}
      responses: {'200': {description: ok}}
  /orders:
    get:
      operationId: listOrders
      summary: List orders
      tags: [orders]
      responses: {'200': {description: ok}}
"#;

/// listItems renamed, getItem removed, listOrders re-tagged, searchItems
/// added, a staging server and a bearer scheme added; createItem unchanged.
const V2: &str = r#"openapi: 3.0.3
info:
  title: Shop
  version: '2'
servers:
  - url: https://api.shop.test
    description: Production
  - url: https://staging.shop.test
    description: Staging
components:
  securitySchemes:
    bearer: {type: http, scheme: bearer}
security:
  - bearer: []
paths:
  /items:
    get:
      operationId: listItems
      summary: List all items
      tags: [items]
      responses: {'200': {description: ok}}
    post:
      operationId: createItem
      summary: Create item
      tags: [items]
      responses: {'200': {description: ok}}
  /items/search:
    get:
      operationId: searchItems
      summary: Search items
      tags: [items]
      responses: {'200': {description: ok}}
  /orders:
    get:
      operationId: listOrders
      summary: List orders
      tags: [sales]
      responses: {'200': {description: ok}}
"#;

/// Import `V1` into `<tmp>/shop` and write `V2` to `<tmp>/specs/v2.yaml`.
fn setup() -> (TempDir, Collection, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let specs = tmp.path().join("specs");
    fs::create_dir_all(&specs).unwrap();
    let v1 = specs.join("v1.yaml");
    fs::write(&v1, V1).unwrap();
    let v2 = specs.join("v2.yaml");
    fs::write(&v2, V2).unwrap();
    let dest = tmp.path().join("shop");
    ImportPlan::prepare(&v1).unwrap().write(&dest).unwrap();
    let col = Collection::load(&dest).unwrap();
    (tmp, col, v2)
}

fn plan(col: &Collection, spec: &Path) -> SyncPlan {
    plan_sync(col, "shop", spec).unwrap()
}

fn keys<'a>(it: impl Iterator<Item = (&'a String, &'a RelPath)>) -> Vec<(String, String)> {
    it.map(|(k, p)| (k.clone(), p.as_str().to_string()))
        .collect()
}

#[test]
fn plan_lists_added_changed_removed() {
    let (_tmp, col, v2) = setup();
    let p = plan(&col, &v2);
    assert_eq!(
        keys(p.added.iter().map(|o| (&o.key, &o.path))),
        vec![("searchItems".into(), "items/searchitems.toml".into())]
    );
    assert_eq!(
        keys(p.changed.iter().map(|o| (&o.key, &o.path))),
        vec![
            ("listItems".into(), "items/listitems.toml".into()),
            ("listOrders".into(), "orders/listorders.toml".into()),
        ]
    );
    assert_eq!(
        keys(p.removed.iter().map(|o| (&o.key, &o.path))),
        vec![("getItem".into(), "items/getitem.toml".into())]
    );
    let list = &p.changed[0];
    assert_eq!(list.theirs.name, "List all items");
    assert_eq!(list.resolved(&Choices::default()).name, "List all items");
    assert_eq!(p.conflicts().count(), 0);

    let envs: Vec<_> = p
        .new_environments
        .iter()
        .map(|e| (e.name.as_str(), e.base_url.as_str()))
        .collect();
    assert_eq!(envs, vec![("staging", "https://staging.shop.test")]);
    assert_eq!(p.new_secret_vars, vec!["token".to_string()]);

    assert_eq!(p.source.name, "shop");
    assert_eq!(p.source.source, "../specs/v2.yaml");
    assert_eq!(p.source.snapshot, ".openapi/shop.yaml");
    assert_eq!(p.old_snapshot, ".openapi/shop.yaml");
    assert_eq!(p.snapshot.bytes, V2.as_bytes());
    assert!(!p.is_empty());
    assert_eq!(
        p.target_paths()
            .iter()
            .map(|r| r.as_str())
            .collect::<Vec<_>>(),
        vec![
            "items/listitems.toml",
            "orders/listorders.toml",
            "items/getitem.toml",
            "items/searchitems.toml",
        ]
    );
}

#[test]
fn conflicting_edit_listed_and_resolved_by_choices() {
    let (_tmp, mut col, v2) = setup();
    let path = RelPath::from("items/listitems.toml");
    let mut req = col.request(&path).unwrap().clone();
    req.name = "My items".into();
    col.save_request(&path, &req).unwrap();

    let p = plan(&col, &v2);
    let conflicts: Vec<_> = p.conflicts().map(|c| c.path.as_str()).collect();
    assert_eq!(conflicts, vec!["items/listitems.toml"]);
    let op = p.conflicts().next().unwrap();
    assert!(
        op.diffs
            .iter()
            .any(|d| d.field == Field::Name && d.outcome == FieldOutcome::Conflict)
    );
    assert_eq!(op.resolved(&Choices::default()).name, "My items");
    let choices = Choices {
        conflicts: HashMap::from([((path.clone(), Field::Name), Pick::Spec)]),
        removed: HashMap::new(),
    };
    assert_eq!(op.resolved(&choices).name, "List all items");
}

#[test]
fn unchanged_operation_not_listed() {
    let (tmp, col, v2) = setup();
    let p = plan(&col, &v2);
    assert!(p.changed.iter().all(|c| c.key != "createItem"));

    // The same spec again: nothing to do.
    let v1 = tmp.path().join("specs/v1.yaml");
    let same = plan(&col, &v1);
    assert!(same.is_empty(), "{same:#?}");
    assert_eq!(same.conflicts().count(), 0);
    assert!(same.target_paths().is_empty());

    // A user-only edit (KeepOurs) is not a change either.
    let mut col = col;
    let path = RelPath::from("items/createitem.toml");
    let mut req = col.request(&path).unwrap().clone();
    req.headers.push(KeyValue {
        name: "X-Mine".into(),
        value: "1".into(),
        enabled: true,
    });
    col.save_request(&path, &req).unwrap();
    assert!(plan(&col, &v1).is_empty());
}

#[test]
fn tag_change_sets_note_keeps_path() {
    let (_tmp, mut col, v2) = setup();
    // Moved by the user: the note names its current folder.
    let old = RelPath::from("orders/listorders.toml");
    let req = col.request(&old).unwrap().clone();
    fs::remove_file(old.to_path(&col.root)).unwrap();
    let moved = RelPath::from("mine/orders.toml");
    fs::create_dir_all(col.root.join("mine")).unwrap();
    col.save_request(&moved, &req).unwrap();
    let col = Collection::load(&col.root).unwrap();

    let p = plan(&col, &v2);
    let op = p.changed.iter().find(|c| c.key == "listOrders").unwrap();
    assert_eq!(op.path.as_str(), "mine/orders.toml");
    assert_eq!(
        op.tag_note.as_deref(),
        Some("Tag changed from `orders` to `sales`; the request stays in `mine`")
    );
    assert!(op.diffs.is_empty());
    assert_eq!(op.resolved(&Choices::default()), op.ours);
    assert!(p.added.iter().all(|a| a.key != "listOrders"));
}

#[test]
fn other_source_ignored() {
    let (_tmp, mut col, v2) = setup();
    let path = RelPath::from("items/getitem.toml");
    let mut req = col.request(&path).unwrap().clone();
    req.source = Some(Source {
        openapi: "other".into(),
        operation: "getItem".into(),
    });
    col.save_request(&path, &req).unwrap();

    let p = plan(&col, &v2);
    assert!(p.removed.is_empty());
    assert!(p.target_paths().iter().all(|t| t != &path));
}

#[test]
fn duplicate_links_each_planned() {
    let (_tmp, mut col, v2) = setup();
    let orig = RelPath::from("items/listitems.toml");
    let req = col.request(&orig).unwrap().clone();
    let copy = RelPath::from("items/list-copy.toml");
    col.save_request(&copy, &req).unwrap();
    let col = Collection::load(&col.root).unwrap();

    let p = plan(&col, &v2);
    let lists: Vec<_> = p
        .changed
        .iter()
        .filter(|c| c.key == "listItems")
        .map(|c| c.path.as_str())
        .collect();
    assert_eq!(
        lists,
        vec!["items/list-copy.toml", "items/listitems.toml"],
        "tree order"
    );
}

#[test]
fn added_path_avoids_collision() {
    let (_tmp, mut col, v2) = setup();
    let hand = RelPath::from("items/searchitems.toml");
    let mut req = col
        .request(&RelPath::from("items/createitem.toml"))
        .unwrap()
        .clone();
    req.source = None;
    req.name = "hand made".into();
    col.save_request(&hand, &req).unwrap();
    let col = Collection::load(&col.root).unwrap();

    let p = plan(&col, &v2);
    assert_eq!(p.added.len(), 1);
    assert_eq!(p.added[0].path.as_str(), "items/searchitems-2.toml");
    assert!(
        p.expected
            .contains(&(RelPath::from("items/searchitems-2.toml"), None))
    );
}

#[test]
fn expected_fingerprints_cover_targets() {
    let (_tmp, col, v2) = setup();
    let p = plan(&col, &v2);
    assert_eq!(
        p.expected
            .iter()
            .map(|(r, _)| r.as_str())
            .collect::<Vec<_>>(),
        vec![
            "items/listitems.toml",
            "orders/listorders.toml",
            "items/getitem.toml",
            "items/searchitems.toml",
            "collection.toml",
            "environments/staging.toml",
            ".local/secrets/staging.toml",
            "environments/production.toml",
            ".local/secrets/production.toml",
            ".openapi/shop.yaml",
        ]
    );
    let exp: HashMap<RelPath, Option<Fingerprint>> = p.expected.iter().cloned().collect();
    for c in &p.changed {
        assert_eq!(exp[&c.path], col.fingerprint(&c.path));
        assert!(exp[&c.path].is_some());
    }
    for r in &p.removed {
        assert_eq!(exp[&r.path], col.fingerprint(&r.path));
    }
    for a in &p.added {
        assert_eq!(exp[&a.path], None);
    }
    for t in p.target_paths() {
        assert!(exp.contains_key(&t), "{t:?}");
    }
    let ct = RelPath::from("collection.toml");
    assert_eq!(exp[&ct], col.fingerprint(&ct));
    assert_eq!(exp[&RelPath::from("environments/staging.toml")], None);
    assert_eq!(exp[&RelPath::from(".local/secrets/staging.toml")], None);
    // new secret names touch the existing environment and its secrets file
    let prod = RelPath::from("environments/production.toml");
    assert!(exp[&prod].is_some());
    assert_eq!(exp[&prod], col.fingerprint(&prod));
    let prod_secrets = RelPath::from(".local/secrets/production.toml");
    assert_eq!(exp[&prod_secrets], col.fingerprint(&prod_secrets));
    // the snapshot (same path: no separate new-snapshot entry)
    let snap = RelPath::from(".openapi/shop.yaml");
    let bytes = fs::read(snap.to_path(&col.root)).unwrap();
    assert_eq!(exp[&snap], Some(Fingerprint::of(&bytes)));

    // a JSON spec moves the snapshot: the new path must not exist yet
    let json = col.root.parent().unwrap().join("specs/v2.json");
    fs::write(&json, V1_JSON).unwrap();
    let p = plan(&col, &json);
    assert_eq!(p.source.snapshot, ".openapi/shop.json");
    assert_eq!(
        p.expected
            .iter()
            .map(|(r, _)| r.as_str())
            .collect::<Vec<_>>(),
        vec![
            "items/createitem.toml",
            "items/getitem.toml",
            "orders/listorders.toml",
            "collection.toml",
            ".openapi/shop.yaml",
            ".openapi/shop.json",
        ]
    );
    assert!(
        p.expected
            .contains(&(RelPath::from(".openapi/shop.json"), None))
    );
    assert!(
        p.expected
            .contains(&(snap.clone(), Some(Fingerprint::of(&bytes))))
    );
    // no new secrets: environment files are not targets
    assert!(p.expected.iter().all(|(r, _)| r != &prod));
}

const V1_JSON: &str = r#"{"openapi":"3.0.3","info":{"title":"Shop","version":"1"},
"servers":[{"url":"https://api.shop.test","description":"Production"}],
"paths":{"/items":{"get":{"operationId":"listItems","summary":"List items","tags":["items"],
"responses":{"200":{"description":"ok"}}}}}}"#;

#[test]
fn missing_snapshot_errors() {
    let (_tmp, col, v2) = setup();
    fs::remove_file(col.root.join(".openapi/shop.yaml")).unwrap();
    match plan_sync(&col, "shop", &v2) {
        Err(OpenApiError::MissingSnapshot(s)) => assert_eq!(s, ".openapi/shop.yaml"),
        other => panic!("{other:?}"),
    }
    match plan_sync(&col, "nope", &v2) {
        Err(OpenApiError::UnknownSource(s)) => assert_eq!(s, "nope"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn added_path_collision_is_case_insensitive() {
    let (_tmp, mut col, v2) = setup();
    let mut req = col
        .request(&RelPath::from("items/createitem.toml"))
        .unwrap()
        .clone();
    req.source = None;
    col.save_request(&RelPath::from("items/SearchItems.toml"), &req)
        .unwrap();
    let col = Collection::load(&col.root).unwrap();
    let p = plan(&col, &v2);
    assert_eq!(p.added[0].path.as_str(), "items/searchitems-2.toml");
}

#[test]
fn added_path_avoids_earlier_added_op() {
    let (tmp, mut col, _v2) = setup();
    // theirs: `searchitems` and `searchitems-2`; a hand-made file takes the
    // first, so the first added op takes `-2` and the second re-suffixes to `-2-2`.
    let v3 = V2.replace(
        "  /orders:\n",
        "  /items/search2:\n    get:\n      operationId: searchItems-2\n      summary: Search again\n      tags: [items]\n      responses: {'200': {description: ok}}\n  /orders:\n",
    );
    let v3_path = tmp.path().join("specs/v3.yaml");
    fs::write(&v3_path, v3).unwrap();
    let mut req = col
        .request(&RelPath::from("items/createitem.toml"))
        .unwrap()
        .clone();
    req.source = None;
    col.save_request(&RelPath::from("items/searchitems.toml"), &req)
        .unwrap();
    let col = Collection::load(&col.root).unwrap();
    let p = plan(&col, &v3_path);
    assert_eq!(
        keys(p.added.iter().map(|o| (&o.key, &o.path))),
        vec![
            ("searchItems".into(), "items/searchitems-2.toml".into()),
            ("searchItems-2".into(), "items/searchitems-2-2.toml".into()),
        ]
    );
}

#[test]
fn new_environment_avoids_orphan_secrets_file() {
    let (_tmp, col, v2) = setup();
    // A teammate removed `environments/staging.toml`; the local secrets stay.
    let orphan = col.root.join(".local/secrets/staging.toml");
    fs::create_dir_all(orphan.parent().unwrap()).unwrap();
    fs::write(&orphan, "token = \"x\"\n").unwrap();
    let col = Collection::load(&col.root).unwrap();
    let p = plan(&col, &v2);
    assert_eq!(p.new_environments.len(), 1);
    assert_eq!(p.new_environments[0].name, "staging-2");
    assert!(
        p.expected
            .contains(&(RelPath::from(".local/secrets/staging-2.toml"), None))
    );
    assert!(
        p.expected
            .iter()
            .all(|(r, _)| r.as_str() != ".local/secrets/staging.toml")
    );
}

#[test]
fn invalid_source_name_refused() {
    let (_tmp, mut col, v2) = setup();
    for bad in ["../../x", ".hidden", "a/b", "a\\b", ""] {
        col.meta.openapi[0].name = bad.to_string();
        match plan_sync(&col, bad, &v2) {
            Err(OpenApiError::InvalidSource(s)) => assert_eq!(s, bad),
            other => panic!("{bad}: {other:?}"),
        }
    }
}

#[test]
fn invalid_snapshot_path_refused() {
    let (_tmp, mut col, v2) = setup();
    for bad in [
        "../outside.yaml",
        ".openapi/../x.yaml",
        ".openapi/..",
        ".openapi/.",
        ".openapi/",
        ".openapi/a/b.yaml",
        ".openapi//b.yaml",
        "openapi/shop.yaml",
        "/etc/passwd",
        ".openapi",
    ] {
        col.meta.openapi[0].snapshot = bad.to_string();
        match plan_sync(&col, "shop", &v2) {
            Err(OpenApiError::InvalidSource(s)) => assert_eq!(s, "shop"),
            other => panic!("{bad}: {other:?}"),
        }
    }
    col.meta.openapi[0].snapshot = String::new();
    match plan_sync(&col, "shop", &v2) {
        Err(OpenApiError::MissingSnapshot(s)) => assert_eq!(s, ""),
        other => panic!("{other:?}"),
    }
}

#[test]
fn self_referencing_spec_keeps_a_working_base() {
    const SPEC: &str = r#"openapi: 3.0.3
info: {title: Shop, version: '1'}
paths:
  /items:
    get:
      operationId: listItems
      parameters:
        - $ref: 'openapi.yaml#/components/parameters/Limit'
      responses: {'200': {description: ok}}
components:
  parameters:
    Limit: {name: limit, in: query, schema: {type: integer}, example: 10}
"#;
    let tmp = TempDir::new().unwrap();
    let specs = tmp.path().join("specs");
    fs::create_dir_all(&specs).unwrap();
    let spec = specs.join("openapi.yaml");
    fs::write(&spec, SPEC).unwrap();
    let dest = tmp.path().join("shop");
    ImportPlan::prepare(&spec).unwrap().write(&dest).unwrap();
    let col = Collection::load(&dest).unwrap();

    fs::write(&spec, SPEC.replace("example: 10", "example: 20")).unwrap();
    let p = plan(&col, &spec);
    assert_eq!(p.conflicts().count(), 0, "{p:#?}");
    let op = p.changed.iter().find(|c| c.key == "listItems").unwrap();
    let limit: Vec<_> = op
        .diffs
        .iter()
        .filter(|d| d.field == Field::Param("limit".into(), 0))
        .map(|d| (d.base.as_deref(), d.outcome))
        .collect();
    assert_eq!(
        limit,
        vec![(Some("10 (disabled)"), FieldOutcome::TakeTheirs)]
    );
    assert_eq!(p.snapshot.ext, "json");
}

#[test]
fn global_auth_change_noted() {
    let (tmp, col, v2) = setup();
    assert_eq!(
        plan(&col, &v2).auth_note.as_deref(),
        Some("The spec now uses bearer token auth; set the collection's auth.")
    );
    let v1 = tmp.path().join("specs/v1.yaml");
    assert_eq!(plan(&col, &v1).auth_note, None);

    let key = tmp.path().join("specs/key.yaml");
    let with_key = V1.replace(
        "paths:\n",
        "components:\n  securitySchemes:\n    k: {type: apiKey, in: query, name: api_key}\nsecurity:\n  - k: []\npaths:\n",
    );
    fs::write(&key, with_key).unwrap();
    assert_eq!(
        plan(&col, &key).auth_note.as_deref(),
        Some(
            "The spec now uses an API key in the `api_key` query parameter; set the collection's auth."
        )
    );
}
