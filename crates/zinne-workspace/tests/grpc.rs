//! gRPC requests of a tab: their services, streaming calls and copies.

use std::fs;
use std::time::Duration;

use tempfile::TempDir;
use tokio::runtime::Handle;
use zinne_core::model::{Auth, Message, Method, Request};
use zinne_http::{LiveEvent, WsPayload};
use zinne_testserver::TestServer;
use zinne_testserver::grpc::{Reflection, proto_dir, routes};
use zinne_workspace::graphql::EndpointError;
use zinne_workspace::grpc::{CallKind, GrpcSource, grpc_schema_generation};
use zinne_workspace::runs::FinishEffect;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::websocket::{LogKind, SendError, WsStatus};
use zinne_workspace::workspace::{RunState, TabId, Workspace};

const PATIENCE: Duration = Duration::from_secs(20);

struct Setup {
    server: TestServer,
    dir: TempDir,
    ws: Workspace,
    tab: TabId,
}

/// A draft that calls `method` of a server, with the secret `key`.
async fn setup(reflection: Reflection, method: &str, messages: &[&str]) -> Setup {
    let server = zinne_testserver::serve(routes(reflection)).await;
    let dir = TempDir::new().unwrap();
    let write = |rel: &str, text: &str| {
        let file = dir.path().join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    write("collection.toml", "version = 1\nname = \"T\"\n");
    write("environments/local.toml", "secrets = [\"key\"]\n");
    write(
        ".local/secrets/local.toml",
        "[vars]\nkey = \"s3cr3t-value\"\n",
    );
    for file in ["zinne/echo.proto", "zinne/word.proto"] {
        let text = fs::read_to_string(proto_dir().join(file)).unwrap();
        write(&format!("protos/{file}"), &text);
    }
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".into()));
    let tab = ws.new_draft(c);
    let url = server.base_url.replacen("http", "grpc", 1);
    ws.set_draft_url(tab, url);
    // Typing the URL made it a gRPC request.
    assert_eq!(ws.tab(tab).unwrap().draft.method, Method::Grpc);
    let mut s = Setup {
        server,
        dir,
        ws,
        tab,
    };
    s.edit(|r| {
        r.grpc.method = format!("zinne.test.Echo/{method}");
        r.messages = messages.iter().map(|m| message(m)).collect();
    });
    s
}

fn message(content: &str) -> Message {
    Message {
        content: content.into(),
        ..Message::default()
    }
}

impl Setup {
    fn edit(&mut self, f: impl FnOnce(&mut Request)) {
        self.ws.update_draft(self.tab, f);
    }

    fn log(&self) -> Vec<LogKind> {
        let log = &self.ws.tab(self.tab).unwrap().ws.log;
        log.entries().iter().map(|e| e.kind.clone()).collect()
    }

    fn source(&self) -> GrpcSource {
        self.ws.grpc_source(self.tab).unwrap().unwrap()
    }

    /// Make the call to its end; `act` runs after each event is in the log.
    async fn call(&mut self, mut act: impl FnMut(&mut Workspace, TabId, &LiveEvent)) {
        let tab = self.tab;
        let ticket = self.ws.start_run(tab, &Handle::current()).unwrap();
        let (id, mut events) = self.ws.stream_take_events(tab).unwrap();
        let follow = async {
            while let Some(event) = events.recv().await {
                assert!(self.ws.stream_event(tab, id, event.clone()));
                act(&mut self.ws, tab, &event);
            }
            ticket.join.await.unwrap()
        };
        let done = tokio::time::timeout(PATIENCE, follow).await.unwrap();
        let effect = self
            .ws
            .finish_run(tab, ticket.run_id, ticket.env_at_send, done);
        assert_eq!(effect, FinishEffect::Applied);
    }

    /// The status and body of the last call.
    fn response(&self) -> (u16, String) {
        let RunState::Done(result) = &self.ws.tab(self.tab).unwrap().run else {
            panic!("no result")
        };
        let response = result.response.as_ref().unwrap();
        let body = String::from_utf8_lossy(&response.body).into_owned();
        (response.status, body)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_with_messages_by_hand() {
    let words = [
        r#"{"text": "one"}"#,
        r#"{"text": "{{key}} {{gone}}"}"#,
        r#"{"txt": "{{key}}"}"#,
    ];
    let mut s = setup(Reflection::Both, "Chat", &words).await;
    assert_eq!(s.ws.ws_send(s.tab), Err(SendError::NotConnected));
    let mut heard = 0;
    s.call(|ws, tab, event| match event {
        LiveEvent::Opened(_) => {
            let state = &ws.tab(tab).unwrap().ws;
            assert!(matches!(state.status(), WsStatus::Open { .. }));
            assert!(state.takes_messages() && state.is_calling());
            ws.ws_send(tab).unwrap();
        }
        LiveEvent::Headers(_) => {
            let head = ws.tab(tab).unwrap().ws.stream_head().unwrap();
            assert!(head.headers.iter().any(|(n, _)| n == "x-header"));
        }
        LiveEvent::Message(_) => {
            heard += 1;
            if heard == 1 {
                ws.ws_select(tab, 2);
                let e = ws.ws_send(tab).unwrap_err().to_string();
                assert!(
                    e.contains("zinne.test.Word") && !e.contains("s3cr3t"),
                    "{e}"
                );
                ws.ws_select(tab, 1);
                ws.ws_send(tab).unwrap();
            } else {
                ws.ws_finish(tab);
                ws.ws_finish(tab);
                assert_eq!(ws.ws_send(tab), Err(SendError::NotConnected));
                assert!(ws.tab(tab).unwrap().ws.is_connected());
            }
        }
        _ => {}
    })
    .await;
    let log = s.log();
    assert_eq!(log.len(), 7, "{log:?}");
    assert_eq!(log[0], LogKind::Connected);
    let sent = |text: &str, unresolved: &[&str]| LogKind::Sent {
        payload: WsPayload::Text(text.into()),
        unresolved: unresolved.iter().map(|s| s.to_string()).collect(),
    };
    assert_eq!(log[1], sent(words[0], &[]));
    assert!(matches!(&log[2], LogKind::Received(WsPayload::Text(t)) if t.contains("one")));
    let masked = format!(r#"{{"text": "{MASK} {{{{gone}}}}"}}"#);
    assert_eq!(log[3], sent(&masked, &["gone"]));
    assert_eq!(log[5..], [LogKind::Finished, LogKind::Completed]);
    let (status, body) = s.response();
    assert_eq!(status, 0);
    assert!(body.starts_with('[') && body.contains("s3cr3t-value"));
    assert!(!s.ws.tab(s.tab).unwrap().ws.is_connected());
}

#[tokio::test(flavor = "multi_thread")]
async fn how_calls_end() {
    let word = r#"{"text": "x", "count": -1}"#;
    let mut s = setup(Reflection::Both, "Repeat", &[word]).await;
    // Disconnected by hand.
    s.call(|ws, tab, event| {
        if matches!(event, LiveEvent::Message(_)) && ws.tab(tab).unwrap().ws.log.messages() == 3 {
            assert!(!ws.tab(tab).unwrap().ws.takes_messages());
            ws.ws_disconnect(tab);
        }
    })
    .await;
    assert!(matches!(s.log().last(), Some(LogKind::Closed(c)) if !c.by_server));
    assert_eq!(s.response().0, 1);

    s.edit(|r| r.messages = vec![message(r#"{"text": "fail", "count": 1}"#)]);
    s.call(|_, _, _| {}).await;
    let failed = LogKind::Failed("5 NOT_FOUND · no such word: ü, 100%".into());
    assert_eq!(s.log().last(), Some(&failed));

    // One reply, no log.
    let before = s.log().len();
    s.edit(|r| r.grpc.method = "zinne.test.Echo/Say".into());
    s.call(|_, _, _| {}).await;
    assert_eq!(s.log().len(), before);
    assert_eq!(s.response().0, 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn services_from_the_server() {
    let mut s = setup(Reflection::Guarded, "Say", &["{}"]).await;
    let source = s.source();
    assert!(!source.is_files() && source.load().is_none() && source.known().is_none());
    let fetch = |s: &Setup| s.ws.fetch_grpc(s.tab, &Handle::current()).unwrap();
    let (_, join) = fetch(&s);
    let e = join.await.unwrap().unwrap_err();
    assert!(e.contains("who are you?"), "{e}");

    let token = "{{key}}".into();
    s.edit(|r| r.auth = Auth::Bearer { token });
    // No method is chosen yet: that is what the services are for.
    s.edit(|r| r.grpc.method.clear());
    let before = grpc_schema_generation();
    let (from, join) = fetch(&s);
    assert_eq!(from, source);
    let got = join.await.unwrap().unwrap();
    let services = got.schema.services();
    assert_eq!(services[0].name, "zinne.test.Echo");
    assert_eq!(
        services[0].methods[3],
        ("Chat".into(), CallKind::Bidirectional)
    );
    assert!(grpc_schema_generation() > before);
    assert!(source.known().is_some());

    // Kept on disk, out of version control and without the URL.
    let kept: Vec<_> = fs::read_dir(s.dir.path().join(".local/grpc"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].ends_with(".binpb") && !kept[0].contains("127"));
    let ignored = fs::read_to_string(s.dir.path().join(".gitignore")).unwrap();
    assert!(ignored.contains(".local"));

    // Another server has other services, though the same path leads there.
    s.ws.set_draft_url(s.tab, "grpc://127.0.0.1:1/x".into());
    assert_ne!(s.source(), source);
    assert!(s.source().load().is_none());
    // As after a restart: another process has the file only.
    let from = s.dir.path().join(".local/grpc").join(&kept[0]);
    let schema = zinne_runner::GrpcSchema::decode(&fs::read(from).unwrap()).unwrap();
    s.source().save(&schema).unwrap();
    let read = s.source().load().unwrap().unwrap();
    assert!(read.fetched_at.unwrap() > 0);
    assert_eq!(read.schema.services(), services);
}

#[tokio::test(flavor = "multi_thread")]
async fn services_from_files() {
    let mut s = setup(Reflection::None, "Say", &[r#"{"text": "hi"}"#]).await;
    s.ws.set_draft_url(s.tab, String::new());
    assert_eq!(s.ws.grpc_source(s.tab), Some(Err(EndpointError::NoUrl)));
    s.ws.set_draft_url(s.tab, "{{nope}}".into());
    let nope = || vec!["nope".to_string()];
    let unresolved = EndpointError::Unresolved(nope());
    assert_eq!(s.ws.grpc_source(s.tab), Some(Err(unresolved)));

    // Files don't need a URL.
    s.edit(|r| r.grpc.protos = vec!["protos/zinne/echo.proto".into()]);
    let source = s.source();
    assert!(source.is_files() && source.known().is_none());
    let e = source.load().unwrap().unwrap_err();
    assert!(e.contains("zinne/word.proto"), "{e}");
    s.edit(|r| r.grpc.import_paths = vec!["protos".into()]);
    let got = s.source().load().unwrap().unwrap();
    assert_eq!(got.schema.services()[0].methods.len(), 4);

    s.edit(|r| r.grpc.import_paths = vec!["{{nope}}".into()]);
    let unresolved = EndpointError::UnresolvedPath(nope());
    assert_eq!(s.ws.grpc_source(s.tab), Some(Err(unresolved)));
    s.edit(|r| r.method = Method::Post);
    assert_eq!(s.ws.grpc_source(s.tab), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn copied_as_grpcurl() {
    let mut s = setup(Reflection::Both, "Say", &[r#"{"text": "{{key}}"}"#, "{}"]).await;
    let token = "{{key}}".into();
    s.edit(|r| {
        r.auth = Auth::Bearer { token };
        r.grpc.protos = vec!["protos/zinne/echo.proto".into()];
        r.grpc.import_paths = vec!["protos".into()];
    });
    let copy = s.ws.copy_as_curl(s.tab).unwrap();
    assert!(copy.has_secret);
    let host = s.server.base_url.strip_prefix("http://").unwrap();
    let c = s.ws.tab(s.tab).unwrap().collection;
    let root = s.ws.collection(c).unwrap().collection.root.clone();
    let want = [
        "grpcurl",
        "-plaintext",
        &format!("-import-path '{}'", root.join("protos").display()),
        "-proto 'zinne/echo.proto'",
        "-H 'Authorization: Bearer s3cr3t-value'",
        r#"-d '{"text": "s3cr3t-value"}'"#,
        &format!("'{host}'"),
        "'zinne.test.Echo/Say'",
    ];
    assert_eq!(copy.text, want.join(" \\\n  "));
}
