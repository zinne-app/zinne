//! gRPC calls against the test server's tonic service.

use std::time::Duration;

use bytes::Bytes;
use prost::Message as _;
use tokio::sync::oneshot;
use zinne_http::{
    GrpcAnswer, GrpcBody, GrpcSender, HttpEngine, HttpError, HttpSettings, PreparedBody,
    PreparedRequest, ProxySetting,
};
use zinne_testserver::grpc::{Reply, Word};

fn engine() -> HttpEngine {
    HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    })
    .unwrap()
}

fn request(base: &str, method: &str) -> PreparedRequest {
    PreparedRequest {
        method: "GRPC".into(),
        url: format!("{base}/zinne.test.Echo/{method}"),
        headers: [("Content-Type", "application/grpc"), ("TE", "trailers")]
            .map(|(n, v)| (n.into(), v.into()))
            .to_vec(),
        body: PreparedBody::None,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: false,
    }
}

fn word(text: &str, count: i32) -> Bytes {
    let text = text.into();
    Word { text, count }.encode_to_vec().into()
}

async fn replies(answer: &mut GrpcAnswer) -> Result<Vec<Reply>, HttpError> {
    let mut all = Vec::new();
    while let Some(bytes) = answer.message().await? {
        all.push(Reply::decode(bytes).unwrap());
    }
    Ok(all)
}

fn texts(replies: &[Reply]) -> Vec<&str> {
    replies.iter().map(|r| r.text.as_str()).collect()
}

fn has(headers: &[(String, String)], name: &str, value: &str) -> bool {
    headers.iter().any(|(n, v)| n == name && v == value)
}

#[tokio::test]
async fn one_message_each_way() {
    let server = zinne_testserver::spawn().await;
    let mut req = request(&server.base_url, "Say");
    // What HTTP/2 can't carry is left out rather than breaking the call.
    for (n, v) in [
        ("X-Trace", "abc"),
        ("x-raw-bin", "AAE"),
        ("Connection", "close"),
    ] {
        req.headers.push((n.into(), v.into()));
    }
    let body = GrpcBody::One(word("hi", 7));
    let mut answer = engine().open_grpc(&req, body).await.unwrap();
    assert!(answer.is_grpc);
    assert!(has(&answer.headers, "x-header", "early"));
    let got = replies(&mut answer).await.unwrap();
    assert_eq!(
        (got.len(), got[0].text.as_str(), got[0].number),
        (1, "hi", 7)
    );
    assert_eq!(got[0].metadata["x-trace"], "abc");
    assert_eq!(got[0].metadata["x-raw-bin"], "[0, 1]");
    let status = answer.status();
    assert_eq!((status.code, status.message.as_str()), (0, ""));
    assert!(has(&status.trailers, "grpc-status", "0"));
}

#[tokio::test]
async fn an_error_with_its_details() {
    let server = zinne_testserver::spawn().await;
    let req = request(&server.base_url, "Say");
    let body = GrpcBody::One(word("fail", 0));
    let mut answer = engine().open_grpc(&req, body).await.unwrap();
    assert_eq!(answer.message().await, Ok(None));
    assert!(has(&answer.headers, "x-why", "because"));
    let status = answer.status();
    assert_eq!(status.code, 5);
    assert_eq!(status.message, "no such word: ü, 100%");
    let details = status.details.unwrap();
    assert!(details.windows(7).any(|w| w == b"NO_WORD"));

    let req = request(&server.base_url, "Nope");
    let mut answer = engine()
        .open_grpc(&req, GrpcBody::One(Bytes::new()))
        .await
        .unwrap();
    assert_eq!(answer.message().await, Ok(None));
    assert_eq!(answer.status().code, 12);
}

#[tokio::test]
async fn many_replies_compressed_or_not() {
    let server = zinne_testserver::spawn().await;
    for gzip in [false, true] {
        let mut req = request(&server.base_url, "Repeat");
        if gzip {
            req.headers
                .push(("grpc-accept-encoding".into(), "gzip".into()));
        }
        // Larger than any one frame.
        let long = "x".repeat(100_000);
        let body = GrpcBody::One(word(&long, 20));
        let mut answer = engine().open_grpc(&req, body).await.unwrap();
        assert_eq!(has(&answer.headers, "grpc-encoding", "gzip"), gzip);
        let got = replies(&mut answer).await.unwrap();
        assert!(got.iter().all(|r| r.text == long));
        assert_eq!(got.last().unwrap().number, 20);
        assert_eq!(answer.status().code, 0);
    }
    // An error after some replies keeps them.
    let req = request(&server.base_url, "Repeat");
    let body = GrpcBody::One(word("fail", 2));
    let mut answer = engine().open_grpc(&req, body).await.unwrap();
    assert_eq!(replies(&mut answer).await.unwrap().len(), 2);
    let status = answer.status();
    assert_eq!(status.code, 5);
    assert!(has(&status.trailers, "x-why", "because"));
}

/// Opens a call whose messages come later.
fn many() -> (GrpcSender, GrpcBody, oneshot::Receiver<()>) {
    let sender = GrpcSender::default();
    assert!(!sender.is_open() && !sender.send(Bytes::new()) && !sender.finish());
    let messages = sender.open();
    let (begun, told) = oneshot::channel();
    (sender, GrpcBody::Many { messages, begun }, told)
}

#[tokio::test]
async fn many_messages_one_reply() {
    let server = zinne_testserver::spawn().await;
    let (sender, body, begun) = many();
    let req = request(&server.base_url, "Collect");
    let engine = engine();
    let write = async {
        // Before the server says anything.
        begun.await.unwrap();
        assert!(sender.is_open());
        for text in ["a", "b", "c"] {
            assert!(sender.send(word(text, 0)));
        }
        assert!(sender.finish() && !sender.finish());
        assert!(!sender.send(word("late", 0)));
    };
    let (answer, ()) = tokio::join!(engine.open_grpc(&req, body), write);
    let mut answer = answer.unwrap();
    let got = replies(&mut answer).await.unwrap();
    assert_eq!((texts(&got), got[0].number), (vec!["a b c"], 3));
    assert_eq!(answer.status().code, 0);
}

/// The server may end the call while the caller could still send.
#[tokio::test]
async fn an_early_end() {
    let server = zinne_testserver::spawn().await;
    let (sender, body, _begun) = many();
    sender.send(word("fail", 0));
    let req = request(&server.base_url, "Collect");
    let mut answer = engine().open_grpc(&req, body).await.unwrap();
    assert_eq!(answer.message().await, Ok(None));
    assert_eq!(answer.status().code, 5);
}

#[tokio::test]
async fn a_conversation() {
    let server = zinne_testserver::spawn().await;
    let (sender, body, _begun) = many();
    let req = request(&server.base_url, "Chat");
    let mut answer = engine().open_grpc(&req, body).await.unwrap();
    for text in ["one", "two"] {
        sender.send(word(text, 0));
        let reply = answer.message().await.unwrap().unwrap();
        assert_eq!(Reply::decode(reply).unwrap().text, text);
    }
    sender.send(word("bye", 0));
    assert_eq!(answer.message().await, Ok(None));
    assert_eq!(answer.status().code, 0);
}

#[tokio::test]
async fn over_tls() {
    let server = zinne_testserver::spawn_tls().await;
    let req = request(&server.base_url, "Say");
    let body = || GrpcBody::One(word("hi", 0));
    let e = engine().open_grpc(&req, body()).await.err().unwrap();
    assert!(matches!(e, HttpError::Tls(_)), "{e}");

    let trusting = HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ca_file: Some(server.cert_pem_path.clone()),
        ..HttpSettings::default()
    })
    .unwrap();
    let mut answer = trusting.open_grpc(&req, body()).await.unwrap();
    assert_eq!(texts(&replies(&mut answer).await.unwrap()), ["hi"]);

    let skip = PreparedRequest {
        skip_tls_verify: true,
        ..req
    };
    let mut answer = engine().open_grpc(&skip, body()).await.unwrap();
    assert_eq!(texts(&replies(&mut answer).await.unwrap()), ["hi"]);
}

#[tokio::test]
async fn not_a_grpc_server() {
    let server = zinne_testserver::spawn().await;
    let mut req = request(&server.base_url, "Say");
    req.url = format!("{}/status/404", server.base_url);
    let body = GrpcBody::One(Bytes::new());
    let answer = engine().open_grpc(&req, body).await.unwrap();
    assert!(!answer.is_grpc);
    assert_eq!(
        (answer.http_status, answer.http_reason.as_str()),
        (404, "Not Found")
    );
    answer.other_body().await.unwrap();

    // Nobody there at all.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    req.url = format!("http://{}/a.B/C", listener.local_addr().unwrap());
    drop(listener);
    let body = GrpcBody::One(Bytes::new());
    let e = engine().open_grpc(&req, body).await.err().unwrap();
    assert!(matches!(e, HttpError::Connect(_)), "{e}");
}

/// Dropping a call ends it for the server too, and the connection lives on.
#[tokio::test]
async fn giving_up() {
    let server = zinne_testserver::spawn().await;
    let engine = engine();
    let req = request(&server.base_url, "Repeat");
    let body = GrpcBody::One(word("x", -1));
    let mut answer = engine.open_grpc(&req, body).await.unwrap();
    answer.message().await.unwrap().unwrap();
    drop(answer);
    let req = request(&server.base_url, "Say");
    let body = GrpcBody::One(word("still", 0));
    let answer = engine.open_grpc(&req, body);
    let mut answer = tokio::time::timeout(Duration::from_secs(10), answer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(texts(&replies(&mut answer).await.unwrap()), ["still"]);
}
