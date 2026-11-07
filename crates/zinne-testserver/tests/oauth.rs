//! OAuth 2.0 grant endpoints of the test server, over a hand-rolled HTTP/1.1
//! client (no redirect following: the 302 `Location` is asserted directly).

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::Value;

struct Reply {
    status: u16,
    location: Option<String>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("json {e}: {}", self.body))
    }
}

fn request(base: &str, method: &str, path: &str, headers: &[&str], body: &str) -> Reply {
    let addr = base.trim_start_matches("http://");
    let mut s = TcpStream::connect(addr).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for h in headers {
        req.push_str(h);
        req.push_str("\r\n");
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let location = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("location")
            .then(|| v.trim().to_owned())
    });
    Reply {
        status,
        location,
        body: body.to_owned(),
    }
}

const FORM: &str = "Content-Type: application/x-www-form-urlencoded";
const BASIC: &str = "Authorization: Basic aWQ6c2VjcmV0";
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

fn token(base: &str, auth: &[&str], body: &str) -> Reply {
    let mut h = vec![FORM];
    h.extend_from_slice(auth);
    request(base, "POST", "/token", &h, body)
}

/// Run /authorize and return the code from the redirect.
fn get_code(base: &str, challenge: Option<&str>) -> String {
    let mut path = String::from(
        "/authorize?response_type=code&client_id=id&redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fcb&state=xyz",
    );
    if let Some(c) = challenge {
        path.push_str(&format!("&code_challenge={c}&code_challenge_method=S256"));
    }
    let r = request(base, "GET", &path, &[], "");
    assert_eq!(r.status, 302);
    let loc = r.location.unwrap();
    loc.split_once("code=")
        .unwrap()
        .1
        .split('&')
        .next()
        .unwrap()
        .to_owned()
}

fn enc_cb() -> &'static str {
    "http%3A%2F%2F127.0.0.1%3A9%2Fcb"
}

#[tokio::test(flavor = "multi_thread")]
async fn authorize_redirects_with_code_and_state() {
    let srv = zinne_testserver::spawn().await;
    let path = format!(
        "/authorize?response_type=code&client_id=id&redirect_uri={}&state=a%20b",
        enc_cb()
    );
    let r = request(&srv.base_url, "GET", &path, &[], "");
    assert_eq!(r.status, 302);
    let loc = r.location.unwrap();
    assert!(loc.starts_with("http://127.0.0.1:9/cb?code=code-"), "{loc}");
    assert!(loc.ends_with("&state=a%20b"), "{loc}");
    // Bad client, bad response_type, foreign redirect host.
    let bad = |q: &str| request(&srv.base_url, "GET", &format!("/authorize?{q}"), &[], "").status;
    let cb = enc_cb();
    assert_eq!(
        bad(&format!(
            "response_type=code&client_id=nope&redirect_uri={cb}"
        )),
        400
    );
    assert_eq!(
        bad(&format!(
            "response_type=token&client_id=id&redirect_uri={cb}"
        )),
        400
    );
    assert_eq!(
        bad("response_type=code&client_id=id&redirect_uri=http%3A%2F%2Fevil.example%2Fcb"),
        400
    );
    assert_eq!(
        bad("response_type=code&client_id=id&redirect_uri=https%3A%2F%2F127.0.0.1%2Fcb"),
        400
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn authorize_error_redirect() {
    let srv = zinne_testserver::spawn().await;
    let path = format!(
        "/authorize?response_type=code&client_id=id&redirect_uri={}&state=s1&error=access_denied",
        enc_cb()
    );
    let r = request(&srv.base_url, "GET", &path, &[], "");
    assert_eq!(r.status, 302);
    assert_eq!(
        r.location.unwrap(),
        "http://127.0.0.1:9/cb?error=access_denied&error_description=User+denied&state=s1"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn authorize_form_page_links_to_approve() {
    let srv = zinne_testserver::spawn().await;
    let path = format!(
        "/authorize?response_type=code&client_id=id&redirect_uri={}&state=%3Cb%3E&form=1",
        enc_cb()
    );
    let r = request(&srv.base_url, "GET", &path, &[], "");
    assert_eq!(r.status, 200);
    assert!(r.body.contains(r#"<a id="approve""#), "{}", r.body);
    assert!(!r.body.contains("form=1"), "{}", r.body);
    assert!(!r.body.contains("<b>"), "{}", r.body);
    assert!(
        r.body.contains("/authorize?response_type=code"),
        "{}",
        r.body
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn code_exchange_checks_verifier() {
    let srv = zinne_testserver::spawn().await;
    let b = &srv.base_url;
    let code = get_code(b, Some(CHALLENGE));
    let body = format!(
        "grant_type=authorization_code&code={code}&redirect_uri={}&code_verifier=wrong",
        enc_cb()
    );
    let r = token(b, &[BASIC], &body);
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"], "invalid_grant");

    let code = get_code(b, Some(CHALLENGE));
    let body = format!(
        "grant_type=authorization_code&code={code}&redirect_uri={}&code_verifier={VERIFIER}",
        enc_cb()
    );
    let r = token(b, &[BASIC], &body);
    assert_eq!(r.status, 200, "{}", r.body);
    let j = r.json();
    assert!(j["access_token"].as_str().unwrap().starts_with("tok-ac-"));
    assert_eq!(j["expires_in"], 3600);
    assert_eq!(j["refresh_token"], "ref-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn code_is_single_use() {
    let srv = zinne_testserver::spawn().await;
    let b = &srv.base_url;
    let code = get_code(b, None);
    let body = format!(
        "grant_type=authorization_code&code={code}&redirect_uri={}",
        enc_cb()
    );
    assert_eq!(token(b, &[BASIC], &body).status, 200);
    assert_eq!(token(b, &[BASIC], &body).status, 400);
    // Wrong redirect_uri is rejected too.
    let code = get_code(b, None);
    let body = format!(
        "grant_type=authorization_code&code={code}&redirect_uri=http%3A%2F%2Flocalhost%2Fx"
    );
    assert_eq!(token(b, &[BASIC], &body).status, 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn password_grant() {
    let srv = zinne_testserver::spawn().await;
    let b = &srv.base_url;
    let r = token(
        b,
        &[BASIC],
        "grant_type=password&username=alice&password=pw",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let j = r.json();
    assert!(j["access_token"].as_str().unwrap().starts_with("tok-pw-"));
    assert_eq!(j["refresh_token"], "ref-1");
    let r = token(
        b,
        &[BASIC],
        "grant_type=password&username=alice&password=pw&scope=rotate&expires_in=1",
    );
    assert_eq!(r.json()["refresh_token"], "ref-2");
    let r = token(
        b,
        &[BASIC],
        "grant_type=password&username=alice&password=bad",
    );
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"], "invalid_grant");
    let r = token(b, &[], "grant_type=password&username=alice&password=pw");
    assert_eq!(r.status, 401);
    assert_eq!(r.json()["error"], "invalid_client");
    // Client credentials in the body work too; ?expires_in applies.
    let r = request(
        b,
        "POST",
        "/token?expires_in=7",
        &[FORM],
        "grant_type=password&username=alice&password=pw&client_id=id&client_secret=secret",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["expires_in"], 7);
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_ref1_and_ref2() {
    let srv = zinne_testserver::spawn().await;
    let b = &srv.base_url;
    for _ in 0..2 {
        let r = token(b, &[BASIC], "grant_type=refresh_token&refresh_token=ref-1");
        assert_eq!(r.status, 200);
        let j = r.json();
        assert!(j["access_token"].as_str().unwrap().starts_with("tok-rf-"));
        assert!(j.get("refresh_token").is_none());
    }
    let r = token(b, &[BASIC], "grant_type=refresh_token&refresh_token=ref-2");
    assert_eq!(r.json()["refresh_token"], "ref-3");
    let r = token(b, &[BASIC], "grant_type=refresh_token&refresh_token=ref-3");
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"], "invalid_grant");
}

#[tokio::test(flavor = "multi_thread")]
async fn public_client_without_secret() {
    let srv = zinne_testserver::spawn().await;
    let r = token(
        &srv.base_url,
        &[],
        "grant_type=refresh_token&refresh_token=ref-1&client_id=public",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let r = token(
        &srv.base_url,
        &[],
        "grant_type=refresh_token&refresh_token=ref-1&client_id=other",
    );
    assert_eq!(r.status, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_are_distinct() {
    let srv = zinne_testserver::spawn().await;
    let a = token(
        &srv.base_url,
        &[BASIC],
        "grant_type=refresh_token&refresh_token=ref-1",
    );
    let b = token(
        &srv.base_url,
        &[BASIC],
        "grant_type=refresh_token&refresh_token=ref-1",
    );
    assert_ne!(a.json()["access_token"], b.json()["access_token"]);
}
