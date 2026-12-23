//! Digest and AWS Signature auth against the test server.

use tokio_util::sync::CancellationToken;
use zinne_http::{
    HttpEngine, HttpSettings, PreparedBody, PreparedPart, PreparedPartKind, PreparedRequest,
    ProxySetting, SendAuth, Sent, SigV4,
};

fn req(method: &str, url: String, body: PreparedBody) -> PreparedRequest {
    PreparedRequest {
        method: method.into(),
        url,
        headers: vec![],
        body,
        timeout: None,
        follow_redirects: true,
        skip_tls_verify: false,
    }
}

async fn send(req: PreparedRequest, auth: SendAuth) -> Sent {
    HttpEngine::new(HttpSettings {
        proxy: ProxySetting::Off,
        ..HttpSettings::default()
    })
    .unwrap()
    .send_with_auth(req, Some(auth), CancellationToken::new())
    .await
    .unwrap()
}

fn digest(password: &str) -> SendAuth {
    SendAuth::Digest {
        username: "u".into(),
        password: password.into(),
    }
}

fn aws(service: &str) -> SendAuth {
    SendAuth::AwsSigV4(SigV4 {
        access_key: "AK".into(),
        secret_key: "sk".into(),
        session_token: "tok".into(),
        region: "r".into(),
        service: service.into(),
    })
}

fn json(sent: &Sent) -> serde_json::Value {
    serde_json::from_slice(&sent.response.body).unwrap()
}

fn encode(s: &str) -> String {
    s.replace(':', "%3A").replace('/', "%2F")
}

fn form() -> PreparedBody {
    let dir = env!("CARGO_MANIFEST_DIR");
    PreparedBody::Multipart(vec![
        PreparedPart {
            name: "a".into(),
            kind: PreparedPartKind::Text("1".into()),
        },
        PreparedPart {
            name: "f".into(),
            kind: PreparedPartKind::File {
                path: format!("{dir}/Cargo.toml").into(),
            },
        },
    ])
}

#[tokio::test]
async fn digest_answers_every_kind_of_challenge() {
    let s = zinne_testserver::spawn().await;
    for algorithm in ["MD5", "MD5-sess", "SHA-256", "SHA-256-sess"] {
        for qop in ["auth", "auth-int", "none"] {
            for expire in ["", "&expire=1"] {
                let url = format!(
                    "{}/digest?algorithm={algorithm}&qop={qop}{expire}",
                    s.base_url
                );
                let body = PreparedBody::Bytes(b"hello".to_vec());
                let sent = send(req("POST", url.clone(), body), digest("p")).await;
                assert_eq!(sent.response.status, 200, "{url}");
                assert_eq!(json(&sent)["body_utf8"], "hello");
                let added = sent.auth.unwrap();
                assert_eq!(added.url, url);
                assert_eq!(added.headers.len(), 1);
                assert_eq!(added.headers[0].0, "Authorization");
            }
        }
    }
}

#[tokio::test]
async fn digest_with_the_wrong_password_is_a_401() {
    let s = zinne_testserver::spawn().await;
    for extra in ["", "?expire=1"] {
        let url = format!("{}/digest{extra}", s.base_url);
        let sent = send(req("GET", url, PreparedBody::None), digest("no")).await;
        assert_eq!(sent.response.status, 401);
        assert_eq!(&sent.response.body[..], b"who?");
    }
}

#[tokio::test]
async fn digest_covers_a_multipart_body() {
    let s = zinne_testserver::spawn().await;
    let url = format!("{}/digest?qop=auth-int", s.base_url);
    let sent = send(req("POST", url, form()), digest("p")).await;
    let got = json(&sent);
    assert_eq!(got["multipart"][0]["text"], "1");
    assert_eq!(got["multipart"][1]["filename"], "Cargo.toml");
}

#[tokio::test]
async fn digest_adds_nothing_unless_asked() {
    let s = zinne_testserver::spawn().await;
    let url = format!("{}/echo", s.base_url);
    let sent = send(req("GET", url, PreparedBody::None), digest("p")).await;
    assert_eq!(json(&sent)["headers"].get("authorization"), None);
    assert!(sent.auth.unwrap().headers.is_empty());
}

/// Redirects on the origin are answered; another origin gets no answer.
#[tokio::test]
async fn redirects_keep_auth_on_the_origin_only() {
    let (a, b) = (
        zinne_testserver::spawn().await,
        zinne_testserver::spawn().await,
    );
    let to = |target: &str, path: &str| {
        let location = encode(&format!("{target}{path}"));
        format!("{}/redirect-to?status=307&url={location}", a.base_url)
    };
    let get = |url: String| req("GET", url, PreparedBody::None);

    let sent = send(get(to(&a.base_url, "/digest")), digest("p")).await;
    assert_eq!(sent.response.status, 200);
    let sent = send(get(to(&b.base_url, "/digest")), digest("p")).await;
    assert_eq!(sent.response.status, 401);

    // The signature is made anew: it covers the path.
    let sent = send(get(to(&a.base_url, "/echo")), aws("s3")).await;
    let got = json(&sent);
    let first = &sent.auth.as_ref().unwrap().headers;
    let (_, first) = first.iter().find(|(n, _)| n == "Authorization").unwrap();
    let second = got["headers"]["authorization"].as_str().unwrap();
    assert!(second.starts_with("AWS4-HMAC-SHA256 "));
    assert_ne!(first, second);

    let sent = send(get(to(&b.base_url, "/echo")), aws("s3")).await;
    let headers = &json(&sent)["headers"];
    for name in ["authorization", "x-amz-security-token", "x-amz-date"] {
        assert_eq!(headers.get(name), None, "{name}");
    }
}

#[tokio::test]
async fn signs_a_multipart_body_as_sent() {
    let s = zinne_testserver::spawn().await;
    let url = format!("{}/echo?a=x+y", s.base_url);
    let sent = send(req("POST", url, form()), aws("s3")).await;
    let got = json(&sent);
    assert_eq!(got["multipart"][0]["text"], "1");
    assert_eq!(got["query"], "a=x%20y");
    assert_eq!(got["headers"]["x-amz-security-token"], "tok");
    let auth = got["headers"]["authorization"].as_str().unwrap();
    assert!(
        auth.contains(
            "SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-security-token,"
        ),
        "{auth}"
    );
}

#[tokio::test]
async fn an_explicit_authorization_header_wins() {
    let s = zinne_testserver::spawn().await;
    for auth in [digest("p"), aws("s3")] {
        let mut r = req("GET", format!("{}/echo", s.base_url), PreparedBody::None);
        r.headers = vec![("authorization".into(), "mine".into())];
        let sent = send(r, auth).await;
        assert_eq!(json(&sent)["headers"]["authorization"], "mine");
        assert_eq!(sent.auth, None);
    }
}
