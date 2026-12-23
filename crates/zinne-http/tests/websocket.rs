//! WebSockets against the test server.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, PreparedBody, PreparedRequest, ProxySetting, SendAuth,
    WsClose, WsCommand, WsEvent, WsPayload, WsSent,
};

fn engine() -> HttpEngine {
    HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    })
    .unwrap()
}

fn req(url: String) -> PreparedRequest {
    PreparedRequest {
        method: "GET".into(),
        url,
        headers: vec![],
        body: PreparedBody::None,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: false,
    }
}

async fn open(req: PreparedRequest, auth: Option<SendAuth>) -> Result<WsSent, HttpError> {
    engine()
        .open_websocket(req, auth, CancellationToken::new())
        .await
}

fn ws(base: &str, path: &str) -> String {
    format!("{base}{path}").replacen("http", "ws", 1)
}

struct Conn {
    commands: mpsc::UnboundedSender<WsCommand>,
    events: mpsc::Receiver<WsEvent>,
}

impl Conn {
    fn start(sent: WsSent) -> Conn {
        let (commands, rx) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::channel(8);
        tokio::spawn(sent.socket.expect("open").run(rx, tx));
        Conn { commands, events }
    }

    fn send(&self, text: &str) {
        let text = WsPayload::Text(text.into());
        self.commands.send(WsCommand::Send(text)).unwrap();
    }

    async fn next(&mut self) -> Option<WsEvent> {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .expect("an event in time")
    }
}

fn text(s: &str) -> WsEvent {
    WsEvent::Received(WsPayload::Text(s.into()))
}

#[tokio::test]
async fn sends_receives_and_closes() {
    let s = zinne_testserver::spawn().await;
    let url = ws(&s.base_url, "/ws/echo");
    let mut r = req(url.clone());
    r.headers = vec![
        ("Sec-WebSocket-Protocol".into(), "chat, other".into()),
        // As copied from a browser: replaced, not sent twice.
        ("Sec-WebSocket-Key".into(), "old".into()),
        (
            "sec-websocket-extensions".into(),
            "permessage-deflate".into(),
        ),
    ];
    let sent = open(r, None).await.unwrap();
    assert_eq!(sent.response.status, 101);
    assert_eq!(sent.response.final_url, url);
    let protocol = sent
        .response
        .headers
        .iter()
        .find(|(n, _)| n == "sec-websocket-protocol");
    assert_eq!(protocol.unwrap().1, "chat");
    assert_eq!(sent.headers.len(), 4);

    let mut c = Conn::start(sent);
    c.send("héllo");
    assert_eq!(c.next().await, Some(text("héllo")));
    let bytes = WsPayload::Binary(vec![0, 255, 7].into());
    c.commands.send(WsCommand::Send(bytes.clone())).unwrap();
    assert_eq!(c.next().await, Some(WsEvent::Received(bytes)));
    // Bigger than any one read.
    let big = "x".repeat(3 << 20);
    c.send(&big);
    assert_eq!(c.next().await, Some(text(&big)));

    c.commands.send(WsCommand::Close).unwrap();
    let Some(WsEvent::Closed(close)) = c.next().await else {
        panic!("closed")
    };
    assert_eq!((close.code, close.by_server), (Some(1000), false));
    assert_eq!(c.next().await, None);
}

#[tokio::test]
async fn the_server_closes() {
    let s = zinne_testserver::spawn().await;
    let sent = open(req(ws(&s.base_url, "/ws/close/4001/see%20you")), None).await;
    let mut c = Conn::start(sent.unwrap());
    assert_eq!(c.next().await, Some(text("bye")));
    assert_eq!(
        c.next().await,
        Some(WsEvent::Closed(WsClose {
            code: Some(4001),
            reason: "see you".into(),
            by_server: true,
        }))
    );
    assert_eq!(c.next().await, None);
}

#[tokio::test]
async fn a_cut_connection_is_a_failure() {
    let s = zinne_testserver::spawn().await;
    let sent = open(req(ws(&s.base_url, "/ws/drop")), None).await.unwrap();
    let mut c = Conn::start(sent);
    c.send("x");
    let last = c.next().await;
    assert!(matches!(last, Some(WsEvent::Failed(_))), "{last:?}");
    assert_eq!(c.next().await, None);
}

/// A slow reader holds the server back rather than losing messages, and a
/// gone owner ends the task.
#[tokio::test]
async fn floods_arrive_whole_and_in_order() {
    let s = zinne_testserver::spawn().await;
    let sent = open(req(ws(&s.base_url, "/ws/flood/5000")), None).await;
    let mut c = Conn::start(sent.unwrap());
    for i in 0..5000 {
        assert_eq!(c.next().await, Some(text(&i.to_string())));
    }
    let Conn {
        commands,
        mut events,
    } = c;
    drop(commands);
    assert!(matches!(events.recv().await, Some(WsEvent::Closed(_))));
}

#[tokio::test]
async fn a_refusal_is_a_response() {
    let s = zinne_testserver::spawn().await;
    let sent = open(req(ws(&s.base_url, "/status/403")), None)
        .await
        .unwrap();
    assert_eq!(sent.response.status, 403);
    assert!(sent.socket.is_none());
}

#[tokio::test]
async fn redirects_tls_and_auth_apply_to_the_handshake() {
    let s = zinne_testserver::spawn().await;
    let target = ws(&s.base_url, "/ws/headers")
        .replace(':', "%3A")
        .replace('/', "%2F");
    let url = ws(&s.base_url, &format!("/redirect-to?url={target}"));
    let auth = SendAuth::AwsSigV4(zinne_http::SigV4 {
        access_key: "AK".into(),
        secret_key: "sk".into(),
        session_token: String::new(),
        region: "r".into(),
        service: "execute-api".into(),
    });
    let sent = open(req(url), Some(auth)).await.unwrap();
    assert_eq!(sent.response.redirects.len(), 1);
    assert!(sent.response.redirects[0].url.starts_with("ws://"));
    let mut c = Conn::start(sent);
    let Some(WsEvent::Received(WsPayload::Text(got))) = c.next().await else {
        panic!()
    };
    let got: serde_json::Value = serde_json::from_str(&got).unwrap();
    let auth = got["authorization"].as_str().unwrap();
    assert!(auth.contains("SignedHeaders=host;x-amz-date,"), "{auth}");
    assert_eq!(got["sec-websocket-version"], "13");

    let tls = zinne_testserver::spawn_tls().await;
    let mut r = req(ws(&tls.base_url, "/ws/echo"));
    let refused = open(r.clone(), None).await;
    assert!(matches!(refused, Err(HttpError::Tls(_))));
    r.skip_tls_verify = true;
    let sent = open(r, None).await.unwrap();
    assert!(sent.response.final_url.starts_with("wss://"));
    sent.socket.unwrap().close_now().await;
}

#[tokio::test]
async fn times_out_and_cancels() {
    let s = zinne_testserver::spawn().await;
    let mut r = req(ws(&s.base_url, "/slow/5000"));
    r.timeout = Some(Duration::from_millis(50));
    assert_eq!(open(r.clone(), None).await.err(), Some(HttpError::Timeout));
    r.timeout = None;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let got = engine().open_websocket(r, None, cancel).await;
    assert_eq!(got.err(), Some(HttpError::Cancelled));
}
