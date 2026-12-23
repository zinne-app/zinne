//! HTTP Digest auth (RFC 7616, and RFC 2069 servers that send no `qop`):
//! reading the server's challenge and computing the answer to it.

use md5::Md5;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};
use sha2::{Digest as _, Sha256, Sha512_256};

/// What an RFC 8187 `ext-value` leaves as it is.
const EXT_VALUE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hash {
    Md5,
    Sha256,
    Sha512_256,
}

impl Hash {
    fn hex(self, data: &[u8]) -> String {
        match self {
            Hash::Md5 => hex(&Md5::digest(data)),
            Hash::Sha256 => hex(&Sha256::digest(data)),
            Hash::Sha512_256 => hex(&Sha512_256::digest(data)),
        }
    }
}

/// Lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Which `qop` the answer uses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Qop {
    /// The challenge offers none (RFC 2069).
    Legacy,
    Auth,
    /// The body is covered too.
    AuthInt,
}

/// A `Digest` challenge this client can answer. Quoted values are kept as
/// received (escapes included): they go back, and into the hash, unchanged.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Challenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    /// As the server wrote it, to be echoed; `None` when it named none.
    algorithm: Option<String>,
    hash: Hash,
    session: bool,
    qop: Qop,
    /// The last answer was right but for an expired nonce.
    pub stale: bool,
    userhash: bool,
    utf8: bool,
}

/// The first `Digest` challenge in `headers` that can be answered (servers
/// list them in order of preference).
pub(crate) fn challenge(headers: &HeaderMap) -> Option<Challenge> {
    headers
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .flat_map(|v| split_challenges(&String::from_utf8_lossy(v.as_bytes())))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("digest"))
        .find_map(|(_, params)| read_challenge(&params))
}

type Params = Vec<(String, String)>;

/// The challenges of one `WWW-Authenticate` value: each scheme with its
/// parameters. One value may hold several, comma-separated like the
/// parameters themselves.
fn split_challenges(value: &str) -> Vec<(String, Params)> {
    let mut out: Vec<(String, Params)> = Vec::new();
    let mut rest = value;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        let end = rest.find([' ', '\t', ',', '=', '"']).unwrap_or(rest.len());
        let (token, after) = rest.split_at(end);
        if token.is_empty() {
            // Malformed: step over the character that isn't a token.
            let mut chars = rest.chars();
            if chars.next().is_none() {
                return out;
            }
            rest = chars.as_str();
            continue;
        }
        let Some(value) = after.trim_start().strip_prefix('=') else {
            out.push((token.to_string(), Vec::new()));
            rest = after;
            continue;
        };
        let value = value.trim_start();
        let (value, after) = match value.strip_prefix('"') {
            Some(quoted) => {
                let end = quoted_end(quoted);
                (&quoted[..end], quoted.get(end + 1..).unwrap_or(""))
            }
            None => value.split_at(value.find([' ', '\t', ',']).unwrap_or(value.len())),
        };
        if let Some((_, params)) = out.last_mut() {
            params.push((token.to_ascii_lowercase(), value.to_string()));
        }
        rest = after;
    }
}

/// Where the closing quote of `quoted` is; its length when there is none.
fn quoted_end(quoted: &str) -> usize {
    let mut escaped = false;
    for (i, c) in quoted.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return i,
            _ => {}
        }
    }
    quoted.len()
}

fn read_challenge(params: &[(String, String)]) -> Option<Challenge> {
    let get = |name: &str| params.iter().find(|(n, _)| n == name).map(|(_, v)| v);
    let is_true = |name: &str| get(name).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let algorithm = get("algorithm").cloned();
    let name = algorithm.as_deref().unwrap_or("MD5").to_ascii_uppercase();
    let (name, session) = match name.strip_suffix("-SESS") {
        Some(base) => (base, true),
        None => (name.as_str(), false),
    };
    let hash = match name {
        "MD5" => Hash::Md5,
        "SHA-256" => Hash::Sha256,
        "SHA-512-256" => Hash::Sha512_256,
        _ => return None,
    };
    let qop = match get("qop") {
        None => Qop::Legacy,
        Some(offered) => {
            let offers = |q: &str| offered.split(',').any(|o| o.trim().eq_ignore_ascii_case(q));
            if offers("auth") {
                Qop::Auth
            } else if offers("auth-int") {
                Qop::AuthInt
            } else {
                return None;
            }
        }
    };
    Some(Challenge {
        realm: get("realm").cloned().unwrap_or_default(),
        nonce: get("nonce")?.clone(),
        opaque: get("opaque").cloned(),
        algorithm,
        hash,
        session,
        qop,
        stale: is_true("stale"),
        userhash: is_true("userhash"),
        utf8: get("charset").is_some_and(|v| v.eq_ignore_ascii_case("utf-8")),
    })
}

/// The request an answer is for. `uri` is its path and query, as sent.
pub(crate) struct Target<'a> {
    pub method: &'a str,
    pub uri: &'a str,
    pub body: &'a [u8],
}

impl Challenge {
    /// The `Authorization` value that answers this challenge, for the first
    /// use of its nonce.
    pub(crate) fn answer(
        &self,
        username: &str,
        password: &str,
        target: &Target<'_>,
        cnonce: &str,
    ) -> String {
        const NC: &str = "00000001";
        let h = |text: String| self.hash.hex(text.as_bytes());
        let (realm, nonce) = (&self.realm, &self.nonce);
        let mut ha1 = h(format!("{username}:{realm}:{password}"));
        if self.session {
            ha1 = h(format!("{ha1}:{nonce}:{cnonce}"));
        }
        let mut a2 = format!("{}:{}", target.method, target.uri);
        if self.qop == Qop::AuthInt {
            a2 = format!("{a2}:{}", self.hash.hex(target.body));
        }
        let ha2 = h(a2);
        let qop = match self.qop {
            Qop::Legacy => None,
            Qop::Auth => Some("auth"),
            Qop::AuthInt => Some("auth-int"),
        };
        let response = match qop {
            Some(qop) => h(format!("{ha1}:{nonce}:{NC}:{cnonce}:{qop}:{ha2}")),
            None => h(format!("{ha1}:{nonce}:{ha2}")),
        };

        let quoted = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let mut out = String::from("Digest ");
        if self.userhash {
            out.push_str(&format!(
                "username=\"{}\"",
                h(format!("{username}:{realm}"))
            ));
        } else if self.utf8 && !username.is_ascii() {
            out.push_str(&format!(
                "username*=UTF-8''{}",
                utf8_percent_encode(username, EXT_VALUE)
            ));
        } else {
            out.push_str(&format!("username=\"{}\"", quoted(username)));
        }
        out.push_str(&format!(
            ", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{}\"",
            target.uri
        ));
        if let Some(algorithm) = &self.algorithm {
            out.push_str(&format!(", algorithm={algorithm}"));
        }
        out.push_str(&format!(", response=\"{response}\""));
        if let Some(opaque) = &self.opaque {
            out.push_str(&format!(", opaque=\"{opaque}\""));
        }
        match qop {
            Some(qop) => {
                out.push_str(&format!(", qop={qop}, nc={NC}, cnonce=\"{cnonce}\""));
            }
            None if self.session => out.push_str(&format!(", cnonce=\"{cnonce}\"")),
            None => {}
        }
        if self.userhash {
            out.push_str(", userhash=true");
        }
        out
    }
}

/// A fresh client nonce.
pub(crate) fn new_cnonce() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(hex(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append(WWW_AUTHENTICATE, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    fn get(uri: &str) -> Target<'_> {
        Target {
            method: "GET",
            uri,
            body: b"",
        }
    }

    /// The value of `name` in an answer.
    fn field(answer: &str, name: &str) -> Option<String> {
        let (_, params) = split_challenges(answer).remove(0);
        params.into_iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// RFC 7616 §3.9.1, both algorithms, offered as two header lines.
    #[test]
    fn rfc_7616_example() {
        let line = |algorithm: &str| {
            format!(
                "Digest realm=\"http-auth@example.org\", qop=\"auth, auth-int\", \
                 algorithm={algorithm}, \
                 nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", \
                 opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\""
            )
        };
        let (sha, md5) = (line("SHA-256"), line("MD5"));
        for (lines, response) in [
            (
                [sha.as_str(), md5.as_str()],
                "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1",
            ),
            ([&md5, &sha], "8ca523f5e9506fed4657c9700eebdbec"),
        ] {
            let c = challenge(&headers(&lines)).unwrap();
            let answer = c.answer(
                "Mufasa",
                "Circle of Life",
                &get("/dir/index.html"),
                "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
            );
            assert_eq!(field(&answer, "response").as_deref(), Some(response));
            assert_eq!(field(&answer, "qop").as_deref(), Some("auth"));
            assert_eq!(
                field(&answer, "opaque").as_deref(),
                Some("FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS")
            );
        }
    }

    /// RFC 2617 §3.5: no `algorithm`, so none is echoed.
    #[test]
    fn rfc_2617_example() {
        let c = challenge(&headers(&[
            "Digest realm=\"testrealm@host.com\", qop=\"auth,auth-int\", \
             nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", \
             opaque=\"5ccc069c403ebaf9f0171e9517f40e41\"",
        ]))
        .unwrap();
        let answer = c.answer(
            "Mufasa",
            "Circle Of Life",
            &get("/dir/index.html"),
            "0a4f113b",
        );
        assert_eq!(
            answer,
            "Digest username=\"Mufasa\", realm=\"testrealm@host.com\", \
             nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\", uri=\"/dir/index.html\", \
             response=\"6629fae49393a05397450978507c4ef1\", \
             opaque=\"5ccc069c403ebaf9f0171e9517f40e41\", \
             qop=auth, nc=00000001, cnonce=\"0a4f113b\""
        );
    }

    /// RFC 2069 (as corrected by its erratum): no `qop`.
    #[test]
    fn without_qop() {
        let c = challenge(&headers(&["Digest realm=\"testrealm@host.com\", \
             nonce=\"dcd98b7102dd2f0e8b11d0f600bfb0c093\""]))
        .unwrap();
        let answer = c.answer("Mufasa", "CircleOfLife", &get("/dir/index.html"), "x");
        assert_eq!(
            field(&answer, "response").as_deref(),
            Some("1949323746fe6a43ef61f9606e7febea")
        );
        assert_eq!(field(&answer, "nc"), None);
        assert_eq!(field(&answer, "cnonce"), None);
    }

    /// These have no published example, so the expected hash is built here
    /// from the RFC's formulas.
    #[test]
    fn session_and_body_variants_follow_the_formulas() {
        let h = |s: &str| Hash::Sha256.hex(s.as_bytes());
        let c = challenge(&headers(&[
            "Digest realm=\"r\", nonce=\"n\", qop=\"auth-int\", algorithm=SHA-256-sess",
        ]))
        .unwrap();
        let answer = c.answer(
            "u",
            "p",
            &Target {
                method: "POST",
                uri: "/x?a=1",
                body: b"hello",
            },
            "c",
        );
        let ha1 = h(&format!("{}:n:c", h("u:r:p")));
        let ha2 = h(&format!("POST:/x?a=1:{}", h("hello")));
        assert_eq!(
            field(&answer, "response"),
            Some(h(&format!("{ha1}:n:00000001:c:auth-int:{ha2}")))
        );
        assert_eq!(field(&answer, "algorithm").as_deref(), Some("SHA-256-sess"));
    }

    #[test]
    fn user_names() {
        let c = |extra: &str| {
            challenge(&headers(&[&format!(
                "Digest realm=\"r\", nonce=\"n\", qop=\"auth\"{extra}"
            )]))
            .unwrap()
        };
        let answer = |extra: &str, user: &str| c(extra).answer(user, "p", &get("/"), "c");
        assert!(answer("", "a\"b\\c").starts_with("Digest username=\"a\\\"b\\\\c\", "));
        assert!(answer("", "Jäsøn").starts_with("Digest username=\"Jäsøn\", "));
        assert!(
            answer(", charset=UTF-8", "Jäsøn Doe")
                .starts_with("Digest username*=UTF-8''J%C3%A4s%C3%B8n%20Doe, ")
        );
        let hashed = answer(", userhash=true", "u");
        assert_eq!(field(&hashed, "username"), Some(Hash::Md5.hex(b"u:r")));
        assert_eq!(field(&hashed, "userhash").as_deref(), Some("true"));
    }

    #[test]
    fn finds_the_challenge_among_others() {
        // One line, several schemes, a comma and an escaped quote in a value.
        let c = challenge(&headers(&[
            "Negotiate abc==, Basic realm=\"a, Digest b\"",
            "Bearer error=\"x\", digest REALM = \"q\\\"r, s\" ,nonce=n1, stale=TRUE,qop=auth",
        ]))
        .unwrap();
        assert_eq!(c.realm, "q\\\"r, s");
        assert_eq!(c.nonce, "n1");
        assert!(c.stale);
        assert_eq!(c.qop, Qop::Auth);
    }

    #[test]
    fn skips_what_it_cannot_answer() {
        for none in [
            "Basic realm=\"r\"",
            "Digest realm=\"r\"",
            "Digest nonce=\"n\", algorithm=SHA3-512",
            "Digest nonce=\"n\", qop=\"other\"",
            "Digest nonce=\"unterminated",
            "=,\"é",
            "",
        ] {
            let mut h = HeaderMap::new();
            h.append(
                WWW_AUTHENTICATE,
                HeaderValue::from_bytes(none.as_bytes()).unwrap(),
            );
            let found = challenge(&h);
            if none.contains("unterminated") {
                assert_eq!(found.unwrap().nonce, "unterminated");
            } else {
                assert_eq!(found, None, "{none}");
            }
        }
        // An unknown algorithm first doesn't hide a known one after it.
        let c = challenge(&headers(&[
            "Digest nonce=\"a\", algorithm=SHA3-512, Digest nonce=\"b\", algorithm=md5",
        ]))
        .unwrap();
        assert_eq!((c.nonce.as_str(), c.hash), ("b", Hash::Md5));
    }
}
