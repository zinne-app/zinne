//! The headers a request sends that aren't in its own Headers table: the
//! inherited ones, the one its auth adds, the body's `Content-Type` and the
//! default `User-Agent`. They mirror what [`crate::prepare`] adds, so the
//! Headers tab can list them before anything is sent.

use std::time::Duration;

use crate::prepare::{GRPC_HEADERS, GRPC_TIMEOUT, grpc_timeout};
use crate::subscription::{PROTOCOL_HEADER, PROTOCOLS};
use zinne_core::inherit::{InheritLevel, InheritedHeader};
use zinne_core::model::{ApiKeyLocation, Auth, Body, KeyValue};
use zinne_http::{DEFAULT_USER_AGENT, sends_payload_hash};

/// Where an automatic header comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum AutoSource {
    Inherited(InheritLevel),
    Auth,
    Body,
    Default,
    /// Part of a WebSocket handshake.
    WebSocket,
    /// Every gRPC call has it.
    Grpc,
}

impl AutoSource {
    /// How the Headers tab names the source.
    pub fn label(&self) -> String {
        match self {
            AutoSource::Inherited(level) => format!("Inherited from {}", level.label()),
            AutoSource::Auth => "From Auth".into(),
            AutoSource::Body => "From Body".into(),
            AutoSource::Default => "Zinne default".into(),
            AutoSource::WebSocket => "WebSocket handshake".into(),
            AutoSource::Grpc => "gRPC".into(),
        }
    }
}

/// A header sent without being in the request's own table.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoHeader {
    pub name: String,
    /// As written, variables unresolved. Credentials never show: Basic auth
    /// and an OAuth 2.0 token are described, not encoded, and so are
    /// the values worked out while sending.
    pub value: String,
    pub source: AutoSource,
    /// A header of the request's own (or, for auth, body and default, an
    /// inherited one) takes its place, so it isn't sent.
    pub overridden: bool,
}

/// The header that offers a server the GraphQL protocols, unless the request
/// has its own.
pub fn subscription_header() -> AutoHeader {
    AutoHeader {
        name: PROTOCOL_HEADER.into(),
        value: PROTOCOLS.into(),
        source: AutoSource::WebSocket,
        overridden: false,
    }
}

/// The headers a WebSocket handshake sets. They replace the request's own.
pub fn websocket_headers() -> Vec<AutoHeader> {
    [
        ("Connection", "Upgrade"),
        ("Upgrade", "websocket"),
        ("Sec-WebSocket-Version", "13"),
        ("Sec-WebSocket-Key", "‹random›"),
    ]
    .map(|(name, value)| AutoHeader {
        name: name.into(),
        value: value.into(),
        source: AutoSource::WebSocket,
        overridden: false,
    })
    .to_vec()
}

/// The headers a gRPC call sets, next to the `rows` it has anyway and its own
/// `headers`: a `Content-Type` for something else makes way.
pub fn grpc_headers(
    headers: &[KeyValue],
    rows: &mut [AutoHeader],
    timeout: Option<Duration>,
) -> Vec<AutoHeader> {
    let is = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let content_type = GRPC_HEADERS[0];
    for row in rows {
        let other = is(&row.name, content_type.0) && !row.value.starts_with(content_type.1);
        row.overridden |= other || is(&row.name, "te");
    }
    let limit = timeout.map(|t| (GRPC_TIMEOUT, grpc_timeout(t)));
    GRPC_HEADERS
        .map(|(n, v)| (n, v.to_owned()))
        .into_iter()
        .chain(limit)
        .map(|(name, value)| AutoHeader {
            overridden: headers.iter().any(|h| {
                h.enabled
                    && is(&h.name, name)
                    && !is(name, "te")
                    && (!is(name, content_type.0) || h.value.starts_with(content_type.1))
            }),
            name: name.into(),
            value,
            source: AutoSource::Grpc,
        })
        .collect()
}

/// The automatic headers of a request with these own `headers`, the
/// `inherited` headers of its location, its `auth` (an inherited one already
/// resolved; `Auth::Inherit` adds nothing) and `body`, in the order
/// `prepare` adds them.
pub fn automatic_headers(
    headers: &[KeyValue],
    inherited: &[InheritedHeader],
    auth: &Auth,
    body: &Body,
) -> Vec<AutoHeader> {
    let has = |list: &[&str], name: &str| list.iter().any(|n| n.eq_ignore_ascii_case(name));
    let own: Vec<&str> = headers
        .iter()
        .filter(|h| h.enabled)
        .map(|h| h.name.as_str())
        .collect();
    let mut rows: Vec<AutoHeader> = inherited
        .iter()
        .map(|h| AutoHeader {
            name: h.header.name.clone(),
            value: h.header.value.clone(),
            source: AutoSource::Inherited(h.level.clone()),
            overridden: has(&own, &h.header.name),
        })
        .collect();
    // Every header the request has before auth, body and default are added.
    let mut sent: Vec<String> = rows
        .iter()
        .filter(|r| !r.overridden)
        .map(|r| r.name.clone())
        .chain(own.iter().map(|n| n.to_string()))
        .collect();
    let signs = !sent.iter().any(|n| n.eq_ignore_ascii_case("authorization"));
    let mut add = |name: &str, value: String, source: AutoSource| {
        let names: Vec<&str> = sent.iter().map(String::as_str).collect();
        let overridden = has(&names, name);
        if !overridden {
            sent.push(name.to_string());
        }
        rows.push(AutoHeader {
            name: name.to_string(),
            value,
            source,
            overridden,
        });
    };

    match auth {
        Auth::Inherit | Auth::None => {}
        Auth::Bearer { token } => add("Authorization", format!("Bearer {token}"), AutoSource::Auth),
        Auth::Basic { .. } => add(
            "Authorization",
            "Basic ‹username:password, Base64›".into(),
            AutoSource::Auth,
        ),
        Auth::ApiKey {
            key,
            value,
            location: ApiKeyLocation::Header,
        } => add(key, value.clone(), AutoSource::Auth),
        Auth::ApiKey { .. } => {}
        Auth::OAuth2(_) => add(
            "Authorization",
            "Bearer ‹OAuth 2.0 access token›".into(),
            AutoSource::Auth,
        ),
        Auth::Digest { .. } => add(
            "Authorization",
            "Digest ‹answer to the server's challenge›".into(),
            AutoSource::Auth,
        ),
        Auth::AwsSigV4(a) => {
            add(
                "Authorization",
                "AWS4-HMAC-SHA256 ‹signature›".into(),
                AutoSource::Auth,
            );
            // An explicit `Authorization` turns signing off altogether.
            if signs {
                add("X-Amz-Date", "‹time of sending›".into(), AutoSource::Auth);
                if !a.session_token.is_empty() {
                    add(
                        "X-Amz-Security-Token",
                        "‹session token›".into(),
                        AutoSource::Auth,
                    );
                }
                if sends_payload_hash(a.service.trim()) {
                    add(
                        "X-Amz-Content-Sha256",
                        "‹SHA-256 of the body›".into(),
                        AutoSource::Auth,
                    );
                }
            }
        }
    }
    let content_type = match body {
        Body::None => None,
        Body::Json(_) | Body::GraphQl(_) => Some("application/json".to_string()),
        Body::Xml(_) => Some("application/xml".to_string()),
        Body::Text(_) => Some("text/plain".to_string()),
        Body::FormUrlEncoded(_) => Some("application/x-www-form-urlencoded".to_string()),
        Body::File(path) => Some(
            mime_guess::from_path(path)
                .first_or_octet_stream()
                .essence_str()
                .to_string(),
        ),
        Body::Multipart(_) => Some("multipart/form-data; boundary=‹generated›".to_string()),
    };
    if let Some(ct) = content_type {
        add("Content-Type", ct, AutoSource::Body);
    }
    add(
        "User-Agent",
        DEFAULT_USER_AGENT.to_string(),
        AutoSource::Default,
    );
    rows
}
