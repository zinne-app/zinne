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
use zinne_workspace::history::{collection_secrets, masked_for_disk, stored_send};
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
    let stored = stored_send(meta(root), &tab.draft, result, &tab.sent_mask, &[]);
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
    vec![TOKEN, TOKEN_FORM, TOKEN_PATH_FORM, PASSWORD]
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
        next_request: None,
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
    let (masked, truncated) = masked_for_disk(&result, &secret_mask(), &[]);
    assert!(truncated);
    assert!(body_of(&masked).len() <= MAX_BODY);
    let stored = stored_send(
        meta(Path::new("/c")),
        &Request::default(),
        &result,
        &secret_mask(),
        &[],
    );
    assert_eq!(stored.meta.size, len as u64);
    assert!(stored.meta.truncated);
    assert!(stored.result.runtime_ops.is_empty());
    assert_eq!(stored.meta.status, Some(200));
    assert_eq!(stored.meta.duration_ms, 7);
}

#[test]
fn small_body_not_truncated() {
    let (masked, truncated) = masked_for_disk(&hand_result(b"hi".to_vec()), &secret_mask(), &[]);
    assert!(!truncated);
    assert_eq!(body_of(&masked), b"hi");
}

#[test]
fn text_truncation_on_char_boundary() {
    let text = "é".repeat(MAX_BODY / 2 + 10);
    // Odd cap position: the cut falls inside a 2-byte char.
    let body = format!("a{text}").into_bytes();
    let (masked, truncated) = masked_for_disk(&hand_result(body), &secret_mask(), &[]);
    assert!(truncated);
    let stored = body_of(&masked);
    assert!(stored.len() <= MAX_BODY);
    assert!(String::from_utf8(stored).is_ok());
}

#[test]
fn secret_straddling_the_cap_does_not_leak_a_prefix() {
    let mut body = vec![b'a'; MAX_BODY - 4];
    body.extend_from_slice(b"tok-SECRET-123 tail");
    let (masked, _) = masked_for_disk(&hand_result(body), &secret_mask(), &[]);
    let stored = body_of(&masked);
    assert!(!contains(&stored, "tok-"), "a secret prefix was stored");
}

#[test]
fn binary_body_stored_unmasked_and_capped() {
    let mut body = vec![0xff, 0x00];
    body.extend_from_slice(b"tok-SECRET-123");
    let small = hand_result(body.clone());
    let (masked, truncated) = masked_for_disk(&small, &secret_mask(), &[]);
    assert!(!truncated);
    assert_eq!(body_of(&masked), body);

    let mut big = body.clone();
    big.resize(MAX_BODY + 100, 0xfe);
    let (masked, truncated) = masked_for_disk(&hand_result(big.clone()), &secret_mask(), &[]);
    assert!(truncated);
    assert_eq!(body_of(&masked), big[..MAX_BODY]);
}

#[test]
fn large_sent_body_capped_like_the_response() {
    let mut result = hand_result(b"ok".to_vec());
    result.sent.as_mut().unwrap().body = PreparedBody::Bytes(vec![b'b'; 3 * 1024 * 1024]);
    let stored = stored_send(
        meta(Path::new("/c")),
        &Request::default(),
        &result,
        &secret_mask(),
        &[],
    );
    let PreparedBody::Bytes(b) = &stored.result.sent.as_ref().unwrap().body else {
        panic!("bytes expected")
    };
    assert_eq!(b.len(), MAX_BODY);
    // `truncated` is about the response body only.
    assert!(!stored.meta.truncated);
}

#[test]
fn written_masks_values_not_references_or_keys() {
    let mask = SentMask::default().with_values(&["user".into(), "url".into()]);
    let draft = Request {
        name: "my user".into(),
        url: "{{userId}}/url?q=user".into(),
        headers: vec![kv("X-Url", "{{user}}")],
        ..Request::default()
    };
    let stored = stored_send(
        meta(Path::new("/c")),
        &draft,
        &hand_result(vec![]),
        &mask,
        &[],
    );
    let expected = Request {
        name: format!("my {MASK}"),
        url: format!("{{{{userId}}}}/{MASK}?q={MASK}"),
        headers: vec![kv("X-Url", "{{user}}")],
        ..Request::default()
    };
    assert_eq!(parse_request(&stored.written).unwrap(), expected);
    assert!(stored.written.contains("{{userId}}") && stored.written.contains("{{user}}"));
}

#[test]
fn error_text_masked() {
    let mut result = hand_result(vec![]);
    result.response =
        Err(zinne_http::HttpError::Connect("refused for tok-SECRET-123".into()).into());
    let stored = stored_send(
        meta(Path::new("/c")),
        &Request::default(),
        &result,
        &secret_mask(),
        &[],
    );
    let error = stored.meta.error.clone().unwrap();
    assert!(
        !error.contains("tok-SECRET-123") && error.contains(MASK),
        "{error}"
    );
    assert_eq!(stored.meta.status, None);
    let json = serde_json::to_string(&stored.result).unwrap();
    assert!(!json.contains("tok-SECRET-123"));
}

#[test]
fn assert_expr_redirects_reason_and_file_paths_masked() {
    let mut result = hand_result(vec![]);
    result.asserts.push(zinne_runner::AssertResult {
        expr: "res.body.tok-SECRET-123".into(),
        op: zinne_core::model::AssertOp::Exists,
        expected: None,
        actual: None,
        passed: false,
        message: String::new(),
    });
    let r = result.response.as_mut().unwrap();
    r.reason = "OK tok-SECRET-123".into();
    r.redirects.push(zinne_http::RedirectHop {
        status: 302,
        url: "http://x/?k=tok-SECRET-123".into(),
    });
    result.sent.as_mut().unwrap().body = PreparedBody::Multipart(vec![zinne_http::PreparedPart {
        name: "f".into(),
        kind: zinne_http::PreparedPartKind::File {
            path: "/data/tok-SECRET-123.bin".into(),
        },
    }]);
    let (masked, _) = masked_for_disk(&result, &secret_mask(), &[]);
    let json = serde_json::to_string(&masked).unwrap();
    assert!(!json.contains("tok-SECRET-123"), "{json}");
    assert_eq!(masked.asserts[0].expr, format!("res.body.{MASK}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn reflected_basic_credential_masked() {
    let (_server, dir, mut ws, c) = setup().await;
    let draft = Request {
        url: "{{baseUrl}}/echo".into(),
        auth: Auth::Basic {
            username: "alice".into(),
            password: "{{password}}".into(),
        },
        ..Request::default()
    };
    let t = ws.new_draft(c);
    ws.update_draft(t, move |r| *r = draft);
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    // The raw credential the server saw and will echo back.
    let raw = finished
        .result
        .sent
        .as_ref()
        .unwrap()
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("authorization"))
        .map(|(_, v)| v.clone())
        .unwrap();
    let credential = raw.strip_prefix("Basic ").unwrap().to_string();
    let stored = stored_send(
        meta(dir.path()),
        &ws.tab(t).unwrap().draft,
        &finished.result,
        &finished.mask,
        &[],
    );
    let body = String::from_utf8_lossy(&stored.result.response.as_ref().unwrap().body).into_owned();
    assert!(
        body.contains("authorization"),
        "echo shows the header: {body}"
    );
    assert_file_clean(&stored, &[&credential, PASSWORD]);
}

#[tokio::test(flavor = "multi_thread")]
async fn console_output_with_captured_secret_masked() {
    let (_server, dir, mut ws, c) = setup().await;
    let draft = Request {
        method: Method::Post,
        url: "{{baseUrl}}/echo".into(),
        headers: vec![kv("X-Access-Token", NEW_TOKEN)],
        captures: vec![Capture {
            var: "token".into(),
            from: "res.body.headers.x-access-token".into(),
            enabled: true,
        }],
        scripts: zinne_core::model::Scripts {
            pre: String::new(),
            post: "console.log('got ' + pm.response.json().headers['x-access-token']);".into(),
        },
        ..Request::default()
    };
    let (_, stored) = send(&mut ws, c, dir.path(), draft).await;
    let console = &stored.result.scripts.console;
    assert!(
        console.iter().any(|e| e.text.contains(MASK)),
        "console: {console:?}"
    );
    assert_file_clean(&stored, &[NEW_TOKEN]);
}

/// A body far over the cap is cut before it is masked; when masking shrinks
/// it (long secrets become a short mask), the secret cut in half by that
/// first cut must not end up in the stored prefix.
#[test]
fn precut_body_never_keeps_a_half_secret() {
    let secret: String = (0..200)
        .map(|i| char::from(b'A' + (i % 26) as u8))
        .collect();
    let body = secret.repeat(3 * MAX_BODY / secret.len()).into_bytes();
    let secrets = vec![secret.clone()];
    let (masked, truncated) = masked_for_disk(&hand_result(body), &SentMask::default(), &secrets);
    assert!(truncated);
    let stored = body_of(&masked);
    assert!(stored.len() <= MAX_BODY);
    assert!(
        !contains(&stored, &secret[..10]),
        "a half secret was stored"
    );
    assert!(contains(&stored, MASK));
}

/// Secrets passed in (another environment's, say) are masked on disk even
/// when the run's own mask is empty.
#[test]
fn passed_secrets_masked_everywhere() {
    let mut result = hand_result(b"{\"k\":\"lit-SECRET-9\"}".to_vec());
    if let Some(sent) = &mut result.sent {
        sent.url = "http://x/?k=lit-SECRET-9".into();
        sent.headers = vec![("X-Key".into(), "lit-SECRET-9".into())];
    }
    let stored = stored_send(
        meta(Path::new("/c")),
        &Request::default(),
        &result,
        &SentMask::default(),
        &["lit-SECRET-9".to_string()],
    );
    let json = serde_json::to_string(&stored.result).unwrap();
    assert!(!json.contains("lit-SECRET-9"), "{json}");
    assert!(!contains(&body_of(&stored.result), "lit-SECRET-9"));
    assert!(!stored.meta.url.contains("lit-SECRET-9"));
}

/// A long secret that embeds a shorter one, cut in half by the first cut:
/// masking the shorter one inside the half grows that tail past what a
/// fixed-size tail drop removes, so no prefix of the long one may survive.
#[test]
fn precut_half_of_a_secret_holding_another_secret_is_not_kept() {
    let long = format!("ZQXWVUTSRP{}", "abc".repeat(30));
    let shrink = "QWERTYUIOP".repeat(10);
    let secrets = vec![long.clone(), "abc".to_string(), shrink.clone()];
    let longest = SentMask::default().with_values(&secrets).longest_len();
    let mut body = shrink.repeat(1000);
    body.push_str(&"x".repeat(MAX_BODY + longest - 50 - body.len()));
    body.push_str(&long);
    body.push_str(&"y".repeat(MAX_BODY));
    let (masked, truncated) = masked_for_disk(
        &hand_result(body.into_bytes()),
        &SentMask::default(),
        &secrets,
    );
    assert!(truncated);
    let stored = body_of(&masked);
    assert!(stored.len() <= MAX_BODY);
    assert!(
        !contains(&stored, "ZQXWVUTSRP"),
        "a prefix of the long secret was stored"
    );
}

/// A secret that ends before the first cut but overlaps another secret the
/// cut splits: neither may leave a fragment.
#[test]
fn precut_split_chain_of_overlapping_secrets_leaves_no_fragment() {
    let first = format!("FIRSTSECRET{}", "q".repeat(40));
    let second = format!("{}SECONDSECRET{}", "q".repeat(30), "z".repeat(40));
    let secrets = vec![first.clone(), second.clone()];
    let longest = SentMask::default().with_values(&secrets).longest_len();
    let shrink = "QWERTYUIOP".repeat(10);
    let mut all = secrets.clone();
    all.push(shrink.clone());
    // `first` then `second` overlapping on their shared `q`s, the cut landing
    // inside `second` after `first` has ended.
    let joined = format!(
        "FIRSTSECRET{}SECONDSECRET{}",
        "q".repeat(40),
        "z".repeat(40)
    );
    assert!(joined.contains(&first) && joined.contains(&second));
    let mut body = shrink.repeat(1000);
    let first_end = MAX_BODY + longest - 20;
    body.push_str(&"x".repeat(first_end - first.len() - body.len()));
    body.push_str(&joined);
    body.push_str(&"y".repeat(MAX_BODY));
    let (masked, truncated) =
        masked_for_disk(&hand_result(body.into_bytes()), &SentMask::default(), &all);
    assert!(truncated);
    let stored = body_of(&masked);
    assert!(
        !contains(&stored, "FIRSTSE"),
        "a fragment of the first secret was stored"
    );
    assert!(
        !contains(&stored, "SECONDSE"),
        "a fragment of the second secret was stored"
    );
}

/// A long run of a self-overlapping secret past the cap is handled in one
/// step and masks to one mark, not walked back byte by byte.
#[test]
fn long_run_of_a_self_overlapping_secret_is_fast() {
    let body = "a".repeat(3 * MAX_BODY).into_bytes();
    let secrets = vec!["aaa".to_string()];
    let started = std::time::Instant::now();
    let (masked, truncated) = masked_for_disk(&hand_result(body), &SentMask::default(), &secrets);
    assert!(truncated);
    assert!(!contains(&body_of(&masked), "aa"));
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

/// The runner's reference token script (spec §1), its token URL made to
/// carry the client secret too.
fn token_script() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../zinne-runner/tests/fixtures/token_script.js");
    let script = fs::read_to_string(path).unwrap();
    let from = r#"url: pm.environment.get("authUrl")"#;
    assert!(script.contains(from), "the fixture changed");
    script.replace(from, r#"url: "{{authUrl}}?s={{clientSecret}}""#)
}

/// A collection whose `local` declares `clientSecret` (`secret`, which the
/// test server's `/token` expects) and `token` secret.
async fn token_setup() -> (TestServer, TempDir, Workspace, CollectionId) {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let base = &server.base_url;
    for (rel, text) in [
        ("collection.toml", "version = 1\nname = \"T\"\n".to_string()),
        (
            "environments/local.toml",
            format!(
                "secrets = [\"clientSecret\", \"token\"]\n\n[vars]\nbaseUrl = \"{base}\"\n\
                 authUrl = \"{base}/token\"\nclientId = \"id\"\n"
            ),
        ),
        (
            ".local/secrets/local.toml",
            "[vars]\nclientSecret = \"secret\"\n".to_string(),
        ),
    ] {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(root).unwrap();
    ws.set_active_env(c, Some("local".to_string()));
    (server, dir, ws, c)
}

/// §4.6: the client secret, the token it buys and the Basic credential
/// built from them never reach the dock's script report or the history
/// record through a `pm.sendRequest` call.
#[tokio::test(flavor = "multi_thread")]
async fn script_request_secrets_are_masked() {
    let (_server, dir, mut ws, c) = token_setup().await;
    let draft = Request {
        url: "{{baseUrl}}/echo".into(),
        auth: Auth::Bearer {
            token: "{{token}}".into(),
        },
        scripts: zinne_core::model::Scripts {
            pre: token_script(),
            post: String::new(),
        },
        ..Request::default()
    };
    let t = ws.new_draft(c);
    ws.update_draft(t, move |r| *r = draft);
    let ticket = ws.start_run(t, &Handle::current()).unwrap();
    let finished = ticket.join.await.unwrap();
    ws.finish_run(t, ticket.run_id, ticket.env_at_send, finished);
    let tab = ws.tab(t).unwrap();
    let RunState::Done(result) = &tab.run else {
        panic!("run did not finish")
    };
    let leaks = ["secret", "tok-123", "aWQ6c2VjcmV0"];

    // The call really happened, and bought the token the request sent.
    let [exchange] = result.scripts.requests.as_slice() else {
        panic!("one script call expected: {:?}", result.scripts)
    };
    assert_eq!(exchange.outcome.as_ref().map(|s| s.status), Ok(200));
    assert!(exchange.url.contains(MASK), "{}", exchange.url);
    let sent = result.sent.as_ref().unwrap();
    assert!(
        sent.headers
            .iter()
            .any(|(n, v)| n.eq_ignore_ascii_case("authorization") && v == "Bearer tok-123"),
        "{:?}",
        sent.headers
    );

    // The dock: what `mask_result` covers (the rest is masked on render).
    let dock = serde_json::to_string(&result.scripts).unwrap();
    for s in leaks {
        assert!(!dock.contains(s), "dock scripts hold `{s}`: {dock}");
    }

    // History, built the way the recorder builds it.
    let open = ws.collection(c).unwrap();
    let secrets = collection_secrets(&open.collection, Some("local"), &open.runtime);
    let stored = stored_send(
        meta(dir.path()),
        &tab.draft,
        result,
        &tab.sent_mask,
        &secrets,
    );
    let record = serde_json::to_string(&stored.result).unwrap();
    for s in leaks {
        assert!(!record.contains(s), "history holds `{s}`: {record}");
        assert!(!stored.meta.url.contains(s));
    }
    let [exchange] = stored.result.scripts.requests.as_slice() else {
        panic!("the call is stored")
    };
    assert!(exchange.url.contains(MASK), "{}", exchange.url);
    assert_file_clean(&stored, &leaks);
}

/// A record stored before script calls were recorded still loads.
#[test]
fn old_history_record_loads() {
    let mut json = serde_json::to_value(hand_result(vec![])).unwrap();
    let scripts = json["scripts"].as_object_mut().unwrap();
    assert!(scripts.remove("requests").is_some());
    let result: RunResult = serde_json::from_value(json).unwrap();
    assert!(result.scripts.requests.is_empty());
}
