//! Editing the cookie jar, and what is sent from it.

use tokio_util::sync::CancellationToken;
use zinne_http::{
    CookieError, CookieInfo, HttpEngine, HttpSettings, PreparedBody, PreparedRequest, ProxySetting,
    cookie_domain,
};

fn engine() -> HttpEngine {
    HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    })
    .unwrap()
}

/// The `Cookie` header a request to `url` goes out with, sorted.
async fn sent(engine: &HttpEngine, url: String) -> Vec<String> {
    sent_with(engine, url, vec![]).await
}

async fn sent_with(
    engine: &HttpEngine,
    url: String,
    headers: Vec<(String, String)>,
) -> Vec<String> {
    let req = PreparedRequest {
        method: "GET".into(),
        url,
        headers,
        body: PreparedBody::None,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: true,
    };
    let resp = engine.send(req, CancellationToken::new()).await.unwrap();
    let echo: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let header = echo["headers"]["cookie"].as_str().unwrap_or_default();
    let mut all: Vec<String> = header.split("; ").map(String::from).collect();
    all.retain(|c| !c.is_empty());
    all.sort();
    all
}

fn cookie(name: &str, value: &str, domain: &str) -> CookieInfo {
    CookieInfo {
        name: name.into(),
        value: value.into(),
        domain: domain.into(),
        path: "/".into(),
        ..CookieInfo::default()
    }
}

fn now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.unwrap().as_secs() as i64
}

#[tokio::test]
async fn an_added_cookie_is_sent_where_it_belongs() {
    let s = zinne_testserver::spawn().await;
    let port = s.base_url.rsplit(':').next().unwrap();
    let e = engine();
    e.set_cookie(&cookie("a", "1", "127.0.0.1"), None).unwrap();
    let at_path = CookieInfo {
        path: "/echo".into(),
        ..cookie("b", "x y=\"z\", ü", "127.0.0.1")
    };
    e.set_cookie(&at_path, None).unwrap();
    let elsewhere = CookieInfo {
        path: "/other".into(),
        ..cookie("c", "3", "127.0.0.1")
    };
    e.set_cookie(&elsewhere, None).unwrap();
    e.set_cookie(&cookie("d", "4", "example.com"), None)
        .unwrap();
    // It goes to this computer without TLS too, as in browsers.
    let secure = CookieInfo {
        secure: true,
        http_only: true,
        expires: Some(now() + 3600),
        ..cookie("e", "5", "127.0.0.1")
    };
    e.set_cookie(&secure, None).unwrap();
    let got = sent(&e, format!("{}/echo", s.base_url)).await;
    assert_eq!((got[0].as_str(), got[2].as_str()), ("a=1", "e=5"));
    assert!(got[1].starts_with("b=x y=\"z\", "), "{got:?}");
    assert_eq!(got.len(), 3);
    assert!(e.cookies().contains(&secure));

    // A host of its own, though it is the same computer.
    let local = format!("http://localhost:{port}/echo");
    assert!(sent(&e, local.clone()).await.is_empty());
    e.set_cookie(&cookie("f", "6", "localhost"), None).unwrap();
    assert_eq!(sent(&e, local).await, ["f=6"]);
}

#[tokio::test]
async fn changing_and_removing() {
    let s = zinne_testserver::spawn().await;
    let url = format!("{}/echo", s.base_url);
    let e = engine();
    let old = e.set_cookie(&cookie("a", "1", "127.0.0.1"), None).unwrap();
    let new = CookieInfo {
        value: "2".into(),
        ..old.clone()
    };
    let new = e.set_cookie(&new, Some(&old)).unwrap();
    assert_eq!(sent(&e, url.clone()).await, ["a=2"]);
    // A header of the request's own takes the jar's place.
    let own = vec![("Cookie".into(), "mine=1".into())];
    assert_eq!(sent_with(&e, url.clone(), own).await, ["mine=1"]);
    // Another name is another cookie: the old one goes.
    let renamed = CookieInfo {
        name: "b".into(),
        ..new.clone()
    };
    e.set_cookie(&renamed, Some(&new)).unwrap();
    assert_eq!(sent(&e, url.clone()).await, ["b=2"]);

    // Neither adding nor renaming takes another one's place.
    e.set_cookie(&cookie("c", "3", "127.0.0.1"), None).unwrap();
    let onto = CookieInfo {
        name: "c".into(),
        ..renamed.clone()
    };
    let before = e.cookies();
    assert_eq!(
        e.set_cookie(&onto, Some(&renamed)),
        Err(CookieError::Exists)
    );
    assert_eq!(e.set_cookie(&onto, None), Err(CookieError::Exists));
    assert_eq!(e.cookies(), before);

    // One that is gone by now is made again.
    e.remove_cookie(&renamed);
    e.remove_cookie(&renamed);
    assert_eq!(sent(&e, url).await, ["c=3"]);
    e.set_cookie(&new, Some(&renamed)).unwrap();
    assert_eq!(e.cookies().len(), 2);
}

#[test]
fn what_is_refused() {
    let e = engine();
    let refused = |c: CookieInfo| e.set_cookie(&c, None).unwrap_err();
    assert_eq!(refused(cookie(" ", "", "h")), CookieError::NoName);
    assert_eq!(refused(cookie("a=b", "", "h")), CookieError::Name);
    assert_eq!(refused(cookie("a;b", "", "h")), CookieError::Name);
    assert_eq!(refused(cookie("a", "1; b=2", "h")), CookieError::Value);
    assert_eq!(refused(cookie("a", "1\r\nX: y", "h")), CookieError::Value);
    for domain in ["", " ", "a b", "{{host}}", "https://", "*", "a*.com"] {
        let got = refused(cookie("a", "", domain));
        assert_eq!(got, CookieError::Domain, "{domain:?}");
    }
    let path = |path: &str| CookieInfo {
        path: path.into(),
        ..cookie("a", "", "h")
    };
    assert_eq!(refused(path("x")), CookieError::Path);
    assert_eq!(refused(path("/x;y")), CookieError::Path);
    let past = CookieInfo {
        expires: Some(now() - 1),
        ..cookie("a", "", "h")
    };
    assert_eq!(refused(past), CookieError::Expired);
    let never = CookieInfo {
        expires: Some(i64::MAX),
        ..cookie("a", "", "h")
    };
    assert_eq!(refused(never), CookieError::Expired);
    assert!(e.cookies().is_empty());
}

#[test]
fn domains_as_people_type_them() {
    let host = |text| cookie_domain(text).unwrap();
    let is = |text, domain: &str, below| assert_eq!(host(text), (domain.into(), below), "{text}");
    is(" Example.COM ", "example.com", false);
    is(".example.com", "example.com", true);
    is("*.example.com", "example.com", true);
    is(
        "https://api.example.com:8443/v1?x=1",
        "api.example.com",
        false,
    );
    is("localhost:3000", "localhost", false);
    is("my_host", "my_host", false);
    is("bücher.example", "xn--bcher-kva.example", false);
    is(".127.0.0.1", "127.0.0.1", false);
    is("[::1]:80", "[::1]", false);

    let e = engine();
    let typed = CookieInfo {
        path: String::new(),
        ..cookie(" a ", " 1 ", ".Example.com")
    };
    let kept = CookieInfo {
        subdomains: true,
        ..cookie("a", "1", "example.com")
    };
    assert_eq!(e.set_cookie(&typed, None), Ok(kept.clone()));
    assert_eq!(e.cookies(), [kept]);
    // An address has nothing below it.
    let address = CookieInfo {
        subdomains: true,
        ..cookie("a", "1", "[::1]")
    };
    assert!(!e.set_cookie(&address, None).unwrap().subdomains);
}

/// What a server sets shows with all it said, and is gone when it says so.
#[tokio::test]
async fn cookies_from_a_server() {
    use axum::http::header::SET_COOKIE;
    use axum::routing::get;
    let set = |cookie: &'static str| get(move || async move { [(SET_COOKIE, cookie)] });
    let app = axum::Router::new()
        .route(
            "/in",
            set("sid=x; Path=/in; Max-Age=100; Secure; HttpOnly; SameSite=Lax"),
        )
        .route("/out", set("sid=; Path=/in; Max-Age=0"));
    let s = zinne_testserver::serve(app).await;
    let e = engine();
    let ask = |path: &str| PreparedRequest {
        method: "GET".into(),
        url: format!("{}{path}", s.base_url),
        headers: vec![],
        body: PreparedBody::None,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: false,
    };
    e.send(ask("/in"), CancellationToken::new()).await.unwrap();
    let got = e.cookies();
    assert_eq!(got.len(), 1);
    let left = got[0].expires.unwrap() - now();
    assert!((60..=100).contains(&left), "{left}");
    assert!(got[0].secure && got[0].http_only && !got[0].subdomains);
    assert_eq!(got[0].path, "/in");
    e.send(ask("/out"), CancellationToken::new()).await.unwrap();
    assert_eq!(e.cookies(), []);
    // Its place is free again.
    e.set_cookie(&got[0], None).unwrap();
    assert_eq!(e.cookies(), got);
}
