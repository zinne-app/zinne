use tokio_util::sync::CancellationToken;
use zinne_http::{
    HttpEngine, HttpError, HttpSettings, PreparedBody, PreparedRequest, ProxySetting,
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
        follow_redirects: true,
        skip_tls_verify: false,
    }
}

fn json(resp: &zinne_http::HttpResponse) -> serde_json::Value {
    serde_json::from_slice(&resp.body).unwrap()
}

fn encode(s: &str) -> String {
    s.replace(':', "%3A")
        .replace('/', "%2F")
        .replace('?', "%3F")
}

#[tokio::test]
async fn follows_chain_and_records_hops() {
    let s = zinne_testserver::spawn().await;
    let resp = engine()
        .send(
            req("GET", format!("{}/redirect/3", s.base_url)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.redirects.len(), 3);
    assert!(resp.final_url.ends_with("/echo"), "{}", resp.final_url);
    let hops: Vec<_> = resp
        .redirects
        .iter()
        .map(|h| (h.status, h.url.clone()))
        .collect();
    assert_eq!(
        hops,
        vec![
            (302, format!("{}/redirect/3", s.base_url)),
            (302, format!("{}/redirect/2", s.base_url)),
            (302, format!("{}/redirect/1", s.base_url)),
        ]
    );
}

#[tokio::test]
async fn post_303_becomes_get() {
    let s = zinne_testserver::spawn().await;
    let mut r = req(
        "POST",
        format!("{}/redirect-to?status=303&url=/echo", s.base_url),
    );
    r.headers
        .push(("Content-Type".into(), "application/json".into()));
    r.body = PreparedBody::Bytes(br#"{"a":1}"#.to_vec());
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let j = json(&resp);
    assert_eq!(j["method"], "GET");
    assert_eq!(j["body_utf8"], "");
    assert!(j["headers"].get("content-type").is_none(), "{j}");
    assert!(j["headers"].get("content-length").is_none(), "{j}");
    assert_eq!(resp.redirects.len(), 1);
    assert_eq!(resp.redirects[0].status, 303);
}

#[tokio::test]
async fn post_302_becomes_get() {
    let s = zinne_testserver::spawn().await;
    let mut r = req(
        "POST",
        format!("{}/redirect-to?status=302&url=/echo", s.base_url),
    );
    r.body = PreparedBody::Bytes(b"payload".to_vec());
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let j = json(&resp);
    assert_eq!(j["method"], "GET");
    assert_eq!(j["body_utf8"], "");
}

#[tokio::test]
async fn head_301_keeps_method() {
    let s = zinne_testserver::spawn().await;
    let r = req(
        "HEAD",
        format!("{}/redirect-to?status=301&url=/status/204", s.base_url),
    );
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 204);
    assert_eq!(resp.redirects.len(), 1);
}

#[tokio::test]
async fn post_307_keeps_method_and_body() {
    let s = zinne_testserver::spawn().await;
    let mut r = req(
        "POST",
        format!("{}/redirect-to?status=307&url=/echo", s.base_url),
    );
    r.headers
        .push(("Content-Type".into(), "application/json".into()));
    r.body = PreparedBody::Bytes(br#"{"a":1}"#.to_vec());
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let j = json(&resp);
    assert_eq!(j["method"], "POST");
    assert_eq!(j["body_utf8"], r#"{"a":1}"#);
    assert_eq!(j["headers"]["content-type"], "application/json");
}

#[tokio::test]
async fn put_308_keeps_method_and_body() {
    let s = zinne_testserver::spawn().await;
    let mut r = req(
        "PUT",
        format!("{}/redirect-to?status=308&url=/echo", s.base_url),
    );
    r.body = PreparedBody::Bytes(b"data".to_vec());
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let j = json(&resp);
    assert_eq!(j["method"], "PUT");
    assert_eq!(j["body_utf8"], "data");
}

#[tokio::test]
async fn relative_location_resolves_against_current_url() {
    let s = zinne_testserver::spawn().await;
    // `echo?x=1` is relative to `/redirect-to`, so it resolves to `/echo?x=1`.
    let r = req(
        "GET",
        format!("{}/redirect-to?url={}", s.base_url, encode("echo?x=1")),
    );
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.final_url, format!("{}/echo?x=1", s.base_url));
    assert_eq!(json(&resp)["query"], "x=1");
}

#[tokio::test]
async fn authorization_dropped_on_host_change_only() {
    let s = zinne_testserver::spawn().await;
    // Same origin: Authorization is kept.
    let mut r = req("GET", format!("{}/redirect-to?url=/echo", s.base_url));
    r.headers.push(("Authorization".into(), "Bearer t".into()));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(json(&resp)["headers"]["authorization"], "Bearer t");

    // 127.0.0.1 -> localhost is a host change: Authorization is dropped,
    // other headers are kept.
    let port = s.base_url.rsplit(':').next().unwrap();
    let target = format!("http://localhost:{port}/echo");
    let mut r = req(
        "GET",
        format!("{}/redirect-to?url={}", s.base_url, encode(&target)),
    );
    r.headers.push(("Authorization".into(), "Bearer t".into()));
    r.headers.push(("X-Keep".into(), "1".into()));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.final_url, target);
    let j = json(&resp);
    assert!(j["headers"].get("authorization").is_none(), "{j}");
    assert_eq!(j["headers"]["x-keep"], "1");
}

#[tokio::test]
async fn no_follow_returns_3xx() {
    let s = zinne_testserver::spawn().await;
    let mut r = req("GET", format!("{}/redirect/3", s.base_url));
    r.follow_redirects = false;
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 302);
    assert!(resp.redirects.is_empty());
    assert_eq!(resp.final_url, format!("{}/redirect/3", s.base_url));
    assert!(
        resp.headers
            .iter()
            .any(|(k, v)| k == "location" && v == "/redirect/2")
    );
}

#[tokio::test]
async fn redirect_without_location_is_returned_as_is() {
    let s = zinne_testserver::spawn().await;
    let r = req("GET", format!("{}/status/302", s.base_url));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 302);
    assert!(resp.redirects.is_empty());
}

#[tokio::test]
async fn ten_redirects_are_allowed() {
    let s = zinne_testserver::spawn().await;
    let r = req("GET", format!("{}/redirect/10", s.base_url));
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.redirects.len(), 10);
}

#[tokio::test]
async fn too_many_redirects() {
    let s = zinne_testserver::spawn().await;
    let r = req("GET", format!("{}/redirect/11", s.base_url));
    let err = engine()
        .send(r, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err, HttpError::TooManyRedirects);
}

#[tokio::test]
async fn multipart_body_resent_on_307() {
    let s = zinne_testserver::spawn().await;
    let mut r = req(
        "POST",
        format!("{}/redirect-to?status=307&url=/echo", s.base_url),
    );
    r.body = PreparedBody::Multipart(vec![zinne_http::PreparedPart {
        name: "x".into(),
        kind: zinne_http::PreparedPartKind::Text("1".into()),
    }]);
    let resp = engine().send(r, CancellationToken::new()).await.unwrap();
    let j = json(&resp);
    assert_eq!(j["multipart"][0]["name"], "x");
    assert_eq!(j["multipart"][0]["text"], "1");
}

#[tokio::test]
async fn timeout_covers_whole_redirect_chain() {
    let s = zinne_testserver::spawn().await;
    let mut r = req("GET", format!("{}/redirect-to?url=/slow/2000", s.base_url));
    r.timeout = Some(std::time::Duration::from_millis(200));
    let err = engine()
        .send(r, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(err, HttpError::Timeout);
}
