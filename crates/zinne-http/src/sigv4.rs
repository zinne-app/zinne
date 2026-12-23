//! AWS Signature Version 4: the headers that sign a request.

use hmac::{Hmac, KeyInit, Mac};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, HOST, HeaderMap, HeaderName, HeaderValue};
use sha2::{Digest as _, Sha256};

use crate::HttpError;
use crate::digest::hex;

/// The keys and scope to sign with. No `Debug`: it holds secrets.
#[derive(Clone, PartialEq)]
pub struct SigV4 {
    pub access_key: String,
    pub secret_key: String,
    /// Of temporary credentials; empty for none.
    pub session_token: String,
    pub region: String,
    pub service: String,
}

/// AWS leaves only the unreserved characters unencoded.
const ENCODED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
const ENCODED_PATH: &AsciiSet = &ENCODED.remove(b'/');

const DATE: HeaderName = HeaderName::from_static("x-amz-date");
const TOKEN: HeaderName = HeaderName::from_static("x-amz-security-token");
const CONTENT_SHA256: HeaderName = HeaderName::from_static("x-amz-content-sha256");

/// Headers that proxies rewrite, or that the HTTP client sets later. AWS
/// doesn't need them signed, and signing them makes signatures fail.
const UNSIGNED: [&str; 12] = [
    "accept-encoding",
    "authorization",
    "connection",
    "content-length",
    "expect",
    "sec-websocket-extensions",
    "sec-websocket-key",
    "sec-websocket-version",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "x-amzn-trace-id",
];

/// S3 and its variants (`s3express`, `s3-outposts`, …) encode the path once
/// and leave it as it is; every other service normalizes and encodes twice.
fn is_s3(service: &str) -> bool {
    service.starts_with("s3")
}

/// Whether `service` wants the payload hash in a header as well.
/// (`aoss` is OpenSearch Serverless.)
pub fn sends_payload_hash(service: &str) -> bool {
    is_s3(service) || service == "aoss"
}

/// Write a `+` in the query as `%20`: both mean a space in a form-encoded
/// query, but AWS reads only the second as one.
pub(crate) fn plain_spaces(url: &mut Url) {
    if let Some(q) = url.query().filter(|q| q.contains('+')) {
        let q = q.replace('+', "%20");
        url.set_query(Some(&q));
    }
}

/// The time now as `X-Amz-Date` has it.
pub(crate) fn amz_date() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

fn sha256(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hmac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// `/`-separated path as the service will rebuild it from the one sent.
fn canonical_path(path: &str, s3: bool) -> String {
    if s3 {
        let raw: Vec<u8> = percent_decode_str(path).collect();
        // An encoded `/` in a key is the same key to S3.
        return percent_encode(&raw, ENCODED_PATH).to_string();
    }
    let mut merged = String::with_capacity(path.len());
    for c in path.chars() {
        if c != '/' || !merged.ends_with('/') {
            merged.push(c);
        }
    }
    percent_encode(merged.as_bytes(), ENCODED_PATH).to_string()
}

fn canonical_query(query: &str) -> String {
    let encode = |s: &str| {
        let raw: Vec<u8> = percent_decode_str(s).collect();
        percent_encode(&raw, ENCODED).to_string()
    };
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (name, value) = p.split_once('=').unwrap_or((p, ""));
            (encode(name), encode(value))
        })
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// Trimmed, with runs of spaces made one.
fn canonical_value(value: &HeaderValue) -> String {
    String::from_utf8_lossy(value.as_bytes())
        .split([' ', '\t'])
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The `Host` that goes out when none is set.
fn host_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// The headers to add to the request to sign it at `now` (see
/// [`amz_date`]). `X-Amz-*` headers already in `headers` are signed as they
/// are and not added again: `X-Amz-Date` sets the time, and
/// `X-Amz-Content-Sha256` the payload hash (`UNSIGNED-PAYLOAD`, say).
pub(crate) fn sign(
    keys: &SigV4,
    method: &str,
    url: &Url,
    headers: &HeaderMap,
    body: &[u8],
    now: &str,
) -> Result<Vec<(HeaderName, HeaderValue)>, HttpError> {
    let value = |what: &str, text: &str| {
        HeaderValue::from_str(text).map_err(|_| {
            HttpError::InvalidRequest(format!(
                "AWS Signature: the {what} has characters that can't go in a header"
            ))
        })
    };
    let given = |name: &HeaderName| headers.get(name).map(canonical_value);

    let mut added = Vec::new();
    let date = given(&DATE).unwrap_or_else(|| now.to_string());
    if !headers.contains_key(&DATE) {
        added.push((DATE, value("date", &date)?));
    }
    if !keys.session_token.is_empty() && !headers.contains_key(&TOKEN) {
        added.push((TOKEN, value("session token", &keys.session_token)?));
    }
    let payload = match given(&CONTENT_SHA256) {
        Some(given) => given,
        None => {
            let hash = sha256(body);
            if sends_payload_hash(&keys.service) {
                added.push((CONTENT_SHA256, value("payload hash", &hash)?));
            }
            hash
        }
    };

    // Name → values, in name order as the signature wants them.
    let mut signed: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for (name, v) in headers.iter().chain(added.iter().map(|(n, v)| (n, v))) {
        if !UNSIGNED.contains(&name.as_str()) {
            signed
                .entry(name.as_str())
                .or_default()
                .push(canonical_value(v));
        }
    }
    signed
        .entry(HOST.as_str())
        .or_insert_with(|| vec![host_of(url)]);
    let names = signed.keys().copied().collect::<Vec<_>>().join(";");
    let lines: String = signed
        .iter()
        .map(|(n, v)| format!("{n}:{}\n", v.join(",")))
        .collect();

    let request = format!(
        "{method}\n{}\n{}\n{lines}\n{names}\n{payload}",
        canonical_path(url.path(), is_s3(&keys.service)),
        canonical_query(url.query().unwrap_or_default()),
    );
    let day = date.get(..8).unwrap_or(&date);
    let scope = format!("{day}/{}/{}/aws4_request", keys.region, keys.service);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        sha256(request.as_bytes())
    );
    let mut key = format!("AWS4{}", keys.secret_key).into_bytes();
    for part in [day, &keys.region, &keys.service, "aws4_request"] {
        key = hmac(&key, part);
    }
    let signature = hex(&hmac(&key, &to_sign));
    added.push((
        AUTHORIZATION,
        value(
            "access key, region or service",
            &format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, \
                 Signature={signature}",
                keys.access_key
            ),
        )?,
    ));
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in list {
            h.append(
                HeaderName::from_bytes(n.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    fn signature(added: &[(HeaderName, HeaderValue)]) -> String {
        let (name, auth) = added.last().unwrap();
        assert_eq!(name, AUTHORIZATION);
        let auth = auth.to_str().unwrap();
        auth.rsplit_once("Signature=").unwrap().1.to_string()
    }

    /// One case of AWS's published SigV4 test suite.
    fn suite(method: &str, url: &str, extra: &[(&str, &str)], body: &str) -> String {
        let keys = SigV4 {
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: String::new(),
            region: "us-east-1".into(),
            service: "service".into(),
        };
        let added = sign(
            &keys,
            method,
            &Url::parse(url).unwrap(),
            &headers(extra),
            body.as_bytes(),
            "20150830T123600Z",
        )
        .unwrap();
        signature(&added)
    }

    #[test]
    fn aws_test_suite() {
        let base = "https://example.amazonaws.com";
        assert_eq!(
            suite("GET", &format!("{base}/"), &[], ""),
            "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
        assert_eq!(
            suite(
                "GET",
                &format!("{base}/?Param2=value2&Param1=value1"),
                &[],
                ""
            ),
            "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"
        );
        assert_eq!(
            suite("POST", &format!("{base}/"), &[], ""),
            "5da7c1a2acd57cee7505fc6676e4e544621c30862966e37dddb68e92efbe5d6b"
        );
        assert_eq!(
            suite(
                "POST",
                &format!("{base}/"),
                &[("Content-Type", "application/x-www-form-urlencoded")],
                "Param1=value1"
            ),
            "ff11897932ad3f4e8b18135d722051e5ac45fc38421b1da7b9d196a0fe09473a"
        );
    }

    /// The worked examples in the S3 documentation.
    #[test]
    fn s3_examples() {
        let keys = SigV4 {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: String::new(),
            region: "us-east-1".into(),
            service: "s3".into(),
        };
        let run = |method: &str, path: &str, extra: &[(&str, &str)], body: &str| {
            let url = format!("https://examplebucket.s3.amazonaws.com{path}");
            let url = Url::parse(&url).unwrap();
            let added = sign(
                &keys,
                method,
                &url,
                &headers(extra),
                body.as_bytes(),
                "20130524T000000Z",
            )
            .unwrap();
            assert!(added.iter().any(|(n, _)| n == CONTENT_SHA256));
            signature(&added)
        };
        assert_eq!(
            run("GET", "/test.txt", &[("Range", "bytes=0-9")], ""),
            "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
        assert_eq!(
            run(
                "PUT",
                "/test$file.text",
                &[
                    ("Date", "Fri, 24 May 2013 00:00:00 GMT"),
                    ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
                ],
                "Welcome to Amazon S3."
            ),
            "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"
        );
        assert_eq!(
            run("GET", "/?lifecycle", &[], ""),
            "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"
        );
        assert_eq!(
            run("GET", "/?max-keys=2&prefix=J", &[], ""),
            "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"
        );
    }

    #[test]
    fn paths() {
        assert_eq!(canonical_path("/a%20b/c:d", false), "/a%2520b/c%3Ad");
        assert_eq!(canonical_path("//a//b/", false), "/a/b/");
        assert_eq!(canonical_path("/a%20b/c:d//e", true), "/a%20b/c%3Ad//e");
    }

    #[test]
    fn queries() {
        assert_eq!(
            canonical_query("b=2&a=%7e%2f&a=1&flag&x=a:b"),
            "a=1&a=~%2F&b=2&flag=&x=a%3Ab"
        );
        assert_eq!(canonical_query(""), "");
        let mut url = Url::parse("http://h/a+b?q=x+y&z=%2B").unwrap();
        plain_spaces(&mut url);
        assert_eq!(url.as_str(), "http://h/a+b?q=x%20y&z=%2B");
    }

    #[test]
    fn given_headers_win_and_values_are_tidied() {
        let keys = SigV4 {
            access_key: "AK".into(),
            secret_key: "sk".into(),
            session_token: "tok".into(),
            region: "r".into(),
            service: "s3".into(),
        };
        let url = Url::parse("http://h:8080/").unwrap();
        let given = headers(&[
            ("X-Amz-Date", "20200101T000000Z"),
            ("X-Amz-Content-Sha256", "UNSIGNED-PAYLOAD"),
            ("X-Amz-Security-Token", "mine"),
            ("User-Agent", "x"),
        ]);
        let added = sign(&keys, "GET", &url, &given, b"", "20300101T000000Z").unwrap();
        assert_eq!(added.len(), 1, "only Authorization");
        let auth = added[0].1.to_str().unwrap();
        assert!(auth.contains("Credential=AK/20200101/r/s3/aws4_request"));
        assert!(
            auth.contains(
                "SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token,"
            )
        );
        // Without them, the session token is sent and signed.
        let added = sign(&keys, "GET", &url, &headers(&[]), b"", "20300101T000000Z").unwrap();
        assert!(added.iter().any(|(n, v)| n == TOKEN && v == "tok"));
        assert_eq!(host_of(&url), "h:8080");
        assert_eq!(
            canonical_value(&HeaderValue::from_static("  a   b ")),
            "a b"
        );
    }

    #[test]
    fn a_key_that_cannot_be_a_header_is_an_error() {
        let keys = SigV4 {
            access_key: "A\nK".into(),
            secret_key: "sk".into(),
            session_token: String::new(),
            region: "r".into(),
            service: "s".into(),
        };
        let url = Url::parse("http://h/").unwrap();
        let err = sign(&keys, "GET", &url, &headers(&[]), b"", "20300101T000000Z").unwrap_err();
        assert!(!err.to_string().contains("sk"), "{err}");
    }
}
