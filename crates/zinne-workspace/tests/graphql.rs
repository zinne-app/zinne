use std::fs;
use std::path::Path;

use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::collection::RelPath;
use zinne_core::model::{Auth, Body, KeyValue, Request};
use zinne_testserver::TestServer;
use zinne_workspace::disk::DiskSnapshot;
use zinne_workspace::graphql::{EndpointError, FetchedSchema};
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, TabId, Workspace};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// A collection whose pre-request script sets the token the request sends,
/// and whose post-response script calls the server.
async fn setup() -> (TestServer, TempDir, Workspace, CollectionId, TabId) {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let base = &server.base_url;
    write(
        root,
        "collection.toml",
        "version = 1\nname = \"T\"\n\n[script]\npre = \"pm.environment.set('token', 'fromscript')\"\n",
    );
    for env in ["a", "b"] {
        write(
            root,
            &format!("environments/{env}.toml"),
            &format!("secrets = [\"pw\"]\n\n[vars]\nbase = \"{base}\"\n"),
        );
    }
    write(root, ".local/secrets/a.toml", "[vars]\npw = \"hunter2\"\n");
    write(
        root,
        "g.toml",
        "name = \"G\"\nurl = \"{{base}}/graphql\"\n\n[auth]\ntype = \"bearer\"\ntoken = \"{{token}}\"\n\n[body]\ntype = \"graphql\"\nquery = \"{ users { id } }\"\nvariables = \"broken\"\n",
    );
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(root).unwrap();
    ws.set_active_env(c, Some("a".into()));
    let t = ws.open_request(c, &RelPath::from("g.toml")).unwrap();
    (server, dir, ws, c, t)
}

async fn fetch(ws: &Workspace, t: TabId) -> Result<FetchedSchema, String> {
    let (_, join) = ws.fetch_schema(t, &Handle::current()).expect("a key");
    join.await.unwrap()
}

#[tokio::test]
async fn fetch_uses_the_requests_scripts_and_auth_and_keeps_the_schema() {
    let (_server, dir, ws, c, t) = setup().await;
    let key = ws.schema_key(t).unwrap().unwrap();
    assert!(key.load().is_none());
    let before = DiskSnapshot::scan(dir.path());

    let fetched = fetch(&ws, t).await.unwrap();
    assert_eq!(fetched.save_error, None);
    // The test server notes the Authorization header it got.
    let query = fetched.cached.schema.type_named("Query").unwrap();
    assert_eq!(query.description.as_deref(), Some("Bearer fromscript"));
    assert_eq!(key.load(), Some(fetched.cached));

    // What the script set is dropped, and the draft is untouched.
    let runtime = &ws.collection(c).unwrap().runtime;
    assert!(runtime.env_vars("a").is_none_or(|v| v.is_empty()));
    assert!(!ws.tab(t).unwrap().is_dirty());
    // Never committed, and no reason to reload the collection.
    let ignored = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(ignored.lines().any(|l| l == ".local/"), "{ignored}");
    fs::remove_file(dir.path().join(".gitignore")).unwrap();
    assert!(!before.changed(&DiskSnapshot::scan(dir.path())));
}

#[tokio::test]
async fn post_scripts_do_not_run() {
    let (_server, dir, mut ws, c, t) = setup().await;
    // Would never end, and fail the fetch with the script's time limit.
    let meta = fs::read_to_string(dir.path().join("collection.toml")).unwrap();
    write(
        dir.path(),
        "collection.toml",
        &format!("{meta}post = \"while (true) {{}}\"\n"),
    );
    ws.reload_collection(c).unwrap();
    let start = std::time::Instant::now();
    fetch(&ws, t).await.unwrap();
    assert!(start.elapsed().as_secs() < 3, "{:?}", start.elapsed());
}

#[tokio::test]
async fn a_failed_fetch_says_why_and_masks_secrets() {
    let (server, _dir, mut ws, _c, t) = setup().await;
    ws.update_draft(t, |r| r.auth = Auth::None);
    let e = fetch(&ws, t).await.unwrap_err();
    assert!(e.ends_with("introspection needs a token"), "{e}");

    let status = format!("{}/status/404", server.base_url);
    ws.update_draft(t, |r| r.url = status);
    let e = fetch(&ws, t).await.unwrap_err();
    assert!(e.contains("isn't a GraphQL response (404"), "{e}");

    ws.update_draft(t, |r| r.url = "http://{{pw}}.invalid/graphql".into());
    let e = fetch(&ws, t).await.unwrap_err();
    assert!(!e.contains("hunter2"), "{e}");
}

#[tokio::test]
async fn the_key_is_the_endpoint() {
    let (_server, _dir, mut ws, c, t) = setup().await;
    let key = |ws: &Workspace| ws.schema_key(t).unwrap();
    let first = key(&ws);
    assert!(first.is_ok());
    // The query, headers and environment don't matter; the path does.
    ws.update_draft(t, |r| {
        r.url.push_str("?x=1#y");
        r.params = vec![KeyValue {
            name: "p".into(),
            value: "{{nope}}".into(),
            enabled: true,
        }];
    });
    assert_eq!(key(&ws), first);
    ws.set_active_env(c, Some("b".into()));
    assert_eq!(key(&ws), first);
    ws.update_draft(t, |r| r.url = "{{base}}/v2/graphql".into());
    assert!(key(&ws).is_ok());
    assert_ne!(key(&ws), first);

    ws.update_draft(t, |r| r.url = "{{nope}}/graphql".into());
    assert_eq!(
        key(&ws),
        Err(EndpointError::Unresolved(vec!["nope".into()]))
    );
    ws.update_draft(t, |r| r.url = " ".into());
    assert_eq!(key(&ws), Err(EndpointError::NoUrl));
    ws.update_draft(t, |r| r.url = "http://[".into());
    assert_eq!(key(&ws), Err(EndpointError::Invalid));

    ws.update_draft(t, |r: &mut Request| r.body = Body::None);
    assert!(ws.schema_key(t).is_none());
    assert!(ws.fetch_schema(t, &Handle::current()).is_none());
}

#[tokio::test]
async fn an_unreadable_cache_is_no_schema() {
    let (_server, dir, ws, _c, t) = setup().await;
    let key = ws.schema_key(t).unwrap().unwrap();
    fetch(&ws, t).await.unwrap();
    let file = fs::read_dir(dir.path().join(".local/graphql"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("{\"version\":1,"), "{}", &text[..40]);
    fs::write(&file, text.replacen("\"version\":1", "\"version\":99", 1)).unwrap();
    assert!(key.load().is_none());
    fs::write(&file, "{").unwrap();
    assert!(key.load().is_none());
}

#[tokio::test]
async fn a_schema_can_come_from_a_file() {
    let (_server, dir, ws, _c, t) = setup().await;
    let key = ws.schema_key(t).unwrap().unwrap();
    let types = |s: &FetchedSchema| s.cached.schema.types.len();
    write(dir.path(), "s.graphql", "type Query { a: Int }");
    let file = dir.path().join("s.graphql");
    let used = key.use_file(&file).unwrap();
    assert_eq!(used.save_error, None);
    assert_eq!(used.cached.file.as_ref(), Some(&file));
    assert_eq!(key.load(), Some(used.cached.clone()));

    // Read again the next time, or as it was if it can't be.
    write(
        dir.path(),
        "s.graphql",
        "type Query { a: Int b: A } type A { a: Int }",
    );
    let next = key.load().unwrap();
    assert_eq!(next.schema.types.len(), types(&used) + 1);
    write(dir.path(), "s.graphql", "type Query {");
    assert_eq!(key.load(), Some(used.cached.clone()));
    assert_eq!(
        key.use_file(&file).unwrap_err(),
        "line 1: expected a field, found the end of the file"
    );
    fs::remove_file(&file).unwrap();
    assert_eq!(key.load(), Some(used.cached.clone()));

    // An introspection result, whole or only its data.
    let schema = serde_json::to_string(&used.cached.schema).unwrap();
    for text in [
        format!("{{\"__schema\": {schema}}}"),
        format!("\u{feff}\n{{\"data\": {{\"__schema\": {schema}}}}}"),
    ] {
        write(dir.path(), "s.json", &text);
        let read = key.use_file(&dir.path().join("s.json")).unwrap();
        assert_eq!(read.cached.schema, used.cached.schema);
    }
    write(dir.path(), "s.json", "{\"a\": 1}");
    assert_eq!(
        key.use_file(&dir.path().join("s.json")).unwrap_err(),
        "the JSON isn't an introspection result"
    );

    // Fetching goes back to the endpoint's own.
    assert_eq!(fetch(&ws, t).await.unwrap().cached.file, None);
    assert_eq!(key.load().unwrap().file, None);
}
