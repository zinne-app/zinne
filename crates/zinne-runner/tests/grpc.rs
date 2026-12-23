//! gRPC requests from a collection's files to the test server.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zinne_core::collection::{Collection, RelPath};
use zinne_core::runtime::RuntimeVars;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, Live, LiveEvent, PreparedBody, ProxySetting,
};
use zinne_runner::{
    GrpcOutbox, Interactive, Iteration, Limits, PrepareError, RunError, RunInput, RunResult,
    fetch_grpc_schema, known_grpc_schema, run, run_interactive, step_passed,
};
use zinne_testserver::TestServer;
use zinne_testserver::grpc::{Reflection, proto_dir, routes};

/// Long enough for a loaded machine.
const PATIENCE: Duration = Duration::from_secs(20);

struct Setup {
    collection: Collection,
    engine: HttpEngine,
    settings: HttpSettings,
    dir: tempfile::TempDir,
    server: TestServer,
}

fn copy_protos(to: &Path) {
    fs::create_dir_all(to.join("zinne")).unwrap();
    for file in ["zinne/echo.proto", "zinne/word.proto"] {
        fs::copy(proto_dir().join(file), to.join(file)).unwrap();
    }
}

/// A collection of `files`, each a name and what follows its URL and the
/// `GRPC` method, with the variables `host` and `name`.
async fn setup(reflection: Reflection, files: &[(&str, &str)]) -> Setup {
    let server = zinne_testserver::serve(routes(reflection)).await;
    let dir = tempfile::tempdir().unwrap();
    let write = |rel: &str, text: &str| fs::write(dir.path().join(rel), text).unwrap();
    let host = server.base_url.strip_prefix("http://").unwrap();
    write(
        "collection.toml",
        &format!("version = 1\nname = \"T\"\n[vars]\nhost = \"{host}\"\nname = \"Ann\"\n"),
    );
    for (name, text) in files {
        let head = format!("name = \"{name}\"\nmethod = \"GRPC\"\nurl = \"{{{{host}}}}\"\n");
        write(&format!("{name}.toml"), &format!("{head}{text}"));
    }
    copy_protos(&dir.path().join("protos"));
    let settings = HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    };
    Setup {
        collection: Collection::load(dir.path()).unwrap(),
        engine: HttpEngine::new(settings.clone()).unwrap(),
        settings,
        dir,
        server,
    }
}

impl Setup {
    /// The input for running `name`, handed to `f`.
    async fn with<T>(&self, name: &str, f: impl AsyncFnOnce(RunInput<'_>) -> T) -> T {
        let location = RelPath::from(format!("{name}.toml").as_str());
        let request = self.collection.request(&location).expect("loaded").clone();
        f(RunInput {
            collection: &self.collection,
            location: &location,
            request: &request,
            env: None,
            limits: Limits::default(),
            data: None,
            iteration: Iteration::default(),
            browser: None,
        })
        .await
    }

    async fn run(&self, name: &str) -> RunResult {
        let runtime = RuntimeVars::default();
        self.with(name, async |input| {
            let cancel = CancellationToken::new();
            run(input, &runtime, &self.engine, &self.settings, cancel).await
        })
        .await
    }
}

fn body(r: &RunResult) -> Value {
    let response = r.response.as_ref().expect("a response");
    serde_json::from_slice(&response.body).unwrap()
}

fn error(r: &RunResult) -> String {
    r.response.as_ref().unwrap_err().to_string()
}

const SAY: &str = r#"
[grpc]
method = "zinne.test.Echo/Say"

[[message]]
type = "json"
content = '{"text": "hi {{name}}", "count": 3}'

[[message]]
content = '{"text": "not sent"}'
"#;

#[tokio::test]
async fn a_unary_call_with_checks_captures_and_scripts() {
    let more = r#"
[headers]
X-Trace = "t-{{name}}"
Content-Type = "application/json"

[auth]
type = "bearer"
token = "s3cret"

[[assert]]
expr = "res.status"
op = "eq"
value = 0

[[assert]]
expr = "res.body.text"
op = "eq"
value = "hi Bob"

[[assert]]
expr = "res.headers.grpc-status"
op = "eq"
value = "0"

[[capture]]
var = "number"
from = "res.body.number"

[script]
pre = "pm.variables.set('name', 'Bob')"
post = "pm.test('json', () => pm.expect(pm.response.json().number).to.eql(3)); pm.test('ok', () => pm.expect(pm.response.code).to.eql(0))"
"#;
    // Its own headers come before the tables that follow them.
    let s = setup(Reflection::Both, &[("say", &format!("{more}{SAY}"))]).await;
    let r = s.run("say").await;
    let response = r.response.as_ref().unwrap();
    assert_eq!((response.status, response.reason.as_str()), (0, "OK"));
    assert!(step_passed(&r), "{:?} {:?}", r.asserts, r.scripts);
    assert_eq!((r.asserts.len(), r.scripts.tests.len()), (3, 2));
    assert_eq!(r.captures[0].value.as_deref(), Some("3"));
    let metadata = &body(&r)["metadata"];
    assert_eq!(metadata["x-trace"], json!("t-Bob"));
    assert_eq!(metadata["authorization"], json!("Bearer s3cret"));
    let sent = r.sent.unwrap();
    assert_eq!(sent.method, "GRPC");
    assert_eq!(
        sent.url,
        format!("{}/zinne.test.Echo/Say", s.server.base_url)
    );
    let json = br#"{"text": "hi Bob", "count": 3}"#.to_vec();
    assert_eq!(sent.body, PreparedBody::Bytes(json));
    let types: Vec<_> = sent
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .collect();
    assert_eq!(types.len(), 1);
    assert_eq!(types[0].1, "application/grpc");
}

#[tokio::test]
async fn proto_files_need_no_reflection() {
    let with = |lines: &str| SAY.replace("Echo/Say\"\n", &format!("Echo/Say\"\n{lines}\n"));
    let nested = "protos = [\"protos/zinne/echo.proto\"]";
    let s = setup(
        Reflection::None,
        &[
            ("none", SAY),
            ("no-import", &with(nested)),
            (
                "yes",
                &with(&format!("{nested}\nimport_paths = [\"protos\"]")),
            ),
            ("missing", &with("protos = [\"nope.proto\"]")),
            (
                "no-dir",
                &with(&format!("{nested}\nimport_paths = [\"nope\"]")),
            ),
            ("outside", &with("protos = [\"{{up}}/x.proto\"]")),
        ],
    )
    .await;
    assert_eq!(body(&s.run("yes").await)["text"], json!("hi Ann"));
    let e = error(&s.run("none").await);
    assert!(e.contains("doesn't offer reflection"), "{e}");
    let e = error(&s.run("no-import").await);
    assert!(e.contains("zinne/word.proto"), "{e}");
    for name in ["missing", "no-dir"] {
        let r = s.run(name).await;
        assert!(
            matches!(&r.response, Err(RunError::Prepare(PrepareError::FileNotFound(p))) if p.to_string_lossy().contains("nope")),
            "{name}: {:?}",
            r.response
        );
        assert!(r.sent.is_none());
    }
    // The files are read again for each call.
    let file = s.dir.path().join("protos/zinne/word.proto");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("string text = 1;", "string words = 1;")).unwrap();
    let e = error(&s.run("yes").await);
    assert!(e.contains("zinne.test.Word") && e.contains("text"), "{e}");
}

#[tokio::test]
async fn reflection_of_every_kind() {
    let auth = "\n[auth]\ntype = \"basic\"\nusername = \"u\"\npassword = \"p\"\n";
    let files = [("say", SAY), ("signed", &format!("{auth}{SAY}"))];
    let s = setup(Reflection::Alpha, &files).await;
    assert_eq!(body(&s.run("say").await)["text"], json!("hi Ann"));

    let s = setup(Reflection::Guarded, &files).await;
    let e = error(&s.run("say").await);
    assert!(e.contains("16 UNAUTHENTICATED · who are you?"), "{e}");
    assert!(known_grpc_schema(&s.server.base_url).is_none());
    assert_eq!(body(&s.run("signed").await)["text"], json!("hi Ann"));
    // Now that the methods are known, there is no need to ask.
    assert!(known_grpc_schema(&s.server.base_url).is_some());
    assert_eq!(body(&s.run("say").await)["text"], json!("hi Ann"));
}

#[tokio::test]
async fn a_schema_without_a_call() {
    let post = "\n[script]\npre = \"pm.variables.set('host', pm.variables.get('other'))\"\npost = \"throw 1\"\n";
    let s = setup(Reflection::Both, &[("say", &format!("{post}{SAY}"))]).await;
    let mut runtime = RuntimeVars::default();
    runtime.set_collection("other", s.server.base_url.clone());
    let fetch = async |input: RunInput<'_>| {
        let cancel = CancellationToken::new();
        fetch_grpc_schema(input, &runtime, &s.engine, &s.settings, cancel).await
    };
    let (r, schema) = s.with("say", fetch).await;
    assert!(r.response.is_ok() && r.scripts.failures.is_empty());
    let services = schema.unwrap().services();
    assert_eq!(services.len(), 1);
    assert_eq!(services[0].methods.len(), 4);
}

fn stream(method: &str, messages: &[&str]) -> String {
    let mut text = format!("\n[grpc]\nmethod = \"zinne.test.Echo/{method}\"\n");
    for m in messages {
        text.push_str(&format!("\n[[message]]\ncontent = '{m}'\n"));
    }
    text
}

/// Run without anyone watching, a call sends every message it has.
#[tokio::test]
async fn streams_from_beginning_to_end() {
    let words = [r#"{"text": "a"}"#, r#"{"text": "b"}"#];
    let s = setup(
        Reflection::Both,
        &[
            (
                "repeat",
                &stream("Repeat", &[r#"{"text": "x", "count": 3}"#]),
            ),
            ("collect", &stream("Collect", &words)),
            ("chat", &stream("Chat", &words)),
            ("nothing", &stream("Collect", &[])),
            ("empty", &stream("Say", &[])),
        ],
    )
    .await;
    let repeat = body(&s.run("repeat").await);
    let numbers: Vec<_> = repeat
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["number"])
        .collect();
    assert_eq!(numbers, [&json!(1), &json!(2), &json!(3)]);
    let r = s.run("collect").await;
    assert_eq!(body(&r)["text"], json!("a b"));
    let sent = PreparedBody::Bytes(words.join("\n").into_bytes());
    assert_eq!(r.sent.unwrap().body, sent);
    let chat = body(&s.run("chat").await);
    assert_eq!(
        (&chat[0]["text"], &chat[1]["text"]),
        (&json!("a"), &json!("b"))
    );
    assert_eq!(body(&s.run("nothing").await)["number"], json!(0));
    assert_eq!(body(&s.run("empty").await)["text"], json!(""));
}

#[tokio::test]
async fn calls_that_fail() {
    let fail = r#"{"text": "fail"}"#;
    let s = setup(
        Reflection::Both,
        &[
            ("say", &stream("Say", &[fail])),
            (
                "late",
                &stream("Repeat", &[r#"{"text": "fail", "count": 2}"#]),
            ),
            ("collect", &stream("Collect", &[fail, fail])),
            ("json", &stream("Say", &[r#"{"nope": 1}"#])),
            ("second", &stream("Collect", &["{}", "{"])),
            ("method", &stream("Nope", &[])),
        ],
    )
    .await;
    let r = s.run("say").await;
    let want = json!({
        "code": 5,
        "status": "NOT_FOUND",
        "message": "no such word: ü, 100%",
        "details": [{
            "@type": "google.rpc.ErrorInfo",
            "reason": "NO_WORD",
            "domain": "",
            "metadata": {},
        }],
    });
    assert_eq!(body(&r), want);
    let response = r.response.unwrap();
    assert_eq!(
        (response.status, response.reason.as_str()),
        (5, "NOT_FOUND")
    );
    let message = (
        "grpc-message".to_string(),
        "no such word: ü, 100%".to_string(),
    );
    assert!(response.headers.contains(&message));
    // Replies before the error stay.
    let r = s.run("late").await;
    assert_eq!(body(&r).as_array().unwrap().len(), 2);
    assert_eq!(r.response.unwrap().status, 5);
    assert_eq!(s.run("collect").await.response.unwrap().status, 5);

    let e = error(&s.run("json").await);
    assert!(
        e.starts_with("the message isn't a valid zinne.test.Word: "),
        "{e}"
    );
    let e = error(&s.run("second").await);
    assert!(e.starts_with("message 2: "), "{e}");
    let e = error(&s.run("method").await);
    assert_eq!(e, "there is no method zinne.test.Echo/Nope");
}

#[tokio::test]
async fn requests_that_cant_be_calls() {
    let digest = "\n[auth]\ntype = \"digest\"\nusername = \"u\"\npassword = \"p\"\n";
    let query = "\n[auth]\ntype = \"apikey\"\nkey = \"k\"\nvalue = \"v\"\nin = \"query\"\n";
    let s = setup(
        Reflection::Both,
        &[
            ("blank", ""),
            ("odd", "\n[grpc]\nmethod = \"Say\"\n"),
            ("digest", &format!("{digest}{SAY}")),
            ("query", &format!("{query}{SAY}")),
        ],
    )
    .await;
    for (name, want) in [
        ("blank", PrepareError::NoGrpcMethod),
        ("odd", PrepareError::InvalidGrpcMethod("Say".into())),
        ("digest", PrepareError::GrpcAuth("Digest auth".into())),
        (
            "query",
            PrepareError::GrpcAuth("an API key in the query".into()),
        ),
    ] {
        assert_eq!(s.run(name).await.response, Err(RunError::Prepare(want)));
    }
    let mut r = s
        .collection
        .request(&RelPath::from("blank.toml"))
        .unwrap()
        .clone();
    r.method = zinne_core::model::Method::Get;
    r.url = "grpc://h".into();
    let input = RunInput {
        collection: &s.collection,
        location: &RelPath::from("blank.toml"),
        request: &r,
        env: None,
        limits: Limits::default(),
        data: None,
        iteration: Iteration::default(),
        browser: None,
    };
    let runtime = RuntimeVars::default();
    let r = run(
        input,
        &runtime,
        &s.engine,
        &s.settings,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(r.response, Err(RunError::Prepare(PrepareError::GrpcUrl)));
}

#[tokio::test]
async fn a_server_that_isnt_one() {
    let server = zinne_testserver::spawn().await;
    let s = setup(Reflection::Both, &[("say", SAY)]).await;
    let mut runtime = RuntimeVars::default();
    runtime.set_collection("host", format!("{}/status", server.base_url));
    let run = async |input: RunInput<'_>| {
        let cancel = CancellationToken::new();
        run(input, &runtime, &s.engine, &s.settings, cancel).await
    };
    let e = error(&s.with("say", run).await);
    assert!(e.starts_with("the server didn't answer in gRPC: 404 Not Found."));
}

/// The limit goes to the server too, which ends the call by it.
#[tokio::test]
async fn time_limits() {
    let limit = "\n[settings]\ntimeout_ms = 300\n";
    let slow = stream("Say", &[r#"{"text": "slow"}"#]);
    let quiet = stream("Repeat", &[r#"{"text": "x", "count": -2}"#]);
    let mut s = setup(
        Reflection::Both,
        &[
            ("slow", &slow),
            ("limited", &format!("{slow}{limit}")),
            ("quiet", &format!("{quiet}{limit}")),
        ],
    )
    .await;
    let r = s.run("limited").await;
    let sent = r.sent.as_ref().unwrap();
    let limit = ("grpc-timeout".to_string(), "300m".to_string());
    assert!(sent.headers.contains(&limit));
    // This server heeds it (another may not; then the client gives up).
    match &r.response {
        Ok(response) => assert!([1, 4].contains(&response.status), "{response:?}"),
        Err(e) => assert_eq!(*e, RunError::Http(HttpError::Timeout)),
    }
    let r = s.run("quiet").await;
    match &r.response {
        Ok(response) => assert!([1, 4].contains(&response.status), "{response:?}"),
        Err(e) => assert_eq!(*e, RunError::Http(HttpError::Timeout)),
    }
    s.settings.default_timeout = Duration::from_millis(600);
    s.engine = HttpEngine::new(s.settings.clone()).unwrap();
    let r = s.run("slow").await;
    assert_eq!(r.response, Err(RunError::Http(HttpError::Timeout)));
}

struct Watched {
    result: RunResult,
    events: Vec<LiveEvent>,
}

/// Run `name` watched; `act` gets each event with the call's outbox and stop
/// button.
async fn watch(
    s: &Setup,
    name: &str,
    mut act: impl FnMut(&LiveEvent, &GrpcOutbox, &CancellationToken),
) -> Watched {
    let (events, mut rx) = mpsc::channel(4);
    let stop = CancellationToken::new();
    let live = Live {
        events,
        stop: stop.clone(),
    };
    let outbox = Arc::new(GrpcOutbox::default());
    let runtime = RuntimeVars::default();
    let run = s.with(name, async |input| {
        let live = live;
        let to = Interactive {
            socket: &mut None,
            live: &live,
            outbox: &outbox,
        };
        let cancel = CancellationToken::new();
        run_interactive(input, &runtime, &s.engine, &s.settings, cancel, to).await
    });
    let read = async {
        let mut all = Vec::new();
        while let Some(event) = rx.recv().await {
            act(&event, &outbox, &stop);
            all.push(event);
        }
        all
    };
    let both = async { tokio::join!(run, read) };
    let (result, events) = tokio::time::timeout(PATIENCE, both).await.unwrap();
    assert!(!outbox.is_open());
    Watched { result, events }
}

fn message_text(event: &LiveEvent) -> Option<String> {
    let LiveEvent::Message(json) = event else {
        return None;
    };
    let json: Value = serde_json::from_str(json).unwrap();
    Some(json["text"].as_str().unwrap().to_owned())
}

fn texts(events: &[LiveEvent]) -> Vec<String> {
    events.iter().filter_map(message_text).collect()
}

#[tokio::test]
async fn watching_replies() {
    let one = |count: i32| {
        stream(
            "Repeat",
            &[&format!(r#"{{"text": "x", "count": {count}}}"#)],
        )
    };
    let s = setup(
        Reflection::Both,
        &[
            ("three", &one(3)),
            ("forever", &one(-1)),
            ("quiet", &one(-2)),
            ("say", SAY),
        ],
    )
    .await;
    let w = watch(&s, "three", |_, outbox, _| assert!(!outbox.is_open())).await;
    assert!(matches!(&w.events[0], LiveEvent::Opened(head) if head.status == 0));
    let LiveEvent::Headers(headers) = &w.events[1] else {
        panic!("{:?}", w.events)
    };
    assert!(headers.contains(&("x-header".into(), "early".into())));
    assert_eq!(texts(&w.events), ["x", "x", "x"]);
    assert_eq!(body(&w.result).as_array().unwrap().len(), 3);

    // Stopped by hand, a stream keeps what came.
    for name in ["forever", "quiet"] {
        let mut seen = 0;
        let w = watch(&s, name, |event, _, stop| {
            seen += usize::from(message_text(event).is_some());
            if seen == 2 {
                stop.cancel();
            }
        })
        .await;
        let response = w.result.response.as_ref().unwrap();
        assert_eq!(
            (response.status, response.reason.as_str()),
            (1, "CANCELLED")
        );
        assert!(body(&w.result).as_array().unwrap().len() >= 2);
        assert_eq!(
            w.events.last(),
            Some(&LiveEvent::Ended { by_server: false })
        );
    }

    // One reply is no stream.
    let w = watch(&s, "say", |_, _, _| {}).await;
    assert_eq!(w.events, []);
    assert_eq!(body(&w.result)["text"], json!("hi Ann"));
}

#[tokio::test]
async fn writing_messages_by_hand() {
    let saved = [r#"{"text": "saved"}"#];
    let s = setup(
        Reflection::Both,
        &[
            ("collect", &stream("Collect", &saved)),
            ("chat", &stream("Chat", &saved)),
        ],
    )
    .await;
    let say = |outbox: &GrpcOutbox, text: &str| {
        let json = json!({ "text": text }).to_string();
        assert_eq!(outbox.send(&json), Ok(true));
    };
    let w = watch(&s, "collect", |event, outbox, _| {
        if matches!(event, LiveEvent::Opened(_)) {
            say(outbox, "a");
            let e = outbox.send(r#"{"txt": 1}"#).unwrap_err().to_string();
            assert!(e.contains("zinne.test.Word"), "{e}");
            say(outbox, "b");
            assert!(outbox.finish());
            assert_eq!(outbox.send("{}"), Ok(false));
        }
    })
    .await;
    // The saved message waits for someone to send it.
    assert_eq!(body(&w.result)["text"], json!("a b"));

    let w = watch(&s, "chat", |event, outbox, _| match event {
        LiveEvent::Opened(_) => say(outbox, "one"),
        LiveEvent::Message(_) => match message_text(event).unwrap().as_str() {
            "one" => say(outbox, "two"),
            _ => say(outbox, "bye"),
        },
        _ => {}
    })
    .await;
    assert_eq!(texts(&w.events), ["one", "two"]);
    assert_eq!(w.result.response.as_ref().unwrap().status, 0);

    let w = watch(&s, "chat", |event, outbox, _| {
        if matches!(event, LiveEvent::Opened(_)) {
            say(outbox, "fail");
        }
    })
    .await;
    assert_eq!(body(&w.result)["status"], json!("NOT_FOUND"));
}
