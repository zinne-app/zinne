//! PKCE (RFC 7636) and the authorization request URL (RFC 6749 §4.1.1).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// 32 random bytes, base64url without padding (43 characters): a code
/// verifier or a `state`.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("the OS random number generator works");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The S256 code challenge for `verifier`: `BASE64URL(SHA256(verifier))`.
pub(crate) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// `auth_url` parsed, or the message for an unusable one.
pub(crate) fn parse_auth_url(auth_url: &str) -> Result<url::Url, String> {
    if auth_url.is_empty() {
        return Err("OAuth 2.0 auth URL is empty".to_string());
    }
    let invalid = || format!("OAuth 2.0 auth URL is invalid: {auth_url}");
    let url = url::Url::parse(auth_url).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err(invalid());
    }
    Ok(url)
}

/// The authorization URL: `auth_url` with its own query parameters kept and
/// the authorization request's appended. `Err` holds the message for an
/// unusable `auth_url`.
pub(crate) fn authorize_url(
    auth_url: &str,
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    state: &str,
    challenge: Option<&str>,
) -> Result<String, String> {
    let mut url = parse_auth_url(auth_url)?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", client_id);
        q.append_pair("redirect_uri", redirect_uri);
        if !scope.is_empty() {
            q.append_pair("scope", scope);
        }
        q.append_pair("state", state);
        if let Some(c) = challenge {
            q.append_pair("code_challenge", c);
            q.append_pair("code_challenge_method", "S256");
        }
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_rfc_7636_appendix_b() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn random_tokens_are_43_chars_and_differ() {
        let a = random_token();
        assert_eq!(a.len(), 43);
        assert!(
            a.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        );
        assert_ne!(a, random_token());
    }

    #[test]
    fn authorize_url_keeps_existing_query() {
        let url = authorize_url(
            "https://a/authorize?audience=x",
            "my id",
            "http://127.0.0.1:5000/callback",
            "read write",
            "st",
            Some("ch"),
        )
        .unwrap();
        assert!(
            url.starts_with("https://a/authorize?audience=x&response_type=code&client_id="),
            "{url}"
        );
        assert_eq!(
            url,
            "https://a/authorize?audience=x&response_type=code&client_id=my+id\
             &redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2Fcallback&scope=read+write\
             &state=st&code_challenge=ch&code_challenge_method=S256"
        );
    }

    #[test]
    fn authorize_url_without_scope_or_pkce() {
        let url = authorize_url("http://a/auth", "id", "http://[::1]:1/", "", "s", None).unwrap();
        assert_eq!(
            url,
            "http://a/auth?response_type=code&client_id=id\
             &redirect_uri=http%3A%2F%2F%5B%3A%3A1%5D%3A1%2F&state=s"
        );
    }

    #[test]
    fn authorize_url_errors() {
        let err = |u| authorize_url(u, "id", "r", "", "s", None).unwrap_err();
        assert_eq!(err(""), "OAuth 2.0 auth URL is empty");
        assert_eq!(
            err("a/authorize"),
            "OAuth 2.0 auth URL is invalid: a/authorize"
        );
        assert_eq!(err("ftp://a/x"), "OAuth 2.0 auth URL is invalid: ftp://a/x");
    }
}
