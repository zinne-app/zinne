//! Manual redirect rules: which responses are followed and how the next
//! request differs from the current one.

use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, LOCATION};
use reqwest::{Method, Url};

/// At most this many redirects are followed; one more is `TooManyRedirects`.
pub(crate) const MAX_REDIRECTS: usize = 10;

const CONTENT_HEADERS: [&str; 4] = [
    "content-type",
    "content-length",
    "content-encoding",
    "transfer-encoding",
];

/// The request to send after a redirect.
#[derive(Debug, PartialEq)]
pub(crate) struct NextHop {
    pub url: Url,
    pub method: Method,
    /// The body and content headers were dropped (method switched to GET).
    pub drop_body: bool,
}

/// The next hop for a response, or `None` when it is not a followable
/// redirect: not 301/302/303/307/308, or no usable `Location`.
pub(crate) fn next_hop(
    status: u16,
    headers: &HeaderMap,
    current: &Url,
    method: &Method,
) -> Option<NextHop> {
    if !matches!(status, 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let location = headers.get(LOCATION)?.to_str().ok()?;
    let url = current.join(location).ok()?;
    let keeps_method = match status {
        301 | 302 => *method == Method::GET || *method == Method::HEAD,
        303 => false,
        _ => true,
    };
    Some(if keeps_method {
        NextHop {
            url,
            method: method.clone(),
            drop_body: false,
        }
    } else {
        NextHop {
            url,
            method: Method::GET,
            drop_body: true,
        }
    })
}

/// Remove headers that must not follow the request to `to`: content headers
/// when the body is dropped, and `Authorization` when the origin
/// (scheme, host, port) changes.
pub(crate) fn strip_headers(headers: &mut HeaderMap, drop_body: bool, from: &Url, to: &Url) {
    if drop_body {
        for name in CONTENT_HEADERS {
            headers.remove(HeaderName::from_static(name));
        }
    }
    if from.origin() != to.origin() {
        headers.remove(AUTHORIZATION);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    fn loc(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(LOCATION, HeaderValue::from_str(v).unwrap());
        h
    }

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn method_rules() {
        let cur = url("http://a/x");
        let case = |status, m: Method| {
            let n = next_hop(status, &loc("/y"), &cur, &m).unwrap();
            (n.method, n.drop_body)
        };
        assert_eq!(case(301, Method::GET), (Method::GET, false));
        assert_eq!(case(302, Method::HEAD), (Method::HEAD, false));
        assert_eq!(case(301, Method::POST), (Method::GET, true));
        assert_eq!(case(302, Method::PUT), (Method::GET, true));
        assert_eq!(case(303, Method::POST), (Method::GET, true));
        assert_eq!(case(303, Method::GET), (Method::GET, true));
        assert_eq!(case(307, Method::POST), (Method::POST, false));
        assert_eq!(case(308, Method::DELETE), (Method::DELETE, false));
    }

    #[test]
    fn not_followed_without_location_or_redirect_status() {
        let cur = url("http://a/x");
        assert_eq!(next_hop(302, &HeaderMap::new(), &cur, &Method::GET), None);
        assert_eq!(next_hop(304, &loc("/y"), &cur, &Method::GET), None);
        assert_eq!(next_hop(300, &loc("/y"), &cur, &Method::GET), None);
    }

    #[test]
    fn relative_location_resolves() {
        let cur = url("http://a:8080/dir/page?q=1");
        let next = |l| next_hop(302, &loc(l), &cur, &Method::GET).unwrap().url;
        assert_eq!(next("other"), url("http://a:8080/dir/other"));
        assert_eq!(next("/root"), url("http://a:8080/root"));
        assert_eq!(next("//b/z"), url("http://b/z"));
        assert_eq!(next("https://c/"), url("https://c/"));
    }

    fn sample_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in [
            ("Content-Type", "text/plain"),
            ("content-length", "3"),
            ("Content-Encoding", "gzip"),
            ("Transfer-Encoding", "chunked"),
            ("Authorization", "Bearer t"),
            ("X-Other", "1"),
        ] {
            h.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_static(v),
            );
        }
        h
    }

    fn names(h: &HeaderMap) -> Vec<&str> {
        let mut v: Vec<_> = h.keys().map(|k| k.as_str()).collect();
        v.sort();
        v
    }

    #[test]
    fn strips_content_headers_when_body_dropped() {
        let mut h = sample_headers();
        strip_headers(&mut h, true, &url("http://a/x"), &url("http://a/y"));
        assert_eq!(names(&h), ["authorization", "x-other"]);
    }

    #[test]
    fn strips_authorization_on_origin_change() {
        let same = [("http://a/x", "http://a:80/y")];
        let changed = [
            ("http://a/x", "http://b/y"),
            ("http://a:1/x", "http://a:2/y"),
            ("http://a/x", "https://a/y"),
        ];
        for (from, to) in same {
            let mut h = sample_headers();
            strip_headers(&mut h, false, &url(from), &url(to));
            assert!(h.contains_key(AUTHORIZATION), "{from} -> {to}");
            assert_eq!(h.len(), 6);
        }
        for (from, to) in changed {
            let mut h = sample_headers();
            strip_headers(&mut h, false, &url(from), &url(to));
            assert!(!h.contains_key(AUTHORIZATION), "{from} -> {to}");
            assert_eq!(h.len(), 5);
        }
    }
}
