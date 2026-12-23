use tokio_util::sync::CancellationToken;
use zinne_http::{
    CookieInfo, HttpEngine, HttpError, HttpSettings, PreparedBody, PreparedRequest, ProxySetting,
};

fn settings() -> HttpSettings {
    HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    }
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

fn json(resp: &zinne_http::HttpResponse) -> serde_json::Value {
    serde_json::from_slice(&resp.body).unwrap()
}

#[tokio::test]
async fn cookie_jar_persists_and_clears() {
    let s = zinne_testserver::spawn().await;
    let engine = HttpEngine::new(settings()).unwrap();
    let c = CancellationToken::new;

    engine
        .send(req(format!("{}/set-cookie/sid/abc", s.base_url)), c())
        .await
        .unwrap();
    let resp = engine
        .send(req(format!("{}/echo", s.base_url)), c())
        .await
        .unwrap();
    let cookie = json(&resp)["headers"]["cookie"].clone();
    assert!(
        cookie.as_str().is_some_and(|v| v.contains("sid=abc")),
        "{cookie}"
    );

    assert_eq!(
        engine.cookies(),
        vec![CookieInfo {
            name: "sid".into(),
            value: "abc".into(),
            domain: "127.0.0.1".into(),
            path: "/".into(),
            ..CookieInfo::default()
        }]
    );

    engine.clear_cookies();
    assert!(engine.cookies().is_empty());
    let resp = engine
        .send(req(format!("{}/echo", s.base_url)), c())
        .await
        .unwrap();
    let j = json(&resp);
    assert!(j["headers"].get("cookie").is_none(), "{j}");
}

#[tokio::test]
async fn cookie_set_during_redirect_is_sent_on_next_hop() {
    let s = zinne_testserver::spawn().await;
    let engine = HttpEngine::new(settings()).unwrap();
    let r = req(format!(
        "{}/redirect-to?url=%2Fset-cookie%2Fsid%2Fxyz",
        s.base_url
    ));
    engine.send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(engine.cookies().len(), 1);
    assert_eq!(engine.cookies()[0].value, "xyz");
}

#[tokio::test]
async fn self_signed_rejected_by_default() {
    let s = zinne_testserver::spawn_tls().await;
    let engine = HttpEngine::new(settings()).unwrap();
    let err = engine
        .send(
            req(format!("{}/echo", s.base_url)),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HttpError::Tls(_)), "{err:?}");
}

#[tokio::test]
async fn skip_verify_accepts() {
    let s = zinne_testserver::spawn_tls().await;
    let engine = HttpEngine::new(settings()).unwrap();
    let mut r = req(format!("{}/echo", s.base_url));
    r.skip_tls_verify = true;
    let resp = engine.send(r, CancellationToken::new()).await.unwrap();
    assert_eq!(resp.status, 200);

    // The skip applies to that request only; the verifying client still rejects.
    let err = engine
        .send(
            req(format!("{}/echo", s.base_url)),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, HttpError::Tls(_)), "{err:?}");
}

#[tokio::test]
async fn custom_ca_accepts() {
    let s = zinne_testserver::spawn_tls().await;
    let engine = HttpEngine::new(HttpSettings {
        ca_file: Some(s.cert_pem_path.clone()),
        ..settings()
    })
    .unwrap();
    let resp = engine
        .send(
            req(format!("{}/echo", s.base_url)),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(json(&resp)["path"], "/echo");
}

#[tokio::test]
async fn missing_ca_file_fails_at_construction() {
    let dir = tempfile::tempdir().unwrap();
    let result = HttpEngine::new(HttpSettings {
        ca_file: Some(dir.path().join("missing.pem")),
        ..settings()
    });
    assert!(result.is_err());
}

#[tokio::test]
async fn manual_proxy_used() {
    let proxy = zinne_testserver::spawn_proxy().await;
    let engine = HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Manual(proxy.base_url.clone()),
        ..HttpSettings::default()
    })
    .unwrap();
    let resp = engine
        .send(
            req("http://example.invalid/x".into()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&resp.body).into_owned();
    assert!(body.starts_with("via-proxy"), "{body}");
    assert_eq!(body, "via-proxy http://example.invalid/x");
}
