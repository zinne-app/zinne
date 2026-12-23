//! A tab's WebSocket against the test server.

use std::fs;
use std::time::Duration;

use tempfile::TempDir;
use tokio::runtime::Handle;
use tokio::sync::mpsc::Receiver;
use zinne_core::model::{Body, GraphQl, Message, MessageKind, Method, Request};
use zinne_http::{WsClose, WsEvent, WsPayload};
use zinne_testserver::TestServer;
use zinne_workspace::runs::FinishEffect;
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::settings::{ProxyPref, Settings};
use zinne_workspace::websocket::{LogKind, SendError, WsStatus};
use zinne_workspace::workspace::{RunState, TabId, Workspace};

struct Setup {
    server: TestServer,
    _dir: TempDir,
    ws: Workspace,
    tab: TabId,
}

async fn setup(path: &str) -> Setup {
    let server = zinne_testserver::spawn().await;
    let dir = TempDir::new().unwrap();
    let write = |rel: &str, text: &str| {
        let file = dir.path().join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    write("collection.toml", "version = 1\nname = \"T\"\n");
    write(
        "environments/local.toml",
        "secrets = [\"key\"]\n[vars]\nroom = \"attic\"\n",
    );
    write(
        ".local/secrets/local.toml",
        "[vars]\nkey = \"s3cr3t-value\"\n",
    );
    let mut settings = Settings::default();
    settings.http.proxy = ProxyPref::Off;
    let mut ws = Workspace::new(settings);
    let c = ws.open_collection(dir.path()).unwrap();
    ws.set_active_env(c, Some("local".into()));
    let tab = ws.new_draft(c);
    let url = format!("{}{path}", server.base_url).replacen("http", "ws", 1);
    ws.set_draft_url(tab, url);
    Setup {
        server,
        _dir: dir,
        ws,
        tab,
    }
}

fn text(kind: MessageKind, content: &str) -> Message {
    Message {
        name: String::new(),
        kind,
        content: content.into(),
    }
}

impl Setup {
    async fn connect(&mut self) -> Option<(u64, Receiver<WsEvent>)> {
        let ticket = self.ws.start_run(self.tab, &Handle::current()).unwrap();
        let done = ticket.join.await.unwrap();
        let effect = self
            .ws
            .finish_run(self.tab, ticket.run_id, ticket.env_at_send, done);
        assert_eq!(effect, FinishEffect::Applied);
        self.ws.ws_take_events(self.tab)
    }

    fn edit(&mut self, f: impl FnOnce(&mut Request)) {
        self.ws.update_draft(self.tab, f);
    }

    fn log(&self) -> Vec<LogKind> {
        let log = &self.ws.tab(self.tab).unwrap().ws.log;
        log.entries().iter().map(|e| e.kind.clone()).collect()
    }

    fn status(&self) -> WsStatus {
        self.ws.tab(self.tab).unwrap().ws.status()
    }
}

async fn next(events: &mut Receiver<WsEvent>) -> Option<WsEvent> {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an event in time")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation() {
    let mut s = setup("/ws/echo").await;
    // Typing the URL made it a WebSocket.
    let tab = s.tab;
    assert_eq!(s.ws.tab(tab).unwrap().draft.method, Method::WebSocket);
    assert_eq!(s.ws.ws_send(tab), Err(SendError::NotConnected));
    let (id, mut events) = s.connect().await.expect("connected");
    assert!(s.ws.ws_take_events(tab).is_none(), "taken once");
    assert!(matches!(s.status(), WsStatus::Open { .. }));
    assert_eq!(s.ws.ws_send(tab), Err(SendError::NoMessage));

    s.edit(|r| {
        r.messages = vec![
            text(
                MessageKind::Json,
                r#"{"room": "{{room}}", "key": "{{key}}"}"#,
            ),
            text(MessageKind::Binary, "AAH/\n/w=="),
            text(MessageKind::Binary, "not base64"),
            text(MessageKind::Text, "{{nope}} {{$guid}}"),
        ]
    });
    s.ws.ws_send(tab).unwrap();
    // The server got the secret; the log of what was sent hides it.
    let real = r#"{"room": "attic", "key": "s3cr3t-value"}"#;
    let echo = next(&mut events).await.unwrap();
    assert_eq!(echo, WsEvent::Received(WsPayload::Text(real.into())));
    assert!(s.ws.ws_event(tab, id, echo));
    let LogKind::Sent { payload, .. } = &s.log()[1] else {
        panic!("{:?}", s.log())
    };
    let shown = real.replace("s3cr3t-value", MASK);
    assert_eq!(*payload, WsPayload::Text(shown));

    s.ws.ws_select(tab, 1);
    s.ws.ws_send(tab).unwrap();
    let bytes = WsPayload::Binary(vec![0, 1, 255, 255].into());
    assert_eq!(next(&mut events).await, Some(WsEvent::Received(bytes)));
    s.ws.ws_select(tab, 2);
    let e = s.ws.ws_send(tab).unwrap_err().to_string();
    assert!(e.contains("Base64"), "{e}");

    // The log shows the very value that was sent, made up as it is.
    s.ws.ws_select(tab, 3);
    s.ws.ws_send(tab).unwrap();
    let Some(WsEvent::Received(echo)) = next(&mut events).await else {
        panic!()
    };
    let Some(LogKind::Sent {
        payload,
        unresolved,
    }) = s.log().pop()
    else {
        panic!()
    };
    assert_eq!((payload, unresolved), (echo, vec!["nope".to_string()]));

    s.ws.ws_disconnect(tab);
    assert_eq!(s.status(), WsStatus::Closing);
    assert_eq!(s.ws.ws_send(tab), Err(SendError::NotConnected));
    let last = next(&mut events).await.unwrap();
    assert!(!s.ws.ws_event(tab, id + 1, last.clone()), "another's event");
    assert!(s.ws.ws_event(tab, id, last));
    assert_eq!(s.status(), WsStatus::Closed);
    assert!(matches!(
        s.log().last(),
        Some(LogKind::Closed(WsClose {
            code: Some(1000),
            by_server: false,
            ..
        }))
    ));
}

/// A secret inside Base64 isn't shown decoded.
#[tokio::test(flavor = "multi_thread")]
async fn binary_secrets_are_hidden() {
    let mut s = setup("/ws/echo").await;
    let _events = s.connect().await.unwrap();
    // "s3cr3t-value", typed as Base64.
    s.edit(|r| {
        r.messages = vec![text(MessageKind::Binary, "czNjcjN0LXZhbHVl")];
        r.headers = vec![zinne_core::model::KeyValue {
            name: "X-Key".into(),
            value: "{{key}}".into(),
            enabled: true,
        }];
    });
    let (_, _events) = s.connect().await.unwrap();
    s.ws.ws_send(s.tab).unwrap();
    let Some(LogKind::Sent { payload, .. }) = s.log().pop() else {
        panic!()
    };
    assert_eq!(payload, WsPayload::Text(MASK.into()));
    // Connecting again let go of the first connection.
    assert!(s.log().iter().any(|k| matches!(k, LogKind::Closed(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_shows_as_a_response() {
    let mut s = setup("/status/403").await;
    assert!(s.connect().await.is_none());
    let RunState::Done(result) = &s.ws.tab(s.tab).unwrap().run else {
        panic!()
    };
    assert_eq!(result.response.as_ref().unwrap().status, 403);
    assert_eq!(s.log(), [LogKind::Refused("403 Forbidden".into())]);
    assert_eq!(s.status(), WsStatus::Closed);
}

/// Closing the tab hangs up on the server.
#[tokio::test(flavor = "multi_thread")]
async fn closing_the_tab_closes_the_connection() {
    let mut s = setup("/ws/echo").await;
    let (id, mut events) = s.connect().await.unwrap();
    s.ws.force_close_tab(s.tab);
    let last = next(&mut events).await.unwrap();
    assert!(matches!(last, WsEvent::Closed(_)), "{last:?}");
    assert_eq!(next(&mut events).await, None);
    assert!(!s.ws.ws_event(s.tab, id, last));
}

/// Picking a method by hand after typing the URL sticks.
#[tokio::test(flavor = "multi_thread")]
async fn typing_a_url_picks_the_method_once() {
    let mut s = setup("/ws/echo").await;
    let method = |s: &Setup| s.ws.tab(s.tab).unwrap().draft.method.clone();
    s.edit(|r| r.method = Method::Get);
    s.ws.set_draft_url(s.tab, "ws://other".into());
    assert_eq!(method(&s), Method::Get);
    s.edit(|r| r.method = Method::Post);
    s.ws.set_draft_url(s.tab, s.server.base_url.clone());
    s.ws.set_draft_url(s.tab, "ws://other".into());
    assert_eq!(method(&s), Method::Post);
}

fn subscribe_to(s: &mut Setup, path: &str, query: &str, connection: &str) {
    let url = format!("{}{path}", s.server.base_url);
    s.ws.set_draft_url(s.tab, url);
    s.edit(|r| {
        r.method = Method::Post;
        r.body = Body::GraphQl(Box::new(GraphQl {
            query: query.into(),
            variables: r#"{"room": "{{room}}", "key": "{{key}}"}"#.into(),
            operation: String::new(),
            connection: connection.into(),
        }));
    });
}

impl Setup {
    /// Log every event until the connection ends.
    async fn drain(&mut self, id: u64, mut events: Receiver<WsEvent>) {
        while let Some(event) = next(&mut events).await {
            assert!(self.ws.ws_event(self.tab, id, event));
        }
        assert_eq!(self.status(), WsStatus::Closed);
    }

    /// The log's messages as JSON, sent or received.
    fn messages(&self, sent: bool) -> Vec<serde_json::Value> {
        let log = self.log();
        let texts = log.iter().filter_map(|k| match k {
            LogKind::Sent {
                payload: WsPayload::Text(t),
                ..
            } if sent => Some(t),
            LogKind::Received(WsPayload::Text(t)) if !sent => Some(t),
            _ => None,
        });
        texts.map(|t| serde_json::from_str(t).unwrap()).collect()
    }
}

/// Both protocols, from the connection params to the end of the operation.
#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_runs_to_its_end() {
    for path in ["/graphql", "/ws/graphql-legacy"] {
        let mut s = setup("").await;
        let params = r#"{"token": "{{key}}"}"#;
        subscribe_to(&mut s, path, "subscription { count }", params);
        let (id, events) = s.connect().await.expect("connected");
        assert!(!s.ws.tab(s.tab).unwrap().ws.takes_messages());
        assert_eq!(s.ws.ws_send(s.tab), Err(SendError::NotConnected));
        s.drain(id, events).await;

        let sent = s.messages(true);
        assert_eq!(sent.len(), 1, "{path}");
        assert_eq!(sent[0]["variables"]["room"], "attic");
        assert_eq!(sent[0]["variables"]["key"], MASK);
        let got = s.messages(false);
        assert_eq!(got.len(), 3, "{path}");
        // The results alone; the server had the real values.
        assert_eq!(got[2]["data"]["count"], 3);
        assert_eq!(got[2]["data"]["params"]["token"], "s3cr3t-value");
        assert_eq!(got[2]["data"]["variables"]["key"], "s3cr3t-value");
        let log = s.log();
        assert_eq!(log[0], LogKind::Connected);
        assert_eq!(log[log.len() - 2], LogKind::Completed);
        assert!(matches!(
            log.last(),
            Some(LogKind::Closed(WsClose {
                by_server: false,
                ..
            }))
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_is_stopped() {
    for path in ["/graphql", "/ws/graphql-legacy"] {
        let mut s = setup("").await;
        subscribe_to(&mut s, path, "subscription { forever }", "");
        let (id, mut events) = s.connect().await.unwrap();
        // The operation, then three results.
        for _ in 0..4 {
            let event = next(&mut events).await.unwrap();
            assert!(s.ws.ws_event(s.tab, id, event));
        }
        s.ws.ws_disconnect(s.tab);
        s.drain(id, events).await;
        let log = s.log();
        assert!(!log.contains(&LogKind::Completed));
        // Stopping is not an invalid message to the server.
        assert!(
            matches!(
                log.last(),
                Some(LogKind::Closed(WsClose {
                    code: Some(1000),
                    ..
                }))
            ),
            "{log:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn subscription_failures() {
    for path in ["/graphql", "/ws/graphql-legacy"] {
        let mut s = setup("").await;
        subscribe_to(&mut s, path, "subscription { broken }", "");
        let (id, events) = s.connect().await.unwrap();
        s.drain(id, events).await;
        let got = s.messages(false);
        assert_eq!(got[0]["errors"][0]["message"], "no such field", "{path}");

        subscribe_to(&mut s, path, "subscription { a }", r#"{"token": "bad"}"#);
        let (id, events) = s.connect().await.unwrap();
        s.drain(id, events).await;
        match s.log().last().unwrap() {
            LogKind::Closed(c) => {
                assert_eq!((c.code, c.reason.as_str()), (Some(4403), "Forbidden"))
            }
            LogKind::Failed(e) => assert!(e.contains("bad token"), "{e}"),
            other => panic!("{other:?}"),
        }
    }
}

/// A `ws` URL and an `http` one are the same endpoint to the schema.
#[tokio::test(flavor = "multi_thread")]
async fn a_ws_url_has_a_schema() {
    let mut s = setup("").await;
    subscribe_to(&mut s, "/graphql", "subscription { a }", "");
    let http = s.ws.schema_key(s.tab).unwrap().unwrap();
    let url = format!("{}/graphql", s.server.base_url).replacen("http", "ws", 1);
    s.edit(|r| {
        r.method = Method::Get;
        r.auth = zinne_core::model::Auth::Bearer { token: "t".into() };
    });
    s.ws.set_draft_url(s.tab, url);
    // Typing it doesn't turn a GraphQL request into a raw WebSocket.
    assert_eq!(s.ws.tab(s.tab).unwrap().draft.method, Method::Get);
    assert_eq!(s.ws.schema_key(s.tab).unwrap().unwrap(), http);
    let (_, join) = s.ws.fetch_schema(s.tab, &Handle::current()).unwrap();
    join.await.unwrap().expect("a schema");
}

impl Setup {
    /// Send to `path`, feed the stream's events in until it is over or
    /// `n` were taken (then `act`), and land the run.
    async fn stream(&mut self, path: &str, n: usize, act: fn(&mut Workspace, TabId)) {
        let url = format!("{}{path}", self.server.base_url);
        self.ws.set_draft_url(self.tab, url);
        self.edit(|r| r.method = Method::Get);
        let ticket = self.ws.start_run(self.tab, &Handle::current()).unwrap();
        let (id, mut events) = self.ws.stream_take_events(self.tab).unwrap();
        assert_eq!(id, ticket.run_id);
        assert!(self.ws.stream_take_events(self.tab).is_none(), "taken once");
        let mut taken = 0;
        while let Some(event) = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("an event in time")
        {
            assert!(self.ws.stream_event(self.tab, id, event));
            taken += 1;
            if taken == n {
                act(&mut self.ws, self.tab);
            }
        }
        let done = ticket.join.await.unwrap();
        let effect = self
            .ws
            .finish_run(self.tab, ticket.run_id, ticket.env_at_send, done);
        assert_eq!(effect, FinishEffect::Applied);
        assert_eq!(self.status(), WsStatus::Closed);
    }

    fn response(&self) -> Result<String, String> {
        let RunState::Done(result) = &self.ws.tab(self.tab).unwrap().run else {
            panic!("not done")
        };
        let response = result.response.as_ref();
        response
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .map_err(|e| e.to_string())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_stream() {
    let mut s = setup("").await;
    s.edit(|r| {
        r.scripts.post =
            "pm.environment.set('events', pm.response.text().split('data:').length - 1)".into()
    });
    s.stream("/sse/3", 2, |ws, tab| {
        let state = &ws.tab(tab).unwrap().ws;
        assert!(matches!(state.status(), WsStatus::Open { .. }));
        assert!(state.stream_head().is_some_and(|r| r.status == 200));
        assert!(!state.takes_messages());
        assert!(matches!(ws.tab(tab).unwrap().run, RunState::Running { .. }));
    })
    .await;
    let log = s.log();
    assert_eq!(log.len(), 5, "{log:?}");
    assert_eq!(log[0], LogKind::Connected);
    let last = LogKind::Event {
        name: "tick".into(),
        id: Some("3".into()),
        data: WsPayload::Text(r#"{"n":3}"#.into()),
    };
    assert_eq!(log[3], last);
    assert_eq!(log[4], LogKind::Completed);
    let tab = s.ws.tab(s.tab).unwrap();
    assert!(tab.ws.streamed().is_some());
    // The post script saw the whole stream.
    let open = s.ws.collection(tab.collection).unwrap();
    assert_eq!(open.runtime.env_vars("local").unwrap()["events"], "3");

    // Stopped by the user: what arrived is the response.
    s.stream("/sse/forever", 4, |ws, tab| {
        ws.ws_disconnect(tab);
        assert_eq!(ws.tab(tab).unwrap().ws.status(), WsStatus::Closing);
    })
    .await;
    assert!(matches!(s.log().last(), Some(LogKind::Closed(c)) if !c.by_server));
    assert!(s.response().unwrap().contains(r#"{"n":3}"#));

    // Cancelled, and broken off.
    s.stream("/sse/forever", 4, |ws, tab| ws.cancel_run(tab))
        .await;
    assert!(matches!(s.log().last(), Some(LogKind::Closed(_))));
    assert!(s.response().is_err());
    s.stream("/sse/cut", 99, |_, _| ()).await;
    assert!(matches!(s.log().last(), Some(LogKind::Failed(_))));
    assert!(s.response().is_err());

    // An ordinary response has nothing to do with it.
    let before = s.log().len();
    s.stream("/status/200", 99, |_, _| ()).await;
    assert_eq!(s.log().len(), before);
    assert_eq!(s.ws.tab(s.tab).unwrap().ws.streamed(), None);
}

/// Sending again lets go of the stream that is open.
#[tokio::test(flavor = "multi_thread")]
async fn sending_again_replaces_an_event_stream() {
    let mut s = setup("").await;
    let url = format!("{}/sse/forever", s.server.base_url);
    s.ws.set_draft_url(s.tab, url);
    s.edit(|r| r.method = Method::Get);
    let first = s.ws.start_run(s.tab, &Handle::current()).unwrap();
    let (id, mut events) = s.ws.stream_take_events(s.tab).unwrap();
    let opened = events.recv().await.unwrap();
    assert!(s.ws.stream_event(s.tab, id, opened));
    let second = s.ws.start_run(s.tab, &Handle::current()).unwrap();
    assert_eq!(s.status(), WsStatus::Closed);
    assert_eq!(s.log().len(), 2);
    if let Some(event) = events.recv().await {
        assert!(!s.ws.stream_event(s.tab, id, event));
    }
    drop(events);
    let done = first.join.await.unwrap();
    let effect = s.ws.finish_run(s.tab, first.run_id, None, done);
    assert_eq!(effect, FinishEffect::Stale);
    assert_eq!(s.log().len(), 2);
    s.ws.cancel_run(s.tab);
    second.join.await.unwrap();
}
