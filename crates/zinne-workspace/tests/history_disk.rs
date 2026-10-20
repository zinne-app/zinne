mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::collection::RelPath;
use zinne_core::format::{parse_request, write_request};
use zinne_core::model::{Auth, Body, Capture, KeyValue, Method, Request};
use zinne_history::{HistoryStore, MAX_BODY, Owner, SendMeta, StoredSend};
use zinne_http::{HttpResponse, PreparedBody, PreparedRequest};
use zinne_runner::RunResult;
use zinne_testserver::TestServer;
use zinne_workspace::history::{masked_for_disk, stored_send};
use zinne_workspace::sent_mask::{MASK, SentMask};
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::workspace::{CollectionId, RunState, Workspace};

/// Declared secret in `local`; the space and `&` make its URL-encoded form differ.
const TOKEN: &str = "tok SECRET&123";
const TOKEN_FORM: &str = "tok+SECRET%26123";
const TOKEN_PATH_FORM: &str = "tok%20SECRET%26123";
const PASSWORD: &str = "hunter2";
const NEW_TOKEN: &str = "tok-NEW-999";

fn rewrite(root: &Path, rel: &str, from: &str, to: &str) {
    let file = RelPath::from(rel).to_path(root);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{rel} has no `{from}`");
    fs::write(&file, text.replace(from, to)).unwrap();
}

async fn setup() -> (TestServer, TempDir, Workspace, CollectionId) {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    common::copy_fixture(dir.path());
    for (rel, url) in [
        ("collection.toml", "https://api.example.com"),
        ("environments/local.toml", "http://localhost:8080"),
    ] {
        rewrite(dir.path(), rel, url, &server.base_url);
    }
    rewrite(
        dir.path(),
        "environments/local.toml",
        r#"secrets = ["password"]"#,
        r#"secrets = ["password", "token"]"#,
    );
    rewrite(
        dir.path(),
        ".local/secrets/local.toml",
        r#"password = "hunter2""#,
        &format!("password = \"hunter2\"\ntoken = \"{TOKEN}\""),
    );
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (server, dir, ws, c)
}

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue {
        name: name.into(),
        value: value.into(),
        enabled: true,
    }
}

fn meta(root: &Path) -> SendMeta {
    SendMeta {
        at_ms: 1,
        collection_root: root.to_path_buf(),
        collection_name: "Sample API".into(),
        owner: Owner::Request("users/list.toml".into()),
        location: "users/list.toml".into(),
        method: String::new(),
        url: String::new(),
        status: None,
        error: None,
        duration_ms: 0,
        size: 0,
        env: Some("local".into()),
        truncated: false,
    }
}

/// Sends `draft` as a new draft tab and returns what a Task 4 recording would
/// have: the stored send built from the tab's result and mask.
async fn send(
    ws: &mut Workspace,
    c: CollectionId,
    root: &Path,
    draft: Request,
) -> (Request, StoredSend) {
    let t = ws.new_draft(c);
    let d = draft.clone();
    ws.update_draft(t, move |r| *r = d);
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    let tab = ws.tab(t).unwrap();
    let RunState::Done(result) = &tab.run else {
        panic!("run did not finish")
    };
    let stored = stored_send(meta(root), &tab.draft, result, &tab.sent_mask);
    (tab.draft.clone(), stored)
}

/// Every file in `dir` (main file plus any `-wal`/`-shm`) as raw bytes.
fn raw_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            let bytes = fs::read(&p).unwrap();
            (p, bytes)
        })
        .collect()
}

fn contains(hay: &[u8], needle: &str) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

/// Inserts `stored` into a fresh store, drops it, and scans the raw files.
fn assert_file_clean(stored: &StoredSend, secrets: &[&str]) {
    let dir = TempDir::new().unwrap();
    {
        let mut store = HistoryStore::open(&dir.path().join("history.sqlite")).unwrap();
        let id = store.insert(stored).unwrap();
        let loaded = store.load(id).unwrap().unwrap();
        assert_eq!(loaded.result, stored.result);
    }
    let files = raw_files(dir.path());
    assert!(!files.is_empty());
    for (path, bytes) in files {
        for s in secrets {
            assert!(!contains(&bytes, s), "{} holds `{s}`", path.display());
        }
    }
    // Bodies are base64 in the JSON, so a text scan proves nothing about
    // them: check the decoded bodies too.
    let mut decoded: Vec<Vec<u8>> = Vec::new();
    if let Ok(r) = &stored.result.response {
        decoded.push(r.body.to_vec());
    }
    if let Some(sent) = &stored.result.sent {
        match &sent.body {
            PreparedBody::Bytes(b) => decoded.push(b.clone()),
            PreparedBody::Multipart(parts) => {
                for p in parts {
                    if let zinne_http::PreparedPartKind::Text(t) = &p.kind {
                        decoded.push(t.clone().into_bytes());
                    }
                }
            }
            PreparedBody::None => {}
        }
    }
    for body in decoded {
        for s in secrets {
            assert!(!contains(&body, s), "decoded body holds `{s}`");
        }
    }
}

fn all_forms() -> Vec<&'static str> {
    vec![TOKEN, TOKEN_FORM, TOKEN_PATH_FORM, PASSWORD, "tok%2FSECRET"]
}

#[tokio::test(flavor = "multi_thread")]
async fn secrets_never_in_stored_bytes() {
    let (_server, dir, mut ws, c) = setup().await;
    let draft = Request {
        method: Method::Post,
        url: "{{baseUrl}}/echo?key={{password}}&t={{token}}".into(),
        headers: vec![kv("X-Token", "{{token}}")],
        auth: Auth::Bearer {
            token: "{{token}}".into(),
        },
        body: Body::Json(r#"{"t":"{{token}}","p":"{{password}}"}"#.into()),
        ..Request::default()
    };
    let (_, stored) = send(&mut ws, c, dir.path(), draft).await;
    // The echo really carried the secrets back in its body.
    let echoed = stored.result.response.as_ref().expect("echo answered");
    assert_eq!(echoed.status, 200);
    let text = String::from_utf8_lossy(&echoed.body).into_owned();
    assert!(text.contains(MASK), "body {text}");
    let json = serde_json::to_string(&stored.result).unwrap();
    for s in all_forms() {
        assert!(!json.contains(s), "json holds `{s}`");
        assert!(!stored.meta.url.contains(s));
    }
    assert_file_clean(&stored, &all_forms());
}

#[tokio::test(flavor = "multi_thread")]
async fn captured_secret_token_masked() {
    let (_server, dir, mut ws, c) = setup().await;
    let draft = Request {
        method: Method::Post,
        url: "{{baseUrl}}/echo".into(),
        headers: vec![kv("X-Access-Token", NEW_TOKEN)],
        body: Body::Json(format!(r#"{{"access_token":"{NEW_TOKEN}"}}"#)),
        captures: vec![Capture {
            var: "token".into(),
            from: "res.body.headers.x-access-token".into(),
            enabled: true,
        }],
        ..Request::default()
    };
    let (_, stored) = send(&mut ws, c, dir.path(), draft).await;
    let cap = &stored.result.captures[0];
    assert_eq!(cap.var, "token");
    assert_eq!(cap.value.as_deref(), Some(MASK), "capture: {cap:?}");
    let json = serde_json::to_string(&stored.result).unwrap();
    assert!(!json.contains(NEW_TOKEN));
    // The echo returned the value in its body and headers; both masked.
    let body = String::from_utf8_lossy(&stored.result.response.as_ref().unwrap().body).into_owned();
    assert!(body.contains(MASK) && !body.contains(NEW_TOKEN), "{body}");
    let sent = stored.result.sent.as_ref().unwrap();
    assert!(
        sent.headers
            .iter()
            .any(|(n, v)| n == "X-Access-Token" && v == MASK),
        "{:?}",
        sent.headers
    );
    assert_file_clean(&stored, &[NEW_TOKEN]);
}

#[tokio::test(flavor = "multi_thread")]
async fn multipart_text_parts_masked_files_kept() {
    let (_server, dir, mut ws, c) = setup().await;
    let draft = Request {
        method: Method::Post,
        url: "{{baseUrl}}/echo".into(),
        body: Body::Multipart(vec![zinne_core::model::Part {
            name: "t".into(),
            value: zinne_core::model::PartValue::Text("{{token}}".into()),
            enabled: true,
        }]),
        ..Request::default()
    };
    let (_, stored) = send(&mut ws, c, dir.path(), draft).await;
    let sent = stored.result.sent.as_ref().unwrap();
    let PreparedBody::Multipart(parts) = &sent.body else {
        panic!("multipart expected")
    };
    assert_eq!(
        parts[0].kind,
        zinne_http::PreparedPartKind::Text(MASK.into())
    );
    assert_file_clean(&stored, &all_forms());
}

#[tokio::test(flavor = "multi_thread")]
async fn written_copy_keeps_references() {
    let (_server, dir, mut ws, c) = setup().await;
    let draft = Request {
        url: "{{baseUrl}}/echo".into(),
        auth: Auth::Bearer {
            token: "{{token}}".into(),
        },
        ..Request::default()
    };
    let (sent_draft, stored) = send(&mut ws, c, dir.path(), draft).await;
    assert!(stored.written.contains("{{token}}"));
    assert!(!stored.written.contains(TOKEN));
    assert_eq!(parse_request(&stored.written).unwrap(), sent_draft);
    assert_eq!(stored.written, write_request(&sent_draft, None));
}

fn hand_result(body: Vec<u8>) -> RunResult {
    RunResult {
        unresolved: vec![],
        sent: Some(PreparedRequest {
            method: "GET".into(),
            url: "http://x/".into(),
            headers: vec![],
            body: PreparedBody::None,
            timeout: None,
            follow_redirects: true,
            skip_tls_verify: false,
        }),
        response: Ok(HttpResponse {
            status: 200,
            reason: "OK".into(),
            headers: vec![],
            body: Bytes::from(body),
            elapsed: Duration::from_millis(7),
            final_url: "http://x/".into(),
            redirects: vec![],
        }),
        asserts: vec![],
        captures: vec![],
        scripts: Default::default(),
        runtime_ops: vec![],
        secret_values: vec![],
    }
}

fn body_of(r: &RunResult) -> Vec<u8> {
    r.response.as_ref().unwrap().body.to_vec()
}

fn secret_mask() -> SentMask {
    SentMask::default().with_values(&["tok-SECRET-123".into()])
}

#[test]
fn large_body_truncated_to_cap() {
    let len = 3 * 1024 * 1024;
    let result = hand_result(vec![b'a'; len]);
    let (masked, truncated) = masked_for_disk(&result, &secret_mask());
    assert!(truncated);
    assert!(body_of(&masked).len() <= MAX_BODY);
    let stored = stored_send(
        meta(Path::new("/c")),
        &Request::default(),
        &result,
        &secret_mask(),
    );
    assert_eq!(stored.meta.size, len as u64);
    assert!(stored.meta.truncated);
    assert!(stored.result.runtime_ops.is_empty());
    assert_eq!(stored.meta.status, Some(200));
    assert_eq!(stored.meta.duration_ms, 7);
}

#[test]
fn small_body_not_truncated() {
    let (masked, truncated) = masked_for_disk(&hand_result(b"hi".to_vec()), &secret_mask());
    assert!(!truncated);
    assert_eq!(body_of(&masked), b"hi");
}

#[test]
fn text_truncation_on_char_boundary() {
    let text = "é".repeat(MAX_BODY / 2 + 10);
    // Odd cap position: the cut falls inside a 2-byte char.
    let body = format!("a{text}").into_bytes();
    let (masked, truncated) = masked_for_disk(&hand_result(body), &secret_mask());
    assert!(truncated);
    let stored = body_of(&masked);
    assert!(stored.len() <= MAX_BODY);
    assert!(String::from_utf8(stored).is_ok());
}

#[test]
fn secret_straddling_the_cap_does_not_leak_a_prefix() {
    let mut body = vec![b'a'; MAX_BODY - 4];
    body.extend_from_slice(b"tok-SECRET-123 tail");
    let (masked, _) = masked_for_disk(&hand_result(body), &secret_mask());
    let stored = body_of(&masked);
    assert!(!contains(&stored, "tok-"), "a secret prefix was stored");
}

#[test]
fn binary_body_stored_unmasked_and_capped() {
    let mut body = vec![0xff, 0x00];
    body.extend_from_slice(b"tok-SECRET-123");
    let small = hand_result(body.clone());
    let (masked, truncated) = masked_for_disk(&small, &secret_mask());
    assert!(!truncated);
    assert_eq!(body_of(&masked), body);

    let mut big = body.clone();
    big.resize(MAX_BODY + 100, 0xfe);
    let (masked, truncated) = masked_for_disk(&hand_result(big.clone()), &secret_mask());
    assert!(truncated);
    assert_eq!(body_of(&masked), big[..MAX_BODY]);
}
