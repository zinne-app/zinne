use url::form_urlencoded;
use zinne_core::model::{ApiKeyLocation, Auth, Body, KeyValue, Method, PartValue, Request};

use crate::CurlNotice;
use crate::parse::SESSION_TOKEN;

/// Single-quotes a value for a POSIX shell.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn has_header(headers: &[KeyValue], name: &str) -> bool {
    headers
        .iter()
        .any(|h| h.enabled && h.name.eq_ignore_ascii_case(name))
}

fn header_arg(name: &str, value: &str) -> String {
    // curl sends an empty header only as `Name;`.
    if value.is_empty() {
        format!("-H {}", quote(&format!("{name};")))
    } else {
        format!("-H {}", quote(&format!("{name}: {value}")))
    }
}

fn full_url(req: &Request) -> String {
    let mut pairs: Vec<(&str, &str)> = req
        .params
        .iter()
        .filter(|p| p.enabled)
        .map(|p| (p.name.as_str(), p.value.as_str()))
        .collect();
    if let Auth::ApiKey {
        key,
        value,
        location: ApiKeyLocation::Query,
    } = &req.auth
    {
        pairs.push((key, value));
    }
    if pairs.is_empty() {
        return req.url.clone();
    }
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    let sep = if req.url.contains('?') { '&' } else { '?' };
    format!("{}{sep}{}", req.url, ser.finish())
}

/// curl encodes only the content of `--data-urlencode name=content`, so the name is encoded here.
fn encode_name(name: &str) -> String {
    form_urlencoded::byte_serialize(name.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn seconds(ms: u64) -> String {
    if ms.is_multiple_of(1000) {
        (ms / 1000).to_string()
    } else {
        (ms as f64 / 1000.0).to_string()
    }
}

/// Renders the request as a multi-line cURL command that `parse_curl` reads back.
pub fn to_curl(req: &Request) -> String {
    let url = full_url(req);
    let websocket = req.method == Method::WebSocket;
    let url = match url.strip_prefix("http") {
        Some(rest) if websocket => format!("ws{rest}"),
        _ => url,
    };
    let mut args = vec![quote(&url)];
    if url.contains(['[', ']', '{', '}']) {
        // Without -g, curl treats these as URL globs and fails.
        args.push("-g".into());
    }

    // Only a body that emits data flags makes curl switch to POST.
    let has_body = match &req.body {
        _ if websocket => false,
        Body::None => false,
        Body::FormUrlEncoded(fields) => fields.iter().any(|f| f.enabled),
        Body::Multipart(parts) => parts.iter().any(|p| p.enabled),
        _ => true,
    };
    match (&req.method, has_body) {
        (Method::Head, _) => args.push("-I".into()),
        (Method::Get | Method::WebSocket, false) | (Method::Post, true) => {}
        (m, _) => args.push(format!("-X {}", quote(m.as_str()))),
    }

    if req.settings.skip_tls_verify == Some(true) {
        args.push("-k".into());
    }
    if req.settings.follow_redirects == Some(true) {
        args.push("-L".into());
    }
    if let Some(ms) = req.settings.timeout_ms {
        args.push(format!("--max-time {}", seconds(ms)));
    }

    for h in req.headers.iter().filter(|h| h.enabled) {
        args.push(header_arg(&h.name, &h.value));
    }
    match &req.auth {
        Auth::Bearer { token } => {
            args.push(header_arg("Authorization", &format!("Bearer {token}")))
        }
        Auth::Basic { username, password } => {
            args.push(format!("-u {}", quote(&format!("{username}:{password}"))))
        }
        Auth::ApiKey {
            key,
            value,
            location: ApiKeyLocation::Header,
        } => args.push(header_arg(key, value)),
        Auth::Digest { username, password } => {
            args.push("--digest".into());
            args.push(format!("-u {}", quote(&format!("{username}:{password}"))));
        }
        Auth::AwsSigV4(a) => {
            args.push(format!(
                "--aws-sigv4 {}",
                quote(&format!("aws:amz:{}:{}", a.region, a.service))
            ));
            args.push(format!(
                "-u {}",
                quote(&format!("{}:{}", a.access_key, a.secret_key))
            ));
            if !a.session_token.is_empty() && !has_header(&req.headers, SESSION_TOKEN) {
                args.push(header_arg(SESSION_TOKEN, &a.session_token));
            }
        }
        _ => {}
    }

    let body = if websocket { &Body::None } else { &req.body };
    let implied_type = match body {
        Body::Json(_) | Body::GraphQl(_) => Some("application/json"),
        Body::Text(_) => Some("text/plain"),
        Body::Xml(_) => Some("application/xml"),
        _ => None,
    };
    if let Some(ct) = implied_type
        && !has_header(&req.headers, "content-type")
    {
        args.push(header_arg("Content-Type", ct));
    }
    match body {
        Body::None => {}
        Body::Json(s) | Body::Text(s) | Body::Xml(s) => {
            args.push(format!("--data-raw {}", quote(s)))
        }
        Body::GraphQl(g) => args.push(format!("--data-raw {}", quote(&g.payload()))),
        Body::FormUrlEncoded(fields) => {
            for f in fields.iter().filter(|f| f.enabled) {
                args.push(format!(
                    "--data-urlencode {}",
                    quote(&format!("{}={}", encode_name(&f.name), f.value))
                ));
            }
        }
        Body::Multipart(parts) => {
            for p in parts.iter().filter(|p| p.enabled) {
                args.push(match &p.value {
                    PartValue::File(path) => format!(
                        "-F {}",
                        quote(&format!("{}=@{}", p.name, path.to_string_lossy()))
                    ),
                    PartValue::Text(t) if t.starts_with(['@', '<']) || t.contains(';') => {
                        format!("--form-string {}", quote(&format!("{}={t}", p.name)))
                    }
                    PartValue::Text(t) => format!("-F {}", quote(&format!("{}={t}", p.name))),
                });
            }
        }
        Body::File(path) => args.push(format!(
            "--data-binary {}",
            quote(&format!("@{}", path.to_string_lossy()))
        )),
    }

    let mut out = String::from("curl");
    for a in args {
        out.push_str(" \\\n  ");
        out.push_str(&a);
    }
    out
}

/// Replaces a leading `base_url` with `{{baseUrl}}` (trailing `/` of the base is ignored).
pub fn substitute_base_url(req: &mut Request, base_url: &str) -> Option<CurlNotice> {
    let base = base_url.trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let rest = req.url.strip_prefix(base)?;
    if !(rest.is_empty() || rest.starts_with(['/', '?'])) {
        return None;
    }
    req.url = format!("{{{{baseUrl}}}}{rest}");
    Some(CurlNotice::ReplacedBaseUrl {
        from: base.to_string(),
    })
}

/// One line for the UI, e.g. "Ignored --http2, --foo. Replaced … with {{baseUrl}}."
pub fn notice_summary(notices: &[CurlNotice]) -> Option<String> {
    let ignored: Vec<&str> = notices
        .iter()
        .filter_map(|n| match n {
            CurlNotice::IgnoredFlag(f) => Some(f.as_str()),
            _ => None,
        })
        .collect();
    let mut sentences = Vec::new();
    if !ignored.is_empty() {
        sentences.push(format!("Ignored {}.", ignored.join(", ")));
    }
    for n in notices {
        if !matches!(n, CurlNotice::IgnoredFlag(_)) {
            sentences.push(format!("{n}."));
        }
    }
    if sentences.is_empty() {
        None
    } else {
        Some(sentences.join(" "))
    }
}
