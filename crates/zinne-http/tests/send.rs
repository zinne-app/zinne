use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, PreparedBody, PreparedPart, PreparedPartKind,
    PreparedRequest, ProxySetting,
};

fn engine() -> HttpEngine {
    HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    })
    .unwrap()
}

fn req(method: &str, url: String) -> PreparedRequest {
    PreparedRequest {
        method: method.into(),
        url,
        headers: vec![],
        body: PreparedBody::None,
        timeout: None,
        follow_redirects: false,
        skip_tls_verify: false,
    }
}

fn json(resp: &zinne_http::HttpResponse) -> serde_json::Value {
    serde_json::from_slice(&resp.body).unwrap()
}

#[tokio::test]
async fn get_with_headers_roundtrips() {
    let s = zinne_testserver::spawn().await;
    let mut r = req("GET", format!("{}/echo?q=1", s.base_url));
    r.headers.push(("X-A".into(), "1".into()));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let j = json(&resp);
    assert_eq!(j["method"], "GET");
    assert_eq!(j["query"], "q=1");
    assert_eq!(j["headers"]["x-a"], "1");
}

#[tokio::test]
async fn post_bytes_body() {
    let s = zinne_testserver::spawn().await;
    let mut r = req("POST", format!("{}/echo", s.base_url));
    r.body = PreparedBody::Bytes(br#"{"a":1}"#.to_vec());
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(json(&resp)["body_utf8"], r#"{"a":1}"#);
}

#[tokio::test]
async fn multipart_text_and_file() {
    let s = zinne_testserver::spawn().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hello.txt");
    std::fs::write(&path, "hi there").unwrap();
    let mut r = req("POST", format!("{}/echo", s.base_url));
    r.body = PreparedBody::Multipart(vec![
        PreparedPart {
            name: "x".into(),
            kind: PreparedPartKind::Text("1".into()),
        },
        PreparedPart {
            name: "f".into(),
            kind: PreparedPartKind::File { path },
        },
    ]);
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let parts = json(&resp)["multipart"].clone();
    assert_eq!(parts[0]["name"], "x");
    assert_eq!(parts[0]["text"], "1");
    assert_eq!(parts[1]["name"], "f");
    assert_eq!(parts[1]["filename"], "hello.txt");
    assert_eq!(parts[1]["text"], "hi there");
}

#[tokio::test]
async fn status_and_reason() {
    let s = zinne_testserver::spawn().await;
    let r = req("GET", format!("{}/status/404", s.base_url));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 404);
    assert_eq!(resp.reason, "Not Found");
}

#[tokio::test]
async fn timeout_maps_to_timeout() {
    let s = zinne_testserver::spawn().await;
    let mut r = req("GET", format!("{}/slow/500", s.base_url));
    r.timeout = Some(Duration::from_millis(50));
    let err = engine()
        .send(r, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err, HttpError::Timeout);
}

#[tokio::test]
async fn cancel_maps_to_cancelled() {
    let s = zinne_testserver::spawn().await;
    let r = req("GET", format!("{}/slow/1000", s.base_url));
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        c2.cancel();
    });
    let start = Instant::now();
    let err = engine().send(r, cancel).await.unwrap_err();
    assert_eq!(err, HttpError::Cancelled);
    assert!(start.elapsed() < Duration::from_millis(200));
}

#[tokio::test]
async fn connect_refused_maps_to_connect() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let r = req("GET", format!("http://127.0.0.1:{port}/"));
    let err = engine()
        .send(r, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(err, HttpError::Connect(_)), "{err:?}");
}

#[tokio::test]
async fn large_body_received() {
    let s = zinne_testserver::spawn().await;
    let r = req("GET", format!("{}/bytes/52428800", s.base_url));
    let start = Instant::now();
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    eprintln!("large body took {:?}", start.elapsed());
    assert_eq!(resp.body.len(), 52_428_800);
}

#[tokio::test]
async fn gzip_response_decoded() {
    let s = zinne_testserver::spawn().await;
    let mut r = req("GET", format!("{}/gzip", s.base_url));
    r.headers
        .push(("Accept-Encoding".into(), "gzip, deflate".into()));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(&resp.body[..], br#"{"gzip":true}"#.as_slice());
}

#[tokio::test]
async fn default_user_agent_sent_and_overridable() {
    let s = zinne_testserver::spawn().await;
    let e = engine();
    let resp = e
        .send(
            req("GET", format!("{}/echo", s.base_url)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        json(&resp)["headers"]["user-agent"],
        zinne_http::DEFAULT_USER_AGENT
    );
    let mut r = req("GET", format!("{}/echo", s.base_url));
    r.headers.push(("User-Agent".into(), "mine/1".into()));
    let resp = e.send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(json(&resp)["headers"]["user-agent"], "mine/1");
}
