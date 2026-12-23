use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{HttpEngine, HttpSettings, ProxySetting};
use zinne_runner::{
    CaptureResult, Iteration, Limits, RunError, RunInput, RunResult, apply_captures, run,
};

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn settings() -> HttpSettings {
    HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    }
}

/// Temp collection with environment `local` pointing at `base_url`.
fn make_collection(base_url: &str, files: &[(&str, &str)]) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.toml", "version = 1\nname = \"T\"\n");
    write(
        root,
        "environments/local.toml",
        &format!("[vars]\nbaseUrl = \"{base_url}\"\n"),
    );
    for (rel, text) in files {
        write(root, rel, text);
    }
    let c = Collection::load(root).unwrap();
    (dir, c)
}

async fn run_req(c: &Collection, rel: &str, env: Option<&str>, rt: &RuntimeVars) -> RunResult {
    let loc = RelPath::from(rel);
    let request = c.request(&loc).expect("request loaded").clone();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).expect("engine");
    run(
        RunInput {
            collection: c,
            location: &loc,
            request: &request,
            env,
            limits: Limits::default(),
            data: None,
            iteration: Iteration::default(),
            browser: None,
        },
        rt,
        &engine,
        &s,
        CancellationToken::new(),
    )
    .await
}

const LOGIN: &str = r#"name = "Login"
method = "POST"
url = "{{baseUrl}}/login"

[[capture]]
var = "token"
from = "res.body.access_token"
"#;

const ME: &str = r#"name = "Me"
url = "{{baseUrl}}/echo"

[auth]
type = "bearer"
token = "{{token}}"
"#;

fn echoed_auth(r: &RunResult) -> String {
    let resp = r.response.as_ref().expect("response ok");
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    v["headers"]["authorization"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn login_then_me_chains_token() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("auth/login.toml", LOGIN), ("auth/me.toml", ME)],
    );
    let mut rt = RuntimeVars::default();
    let r = run_req(&c, "auth/login.toml", Some("local"), &rt).await;
    assert!(r.response.is_ok());
    assert_eq!(r.captures.len(), 1);
    assert_eq!(apply_captures(&mut rt, Some("local"), &r.captures), 1);
    let r = run_req(&c, "auth/me.toml", Some("local"), &rt).await;
    assert_eq!(echoed_auth(&r), "Bearer T1");
    assert_eq!(rt.env_vars("local").unwrap()["token"], "T1");
}

#[tokio::test]
async fn run_does_not_touch_runtime() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(&srv.base_url, &[("auth/login.toml", LOGIN)]);
    let rt = RuntimeVars::default();
    let r = run_req(&c, "auth/login.toml", Some("local"), &rt).await;
    assert!(rt.env_vars("local").is_none());
    assert_eq!(r.captures[0].value.as_deref(), Some("T1"));
}

#[test]
fn apply_captures_skips_errors() {
    let mut rt = RuntimeVars::default();
    let caps = [CaptureResult {
        var: "token".into(),
        value: None,
        error: Some("no match".into()),
    }];
    assert_eq!(apply_captures(&mut rt, Some("local"), &caps), 0);
    assert_eq!(apply_captures(&mut rt, None, &caps), 0);
    assert!(rt.env_vars("local").is_none());
    let ok = CaptureResult {
        var: "id".into(),
        value: Some("7".into()),
        error: None,
    };
    let mixed = [caps[0].clone(), ok];
    assert_eq!(apply_captures(&mut rt, Some("local"), &mixed), 1);
    assert_eq!(rt.env_vars("local").unwrap().len(), 1);
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.file_name().is_some_and(|n| n == ".local") {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[tokio::test]
async fn captured_token_not_written_to_committed_files() {
    let srv = zinne_testserver::spawn().await;
    let (d, c) = make_collection(&srv.base_url, &[("auth/login.toml", LOGIN)]);
    let mut rt = RuntimeVars::default();
    let r = run_req(&c, "auth/login.toml", Some("local"), &rt).await;
    apply_captures(&mut rt, Some("local"), &r.captures);
    rt.save(d.path()).unwrap();
    let state = fs::read_to_string(d.path().join(".local").join("state.toml")).unwrap();
    assert!(state.contains("T1"), "token should be in .local state");
    let mut files = vec![];
    walk(d.path(), &mut files);
    assert!(!files.is_empty());
    for f in files {
        let bytes = fs::read(&f).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("T1"),
            "{} contains the token",
            f.display()
        );
    }
}

#[tokio::test]
async fn asserts_reported() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "a.toml",
            r#"name = "A"
url = "{{baseUrl}}/echo"

[[assert]]
expr = "res.status"
op = "eq"
value = 200

[[assert]]
expr = "res.status"
op = "eq"
value = 201
"#,
        )],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "a.toml", Some("local"), &rt).await;
    assert_eq!(r.asserts.len(), 2);
    assert!(r.asserts[0].passed && !r.asserts[1].passed);
}

#[tokio::test]
async fn run_reports_unresolved() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "u.toml",
            "name = \"U\"\nurl = \"{{baseUrl}}/echo?x={{nope}}\"\n",
        )],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "u.toml", Some("local"), &rt).await;
    assert!(r.response.is_ok());
    assert_eq!(r.unresolved, vec!["nope".to_owned()]);
    assert!(r.sent.is_some());
}

#[tokio::test]
async fn prepare_error_no_send() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "p.toml",
            r#"name = "P"
method = "POST"
url = "{{baseUrl}}/echo"

[body]
type = "file"
path = "missing.bin"

[[assert]]
expr = "res.status"
op = "eq"
value = 200
"#,
        )],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "p.toml", Some("local"), &rt).await;
    assert!(matches!(r.response, Err(RunError::Prepare(_))));
    assert!(r.sent.is_none());
    assert!(r.asserts.is_empty());
}

#[tokio::test]
async fn http_error_skips_asserts() {
    // Reserve a port, then free it so the connection is refused.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_d, c) = make_collection(
        &format!("http://127.0.0.1:{port}"),
        &[(
            "h.toml",
            r#"name = "H"
url = "{{baseUrl}}/echo"

[[assert]]
expr = "res.status"
op = "eq"
value = 200
"#,
        )],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "h.toml", Some("local"), &rt).await;
    assert!(matches!(r.response, Err(RunError::Http(_))));
    assert!(r.sent.is_some());
    assert!(r.asserts.is_empty() && r.captures.is_empty());
}

#[tokio::test]
#[ignore = "perf job: run with --release"]
async fn overhead_under_5ms() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[("g.toml", "name = \"G\"\nurl = \"{{baseUrl}}/echo\"\n")],
    );
    let loc = RelPath::from("g.toml");
    let request = c.request(&loc).unwrap().clone();
    let s = settings();
    let engine = HttpEngine::new(s.clone()).expect("engine");
    let rt = RuntimeVars::default();
    let mut overheads = Vec::new();
    for i in 0..210 {
        let start = Instant::now();
        let r = run(
            RunInput {
                collection: &c,
                location: &loc,
                request: &request,
                env: Some("local"),
                limits: Limits::default(),
                data: None,
                iteration: Iteration::default(),
                browser: None,
            },
            &rt,
            &engine,
            &s,
            CancellationToken::new(),
        )
        .await;
        let wall = start.elapsed();
        let resp = r.response.expect("response");
        let handle_us: u64 = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("x-handle-us"))
            .and_then(|(_, v)| v.parse().ok())
            .expect("x-handle-us header");
        // The first 10 runs warm the connection and are not measured.
        if i >= 10 {
            overheads.push(wall.saturating_sub(std::time::Duration::from_micros(handle_us)));
        }
    }
    overheads.sort();
    let median = overheads[overheads.len() / 2];
    println!("median overhead: {median:?}");
    assert!(median.as_millis() < 5, "median overhead {median:?}");
}

#[tokio::test]
#[ignore = "perf job: run with --release"]
async fn script_overhead() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[
            ("g.toml", "name = \"G\"\nurl = \"{{baseUrl}}/echo\"\n"),
            (
                "s.toml",
                // Trivial, but observable: a run-local value set in pre is
                // logged in post, so a run that skipped its scripts fails.
                "name = \"S\"\nurl = \"{{baseUrl}}/echo\"\n\n[script]\n\
                 pre = \"pm.variables.set('x', '1')\"\n\
                 post = \"console.log(pm.variables.get('x'))\"\n",
            ),
        ],
    );
    let s = settings();
    let engine = HttpEngine::new(s.clone()).expect("engine");
    let rt = RuntimeVars::default();
    let wall_of = |rel: &str, n: usize| {
        let loc = RelPath::from(rel);
        let request = c.request(&loc).unwrap().clone();
        let (c, s, engine, rt) = (&c, &s, &engine, &rt);
        async move {
            let mut walls = Vec::new();
            let mut last = None;
            for i in 0..n {
                let start = Instant::now();
                let r = run(
                    RunInput {
                        collection: c,
                        location: &loc,
                        request: &request,
                        env: Some("local"),
                        limits: Limits::default(),
                        data: None,
                        iteration: Iteration::default(),
                        browser: None,
                    },
                    rt,
                    engine,
                    s,
                    CancellationToken::new(),
                )
                .await;
                let wall = start.elapsed();
                assert!(r.response.is_ok(), "{:?}", r.response.err());
                if i >= 10 {
                    walls.push(wall);
                }
                last = Some(r);
            }
            walls.sort();
            (walls[walls.len() / 2], last.expect("at least one run"))
        }
    };
    let (plain, r) = wall_of("g.toml", 210).await;
    assert!(r.scripts.is_empty(), "{:?}", r.scripts);
    let (scripted, r) = wall_of("s.toml", 210).await;
    // The scripts really ran, both phases, without failing.
    assert!(r.scripts.failures.is_empty(), "{:?}", r.scripts.failures);
    let console: Vec<&str> = r.scripts.console.iter().map(|e| e.text.as_str()).collect();
    assert_eq!(console, ["1"]);
    let overhead = scripted.saturating_sub(plain);
    println!("script_overhead_us={}", overhead.as_micros());
    assert!(overhead.as_millis() < 25, "script overhead {overhead:?}");
}

#[tokio::test]
async fn repeated_request_header_sends_all_values() {
    let srv = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &srv.base_url,
        &[(
            "h.toml",
            "name = \"H\"\nurl = \"{{baseUrl}}/echo\"\n\n[headers]\nAccept = [\"a\", \"b\"]\n",
        )],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "h.toml", Some("local"), &rt).await;
    let resp = r.response.as_ref().expect("response ok");
    let v: Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(v["headers"]["accept"].as_str().unwrap(), "a, b");
}

#[tokio::test]
async fn digest_auth_is_answered_and_shown_as_sent() {
    let s = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &s.base_url,
        &[(
            "d.toml",
            "name = \"D\"\nurl = \"{{baseUrl}}/digest\"\n\n[auth]\ntype = \"digest\"\n\
             username = \"u\"\npassword = \"p\"\n",
        )],
    );
    let r = run_req(&c, "d.toml", Some("local"), &RuntimeVars::default()).await;
    assert_eq!(r.response.unwrap().status, 200);
    let sent = r.sent.unwrap();
    let auth: Vec<_> = sent
        .headers
        .iter()
        .filter(|(n, _)| n == "Authorization")
        .collect();
    assert_eq!(auth.len(), 1);
    assert!(auth[0].1.starts_with("Digest username=\"u\""), "{auth:?}");
}

#[tokio::test]
async fn aws_signature_is_sent_and_shown() {
    let s = zinne_testserver::spawn().await;
    let toml = |extra: &str| {
        format!(
            "name = \"A\"\nurl = \"{{{{baseUrl}}}}/echo\"\n\n[params]\nq = \"a b\"\n\n{extra}\
             [auth]\ntype = \"aws-sigv4\"\naccess_key = \"AK\"\nsecret_key = \"hidden\"\n\
             region = \"r\"\n"
        )
    };
    let (_d, c) = make_collection(
        &s.base_url,
        &[
            ("ok.toml", &(toml("") + "service = \"sqs\"\n")),
            ("none.toml", &toml("")),
            (
                "mine.toml",
                &toml("[headers]\nAuthorization = \"mine\"\n\n"),
            ),
        ],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "ok.toml", Some("local"), &rt).await;
    let got: Value = serde_json::from_slice(&r.response.unwrap().body).unwrap();
    let sent = r.sent.unwrap();
    assert_eq!(got["query"], "q=a%20b");
    assert!(sent.url.ends_with("/echo?q=a%20b"), "{}", sent.url);
    for name in ["Authorization", "X-Amz-Date"] {
        let (_, v) = sent.headers.iter().find(|(n, _)| n == name).unwrap();
        assert_eq!(got["headers"][name.to_lowercase()], v.as_str());
        assert!(!v.contains("hidden"));
    }

    let r = run_req(&c, "none.toml", Some("local"), &rt).await;
    assert_eq!(
        r.response.unwrap_err().to_string(),
        "AWS Signature: the service is empty"
    );
    // An explicit header takes the signature's place, so nothing is missing.
    let r = run_req(&c, "mine.toml", Some("local"), &rt).await;
    let got: Value = serde_json::from_slice(&r.response.unwrap().body).unwrap();
    assert_eq!(got["headers"]["authorization"], "mine");
    assert_eq!(got["headers"]["x-amz-date"], Value::Null);
}

/// Without anyone to hold the connection (a collection run) a WebSocket is
/// opened, checked and closed; an HTTP answer is a failure.
#[tokio::test]
async fn websocket_handshake_is_checked() {
    let s = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &s.base_url,
        &[
            (
                "ok.toml",
                "name = \"Ok\"\nmethod = \"WS\"\nurl = \"{{baseUrl}}/ws/echo\"\n[headers]\nSec-WebSocket-Protocol = \"chat\"\n[body]\ntype = \"text\"\ncontent = \"unused\"\n[[assert]]\nexpr = \"res.status\"\nop = \"eq\"\nvalue = 101\n[[capture]]\nvar = \"proto\"\nfrom = \"res.headers.sec-websocket-protocol\"\n",
            ),
            (
                "refused.toml",
                "name = \"No\"\nmethod = \"WS\"\nurl = \"{{baseUrl}}/status/403\"\n",
            ),
            (
                "wrong.toml",
                "name = \"Wrong\"\nurl = \"ws://127.0.0.1:1/\"\n",
            ),
        ],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "ok.toml", Some("local"), &rt).await;
    assert!(zinne_runner::step_passed(&r), "{r:?}");
    assert_eq!(r.captures[0].value.as_ref().unwrap(), "chat");
    let sent = r.sent.unwrap();
    assert!(sent.url.starts_with("ws://"), "{}", sent.url);
    assert!(sent.headers.iter().any(|(n, _)| n == "Sec-WebSocket-Key"));
    assert!(!sent.headers.iter().any(|(n, _)| n == "Content-Type"));

    let r = run_req(&c, "refused.toml", Some("local"), &rt).await;
    let e = r.response.unwrap_err();
    assert!(
        matches!(e, RunError::NoWebSocket { status: 403, .. }),
        "{e:?}"
    );
    assert!(r.sent.is_some());

    let r = run_req(&c, "wrong.toml", Some("local"), &rt).await;
    let e = r.response.unwrap_err().to_string();
    assert!(e.contains("WS method"), "{e}");
}

/// Which requests with a GraphQL body go over a WebSocket.
#[tokio::test]
async fn subscriptions_open_a_websocket() {
    let s = zinne_testserver::spawn().await;
    let ws_base = s.base_url.replacen("http", "ws", 1);
    let file = |url: &str, query: &str, more: &str| {
        format!(
            "name = \"G\"\nmethod = \"POST\"\nurl = \"{url}\"\n{more}\n[body]\ntype = \"graphql\"\nquery = '{query}'\n"
        )
    };
    let sub = "subscription { count }";
    let files = [
        ("sub.toml", file("{{baseUrl}}/graphql", sub, "")),
        (
            "ws-query.toml",
            file(&format!("{ws_base}/graphql"), "{ a }", ""),
        ),
        ("query.toml", file("{{baseUrl}}/graphql", "{ a }", "")),
        (
            "sse.toml",
            file(
                "{{baseUrl}}/graphql",
                sub,
                "[headers]\nAccept = \"text/event-stream\"",
            ),
        ),
        (
            "own.toml",
            file(
                "{{baseUrl}}/ws/graphql-legacy",
                sub,
                "[headers]\nsec-websocket-protocol = \"graphql-ws\"",
            ),
        ),
        (
            "params.toml",
            file("{{baseUrl}}/graphql", sub, "") + "connection = \"[1]\"\n",
        ),
        (
            "introspect.toml",
            file(
                &format!("{ws_base}/graphql"),
                "query IntrospectionQuery { __schema { queryType { name } } }",
                "",
            ) + "operation = \"IntrospectionQuery\"\n",
        ),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let (_d, c) = make_collection(&s.base_url, &files);
    let rt = RuntimeVars::default();
    for (rel, status, method) in [
        ("sub.toml", 101, "WS"),
        ("ws-query.toml", 101, "WS"),
        ("own.toml", 101, "WS"),
        ("query.toml", 200, "POST"),
        ("sse.toml", 200, "POST"),
        ("introspect.toml", 200, "POST"),
    ] {
        let r = run_req(&c, rel, Some("local"), &rt).await;
        let sent = r.sent.as_ref().unwrap();
        assert_eq!(sent.method, method, "{rel}");
        assert_eq!(r.response.as_ref().unwrap().status, status, "{rel}");
        let offers: Vec<_> = sent
            .headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("sec-websocket-protocol"))
            .map(|(_, v)| v.as_str())
            .collect();
        match rel {
            "own.toml" => assert_eq!(offers, ["graphql-ws"]),
            _ if method == "WS" => assert_eq!(offers, ["graphql-ws, graphql-transport-ws"]),
            _ => assert!(offers.is_empty()),
        }
    }
    let r = run_req(&c, "params.toml", Some("local"), &rt).await;
    let e = r.response.unwrap_err().to_string();
    assert!(e.contains("connection params"), "{e}");
}

/// Where nobody watches, an event stream is a body like any other, within
/// the request's time.
#[tokio::test]
async fn event_streams_in_an_unattended_run() {
    let s = zinne_testserver::spawn().await;
    let (_d, c) = make_collection(
        &s.base_url,
        &[
            ("three.toml", "name = \"T\"\nurl = \"{{baseUrl}}/sse/3\"\n"),
            (
                "forever.toml",
                "name = \"F\"\nurl = \"{{baseUrl}}/sse/forever\"\n\n[settings]\ntimeout_ms = 300\n",
            ),
        ],
    );
    let rt = RuntimeVars::default();
    let r = run_req(&c, "three.toml", Some("local"), &rt).await;
    let body = r.response.unwrap().body;
    assert!(String::from_utf8_lossy(&body).contains("{\"n\":3}"));
    let r = run_req(&c, "forever.toml", Some("local"), &rt).await;
    assert_eq!(
        r.response,
        Err(RunError::Http(zinne_http::HttpError::Timeout))
    );
}
