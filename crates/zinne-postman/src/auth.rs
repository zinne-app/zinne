//! Postman auth → [`Auth`] (R17).

use serde_json::Value;
use zinne_core::model::{ApiKeyLocation, Auth, AwsSigV4, ClientAuth, OAuth2, OAuth2Grant};
use zinne_core::vars::var_refs;

use crate::ReportKind;
use crate::collection::text_of;

/// Maps an `auth` object. `absent` is what a missing or `null` auth means at
/// this level: `Inherit` on requests and folders, `None` on the collection.
pub(crate) fn map_auth(
    auth: Option<&Value>,
    absent: Auth,
    note: &mut dyn FnMut(ReportKind, String),
) -> Auth {
    let Some(ty) = auth.and_then(|a| a.get("type")).and_then(Value::as_str) else {
        return absent;
    };
    let auth = auth.expect("a type implies an auth object");
    let param = |name: &str| param(auth, ty, name);
    let mut literal = |what: &str, value: &str| {
        if is_literal(value) {
            note(
                ReportKind::LiteralCredential,
                format!(
                    "the {what} is stored as written in a committed file; move it to a secret variable"
                ),
            );
        }
    };
    match ty {
        "noauth" => Auth::None,
        "bearer" => {
            let token = param("token");
            literal("bearer token", &token);
            Auth::Bearer { token }
        }
        "basic" => {
            let username = param("username");
            let password = param("password");
            literal("basic auth password", &password);
            Auth::Basic { username, password }
        }
        // The rest of Postman's Digest fields (realm, nonce, …) come from
        // the server's challenge.
        "digest" => {
            let username = param("username");
            let password = param("password");
            literal("digest auth password", &password);
            Auth::Digest { username, password }
        }
        "awsv4" => {
            let secret_key = param("secretKey");
            literal("AWS secret key", &secret_key);
            let session_token = param("sessionToken");
            literal("AWS session token", &session_token);
            // What Postman signs with when a field is left empty.
            let or = |value: String, default: &str| match value.trim() {
                "" => default.to_string(),
                _ => value,
            };
            if param("addAuthDataToQuery") == "true" {
                note(
                    ReportKind::UnsupportedAuth,
                    "the AWS signature is sent in headers, not in the URL".into(),
                );
            }
            Auth::AwsSigV4(AwsSigV4 {
                access_key: param("accessKey"),
                secret_key,
                session_token,
                region: or(param("region"), "us-east-1"),
                service: or(param("service"), "execute-api"),
            })
        }
        "apikey" => {
            let key = param("key");
            let value = param("value");
            literal("API key value", &value);
            let location = match param("in").as_str() {
                "query" => ApiKeyLocation::Query,
                _ => ApiKeyLocation::Header,
            };
            Auth::ApiKey {
                key,
                value,
                location,
            }
        }
        // Newer exports say `grant_type`, older ones `grantType`.
        "oauth2"
            if matches!(
                oauth2_grant(auth).as_str(),
                "client_credentials"
                    | "authorization_code"
                    | "authorization_code_with_pkce"
                    | "password_credentials"
            ) =>
        {
            let client_secret = param("clientSecret");
            literal("OAuth 2.0 client secret", &client_secret);
            let grant = match oauth2_grant(auth).as_str() {
                "client_credentials" => OAuth2Grant::ClientCredentials,
                "password_credentials" => {
                    let password = param("password");
                    literal("OAuth 2.0 password", &password);
                    OAuth2Grant::Password {
                        username: param("username"),
                        password,
                    }
                }
                // Plain authorization code is imported with PKCE on: providers
                // that ignore it lose nothing, and public clients need it.
                _ => {
                    let mut callback = param("redirect_uri");
                    if callback.is_empty() {
                        callback = param("callbackUrl");
                    }
                    let redirect_uri = if callback.is_empty() || is_loopback(&callback) {
                        callback
                    } else {
                        note(
                            ReportKind::UnsupportedAuth,
                            format!(
                                "oauth2 callback {callback} isn't a loopback address; using http://127.0.0.1:0/callback \u{2014} register a loopback redirect URI with the provider"
                            ),
                        );
                        String::new()
                    };
                    OAuth2Grant::AuthorizationCode {
                        auth_url: param("authUrl"),
                        redirect_uri,
                        pkce: true,
                    }
                }
            };
            // `client_authentication` (newer) or `clientAuth` (older); Postman
            // defaults to a Basic header.
            let mut place = param("client_authentication");
            if place.is_empty() {
                place = param("clientAuth");
            }
            Auth::OAuth2(OAuth2 {
                grant,
                token_url: param("accessTokenUrl"),
                client_id: param("clientId"),
                client_secret,
                scope: param("scope"),
                client_auth: match place.as_str() {
                    "body" => ClientAuth::Body,
                    _ => ClientAuth::Basic,
                },
            })
        }
        "oauth2" => {
            note(
                ReportKind::UnsupportedAuth,
                format!(
                    "oauth2 auth with the `{}` grant isn't supported; set to no auth",
                    oauth2_grant(auth)
                ),
            );
            Auth::None
        }
        other => {
            note(
                ReportKind::UnsupportedAuth,
                format!("{other} auth isn't supported; set to no auth"),
            );
            Auth::None
        }
    }
}

/// One parameter of `auth[ty]`: a v2.0 object (`{"token": "x"}`) or a v2.1
/// array (`[{"key": "token", "value": "x"}]`). Missing is `""`.
fn param(auth: &Value, ty: &str, name: &str) -> String {
    let found = match auth.get(ty) {
        Some(Value::Object(map)) => map.get(name),
        Some(Value::Array(list)) => list
            .iter()
            .find(|p| p.get("key").and_then(Value::as_str) == Some(name))
            .and_then(|p| p.get("value")),
        _ => None,
    };
    found.map(text_of).unwrap_or_default()
}

/// The OAuth 2.0 grant of a Postman `oauth2` auth. Postman's default when
/// none is given is the authorization code grant.
fn oauth2_grant(auth: &Value) -> String {
    let grant = param(auth, "oauth2", "grant_type");
    let grant = if grant.is_empty() {
        param(auth, "oauth2", "grantType")
    } else {
        grant
    };
    if grant.is_empty() {
        "authorization_code".to_string()
    } else {
        grant
    }
}

/// Non-empty text outside `{{var}}` references.
fn is_literal(value: &str) -> bool {
    let mut rest = value.to_string();
    for (range, _) in var_refs(value).into_iter().rev() {
        rest.replace_range(range, "");
    }
    !rest.trim().is_empty()
}

/// An `http` URL on 127.0.0.1, localhost or [::1] with an explicit port.
fn is_loopback(uri: &str) -> bool {
    let Ok(url) = url::Url::parse(uri.trim()) else {
        return false;
    };
    url.scheme() == "http"
        && url.port().is_some()
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}
