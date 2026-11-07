//! The token endpoint requests (RFC 6749 §4.3, §4.4 and §6).

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use url::form_urlencoded::Serializer;
use zinne_core::model::ClientAuth;
use zinne_http::{PreparedBody, PreparedRequest};

use super::{Resolved, ResolvedGrant};

/// The full-grant token request for `o`: `client_credentials` or `password`.
/// The authorization code is exchanged by its own request instead.
pub(crate) fn grant_request(
    o: &Resolved,
    timeout: Option<Duration>,
    skip_tls_verify: bool,
) -> PreparedRequest {
    let mut form = Serializer::new(String::new());
    match &o.grant {
        ResolvedGrant::ClientCredentials => {
            form.append_pair("grant_type", "client_credentials");
        }
        ResolvedGrant::Password { username, password } => {
            form.append_pair("grant_type", "password");
            form.append_pair("username", username);
            form.append_pair("password", password);
        }
        ResolvedGrant::AuthorizationCode { .. } => {
            unreachable!("an authorization code is exchanged by its own request")
        }
    }
    if !o.scope.is_empty() {
        form.append_pair("scope", &o.scope);
    }
    finish(o, form, timeout, skip_tls_verify)
}

/// The `refresh_token` request for `o` (RFC 6749 §6).
pub(crate) fn refresh_request(
    o: &Resolved,
    refresh_token: &str,
    timeout: Option<Duration>,
    skip_tls_verify: bool,
) -> PreparedRequest {
    let mut form = Serializer::new(String::new());
    form.append_pair("grant_type", "refresh_token");
    form.append_pair("refresh_token", refresh_token);
    if !o.scope.is_empty() {
        form.append_pair("scope", &o.scope);
    }
    finish(o, form, timeout, skip_tls_verify)
}

/// Adds client authentication to `form` and builds the POST. A public client
/// (empty secret) sends its ID as `client_id` whatever `client_auth` says:
/// it has no secret to put in a Basic header.
fn finish(
    o: &Resolved,
    mut form: Serializer<'_, String>,
    timeout: Option<Duration>,
    skip_tls_verify: bool,
) -> PreparedRequest {
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    match o.client_auth {
        ClientAuth::Basic if !o.client_secret.is_empty() => {
            let creds = format!("{}:{}", o.client_id, o.client_secret);
            headers.push((
                "Authorization".to_string(),
                format!("Basic {}", STANDARD.encode(creds)),
            ));
        }
        ClientAuth::Basic | ClientAuth::Body => {
            form.append_pair("client_id", &o.client_id);
            if !o.client_secret.is_empty() {
                form.append_pair("client_secret", &o.client_secret);
            }
        }
    }
    PreparedRequest {
        method: "POST".to_string(),
        url: o.token_url.clone(),
        headers,
        body: PreparedBody::Bytes(form.finish().into_bytes()),
        timeout,
        follow_redirects: true,
        skip_tls_verify,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(client_auth: ClientAuth, scope: &str) -> Resolved {
        Resolved {
            token_url: "http://h/token".into(),
            client_id: "id".into(),
            client_secret: "s&1".into(),
            scope: scope.into(),
            client_auth,
            grant: ResolvedGrant::ClientCredentials,
        }
    }

    fn body(r: &PreparedRequest) -> String {
        match &r.body {
            PreparedBody::Bytes(b) => String::from_utf8(b.clone()).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    fn authorization(r: &PreparedRequest) -> Option<&str> {
        r.headers
            .iter()
            .find(|(n, _)| n == "Authorization")
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn basic_client_auth_uses_the_header() {
        let r = grant_request(&resolved(ClientAuth::Basic, ""), None, false);
        assert_eq!(r.method, "POST");
        assert_eq!(body(&r), "grant_type=client_credentials");
        assert_eq!(
            authorization(&r),
            Some(format!("Basic {}", STANDARD.encode("id:s&1")).as_str())
        );
    }

    #[test]
    fn body_client_auth_uses_form_fields() {
        let r = grant_request(&resolved(ClientAuth::Body, "read write"), None, true);
        assert_eq!(
            body(&r),
            "grant_type=client_credentials&scope=read+write&client_id=id&client_secret=s%261"
        );
        assert_eq!(authorization(&r), None);
        assert!(r.skip_tls_verify);
    }

    #[test]
    fn password_body() {
        let mut o = resolved(ClientAuth::Basic, "read");
        o.grant = ResolvedGrant::Password {
            username: "alice".into(),
            password: "p&1".into(),
        };
        let r = grant_request(&o, None, false);
        assert_eq!(
            body(&r),
            "grant_type=password&username=alice&password=p%261&scope=read"
        );
        assert_eq!(
            authorization(&r),
            Some(format!("Basic {}", STANDARD.encode("id:s&1")).as_str())
        );
    }

    #[test]
    fn refresh_body() {
        let r = refresh_request(&resolved(ClientAuth::Basic, ""), "ref-1", None, false);
        assert_eq!(body(&r), "grant_type=refresh_token&refresh_token=ref-1");
        assert!(authorization(&r).is_some_and(|v| v.starts_with("Basic ")));
        let r = refresh_request(&resolved(ClientAuth::Basic, "read"), "ref-1", None, false);
        assert_eq!(
            body(&r),
            "grant_type=refresh_token&refresh_token=ref-1&scope=read"
        );
    }

    #[test]
    fn public_client_sends_client_id_in_body() {
        let mut o = resolved(ClientAuth::Basic, "");
        o.client_secret.clear();
        let r = grant_request(&o, None, false);
        assert_eq!(authorization(&r), None);
        assert!(body(&r).ends_with("client_id=id"), "{}", body(&r));
    }
}
