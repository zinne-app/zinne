//! A tab's WebSocket against the test server.

use std::fs;
use std::time::Duration;

use tempfile::TempDir;
use tokio::runtime::Handle;
use tokio::sync::mpsc::Receiver;
use zinne_core::model::{Message, MessageKind, Method, Request};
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
