//! `/digest`: Digest auth for user `u`, password `p`. An accepted request
//! gets the `/echo` answer.

use std::collections::HashMap;

use axum::{
    body::Body,
    extract::{Query, Request},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use md5::Md5;
use sha2::{Digest as _, Sha256};

/// The query picks the challenge: `algorithm` (`MD5`, `MD5-sess`, `SHA-256`
/// or `SHA-256-sess`; default `MD5`), `qop` (default `auth`, `none` for no
/// `qop`), and `expire=1` to refuse the first nonce as stale.
pub async fn digest(Query(q): Query<HashMap<String, String>>, req: Request) -> Response {
    let algorithm = q.get("algorithm").map_or("MD5", String::as_str);
    let qop = q.get("qop").map_or("auth", String::as_str);
    let expire = q.contains_key("expire");
    let challenge = |nonce: &str, stale: bool| {
        let qop = match qop {
            "none" => String::new(),
            qop => format!(", qop=\"{qop}\""),
        };
        let stale = if stale { ", stale=true" } else { "" };
        let value = format!(
            "Digest realm=\"test, realm\", nonce=\"{nonce}\", opaque=\"op\", \
             algorithm={algorithm}{qop}{stale}"
        );
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, value)],
            "who?",
        )
            .into_response()
    };

    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let given = parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Digest "));
    let Some(given) = given else {
        return challenge("n0", false);
    };
    // Neither the realm nor the test's URLs put `, ` between two fields'
    // quotes, so this is enough to read an answer.
    let given = given.replace("test, realm", "test realm");
    let fields: HashMap<&str, &str> = given
        .split(", ")
        .filter_map(|f| f.split_once('='))
        .map(|(n, v)| (n, v.trim_matches('"')))
        .collect();
    let get = |n: &str| fields.get(n).copied().unwrap_or_default();
    if expire && get("nonce") == "n0" {
        return challenge("n1", true);
    }

    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
    let h = |data: &[u8]| {
        if algorithm.starts_with("SHA-256") {
            hex(&Sha256::digest(data))
        } else {
            hex(&Md5::digest(data))
        }
    };
    let (nonce, cnonce) = (get("nonce"), get("cnonce"));
    let mut a1 = h(b"u:test, realm:p");
    if algorithm.ends_with("-sess") {
        a1 = h(format!("{a1}:{nonce}:{cnonce}").as_bytes());
    }
    let uri = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let mut a2 = format!("{}:{uri}", parts.method);
    if qop == "auth-int" {
        a2 = format!("{a2}:{}", h(&bytes));
    }
    let a2 = h(a2.as_bytes());
    let want = match qop {
        "none" => h(format!("{a1}:{nonce}:{a2}").as_bytes()),
        qop => h(format!("{a1}:{nonce}:{}:{cnonce}:{qop}:{a2}", get("nc")).as_bytes()),
    };
    let right = get("response") == want
        && get("uri") == uri
        && get("username") == "u"
        && get("opaque") == "op"
        && nonce == if expire { "n1" } else { "n0" };
    if !right {
        return challenge("n0", false);
    }
    super::echo(Request::from_parts(parts, Body::from(bytes))).await
}
