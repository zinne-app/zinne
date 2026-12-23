use std::collections::HashMap;
use std::error::Error as StdError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Response, Url, multipart};
use reqwest_cookie_store::CookieStoreMutex;
use tokio_util::sync::CancellationToken;

use crate::sse::{self, Live, LiveEvent};
use crate::{
    CookieInfo, HttpError, HttpResponse, HttpSettings, PreparedBody, PreparedPart,
    PreparedPartKind, PreparedRequest, RedirectHop, SigV4,
};
use crate::{digest, redirect, sigv4, tls, ws};

/// Auth worked out while sending, because it depends on the final request or
/// on the server's answer. No `Debug`: it holds secrets.
#[derive(Clone, PartialEq)]
pub enum SendAuth {
    /// Sent once without credentials, then again with the answer to the
    /// server's `Digest` challenge.
    Digest {
        username: String,
        password: String,
    },
    AwsSigV4(SigV4),
}

/// A response, and what [`SendAuth`] added to get it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sent {
    pub response: HttpResponse,
    /// `None` without a [`SendAuth`], or with an explicit `Authorization`
    /// header, which takes its place.
    pub auth: Option<AuthSent>,
}

/// The first request (before any redirect) as its auth left it.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthSent {
    pub url: String,
    /// The headers added; none when the server didn't ask for Digest.
    pub headers: Vec<(String, String)>,
}

/// One engine per open collection. Owns the cookie jar shared by all its clients.
pub struct HttpEngine {
    settings: HttpSettings,
    cookies: Arc<CookieStoreMutex>,
    /// Lazily built clients, keyed by `skip_tls_verify` and what they are for.
    clients: Mutex<HashMap<(bool, ClientKind), Client>>,
}

/// What a client is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ClientKind {
    /// HTTP/1.1, WebSockets included, which need it.
    Http,
    /// HTTP/2; `plain` is without TLS.
    Grpc { plain: bool },
}

impl HttpEngine {
    pub fn new(settings: HttpSettings) -> Result<HttpEngine, HttpError> {
        let engine = HttpEngine {
            settings,
            cookies: Arc::new(CookieStoreMutex::default()),
            clients: Mutex::new(HashMap::new()),
        };
        // Build the verifying client eagerly so bad settings surface at construction.
        engine.client(false, ClientKind::Http)?;
        Ok(engine)
    }

    pub(crate) fn client(
        &self,
        skip_tls_verify: bool,
        kind: ClientKind,
    ) -> Result<Client, HttpError> {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = clients.get(&(skip_tls_verify, kind)) {
            return Ok(c.clone());
        }
        let client = self.build_client(skip_tls_verify, kind)?;
        clients.insert((skip_tls_verify, kind), client.clone());
        Ok(client)
    }

    fn build_client(&self, skip_tls_verify: bool, kind: ClientKind) -> Result<Client, HttpError> {
        // Redirects are followed by hand in `exchange` so every hop is recorded.
        let builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            // A request's own `User-Agent` header replaces this.
            .user_agent(crate::DEFAULT_USER_AGENT);
        let builder = match kind {
            ClientKind::Http => builder.cookie_provider(self.cookies.clone()).http1_only(),
            // gRPC compresses its messages itself.
            ClientKind::Grpc { .. } => builder
                .http2_prior_knowledge()
                .http2_adaptive_window(true)
                .no_gzip()
                .no_deflate(),
        };
        let builder = tls::apply_tls(builder, &self.settings, skip_tls_verify)?;
        let builder = match kind {
            ClientKind::Grpc { plain: true } => builder.no_proxy(),
            _ => tls::apply_proxy(builder, &self.settings.proxy)?,
        };
        builder.build().map_err(|e| map_error(&e))
    }

    /// Every cookie currently in the jar.
    pub fn cookies(&self) -> Vec<CookieInfo> {
        let store = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        store
            .iter_any()
            .map(|c| CookieInfo {
                name: c.name().to_owned(),
                value: c.value().to_owned(),
                domain: c
                    .domain
                    .as_cow()
                    .map(|d| d.into_owned())
                    .unwrap_or_default(),
                path: String::from(&c.path),
            })
            .collect()
    }

    /// Remove every cookie from the jar.
    pub fn clear_cookies(&self) {
        self.cookies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// How long `req` may take: its own limit, or the settings'.
    pub fn timeout(&self, req: &PreparedRequest) -> std::time::Duration {
        req.timeout.unwrap_or(self.settings.default_timeout)
    }

    pub async fn send(
        &self,
        req: PreparedRequest,
        cancel: CancellationToken,
    ) -> Result<HttpResponse, HttpError> {
        let sent = self.send_with_auth(req, None, cancel).await?;
        Ok(sent.response)
    }

    /// As [`HttpEngine::send`], with `auth` applied to the request and to
    /// each redirect that stays on its origin. A redirect to another origin
    /// goes without, so the credentials can't be used there.
    pub async fn send_with_auth(
        &self,
        req: PreparedRequest,
        auth: Option<SendAuth>,
        cancel: CancellationToken,
    ) -> Result<Sent, HttpError> {
        self.send_live(req, auth, cancel, None).await
    }

    /// As [`HttpEngine::send_with_auth`], telling `live` of the events of an
    /// event stream as they arrive. The timeout then covers only the wait
    /// for the stream to open, and the body is what arrived until its end,
    /// up to [`crate::MAX_STREAM_BODY`].
    pub async fn send_live(
        &self,
        req: PreparedRequest,
        auth: Option<SendAuth>,
        cancel: CancellationToken,
        live: Option<&Live>,
    ) -> Result<Sent, HttpError> {
        let client = self.client(req.skip_tls_verify, ClientKind::Http)?;
        let timeout = self.timeout(&req);
        let start = Instant::now();
        tokio::select! {
            _ = cancel.cancelled() => Err(HttpError::Cancelled),
            r = exchange(&client, req, auth, start, timeout, live) => r,
        }
    }
}

/// The request body in a form that can be re-sent on 307/308 hops.
enum SendBody {
    None,
    Bytes(bytes::Bytes),
    Multipart(Vec<PreparedPart>),
}

/// Send the request and follow redirects (when enabled), then read the final
/// body. The timeout covers this whole chain, but not reading a stream that
/// `live` follows.
async fn exchange(
    client: &Client,
    req: PreparedRequest,
    auth: Option<SendAuth>,
    start: Instant,
    timeout: Duration,
    live: Option<&Live>,
) -> Result<Sent, HttpError> {
    let read = async {
        let answer = respond(client, req, auth, None).await?;
        let auth = answer.auth;
        match live {
            Some(live) if sse::is_event_stream(&answer.response) => {
                let response = response_head(&answer.response, answer.redirects, start);
                Ok((response, auth, Some((answer.response, live))))
            }
            _ => {
                let response = read_response(answer.response, answer.redirects, start).await?;
                Ok((response, auth, None))
            }
        }
    };
    let (mut response, auth, stream) = tokio::time::timeout(timeout, read)
        .await
        .unwrap_or(Err(HttpError::Timeout))?;
    if let Some((body, live)) = stream {
        let opened = LiveEvent::Opened(Box::new(response.clone()));
        let _ = live.events.send(opened).await;
        response.body = sse::read_stream(body, live).await?.into();
        response.elapsed = start.elapsed();
    }
    Ok(Sent { response, auth })
}

/// The last response of a request, its body not read yet.
pub(crate) struct Answer {
    pub response: Response,
    pub redirects: Vec<RedirectHop>,
    pub auth: Option<AuthSent>,
}

/// Send the request and follow redirects, up to the last response's headers.
/// With `websocket`, those headers replace the request's own of the same
/// names and `ws`/`wss` URLs are asked over HTTP.
pub(crate) async fn respond(
    client: &Client,
    req: PreparedRequest,
    auth: Option<SendAuth>,
    websocket: Option<HeaderMap>,
) -> Result<Answer, HttpError> {
    let mut method = Method::from_bytes(req.method.as_bytes())
        .map_err(|e| HttpError::InvalidRequest(format!("method {:?}: {e}", req.method)))?;
    let mut url = Url::parse(&req.url)
        .map_err(|e| HttpError::InvalidRequest(format!("url {:?}: {e}", req.url)))?;
    let mut headers = HeaderMap::new();
    for (k, v) in &req.headers {
        let name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| HttpError::InvalidRequest(format!("header name {k:?}: {e}")))?;
        let value = HeaderValue::from_str(v)
            .map_err(|e| HttpError::InvalidRequest(format!("header {k:?} value: {e}")))?;
        headers.append(name, value);
    }
    let as_http = |url: &mut Url| {
        if websocket.is_some() {
            ws::to_http(url);
        }
    };
    as_http(&mut url);
    if let Some(own) = &websocket {
        headers.extend(own.clone());
    }
    let mut body = match req.body {
        PreparedBody::None => SendBody::None,
        PreparedBody::Bytes(b) => SendBody::Bytes(b.into()),
        PreparedBody::Multipart(parts) => SendBody::Multipart(parts),
    };
    let mut redirects = Vec::new();
    let mut auth = auth.filter(|_| !headers.contains_key(AUTHORIZATION));
    if auth.is_some()
        && let SendBody::Multipart(parts) = &body
    {
        // The signature may cover the body, so its bytes have to be fixed.
        let form = build_form(parts).await?;
        let content_type = format!("multipart/form-data; boundary={}", form.boundary());
        let content_type = HeaderValue::from_str(&content_type)
            .map_err(|e| HttpError::InvalidRequest(e.to_string()))?;
        headers.insert(CONTENT_TYPE, content_type);
        body = SendBody::Bytes(form_bytes(form).await?);
    }
    let mut auth_sent = None;

    let response = loop {
        let (resp, added) = match &auth {
            None => {
                let resp = send_once(client, &method, &url, headers.clone(), &body).await?;
                (resp, Vec::new())
            }
            Some(SendAuth::AwsSigV4(keys)) => {
                sigv4::plain_spaces(&mut url);
                let now = sigv4::amz_date();
                let added = sigv4::sign(keys, method.as_str(), &url, &headers, body.bytes(), &now)?;
                let mut signed = headers.clone();
                signed.extend(added.iter().cloned());
                let resp = send_once(client, &method, &url, signed, &body).await?;
                (resp, added)
            }
            Some(SendAuth::Digest { username, password }) => {
                send_digest(client, &method, &url, &headers, &body, username, password).await?
            }
        };
        if auth.is_some() && auth_sent.is_none() {
            auth_sent = Some(AuthSent {
                url: url.to_string(),
                headers: added
                    .iter()
                    .map(|(n, v)| (shown_name(n), text(v)))
                    .collect(),
            });
        }
        if !req.follow_redirects {
            break resp;
        }
        let status = resp.status().as_u16();
        let Some(mut next) = redirect::next_hop(status, resp.headers(), &url, &method) else {
            break resp;
        };
        as_http(&mut next.url);
        if redirects.len() == redirect::MAX_REDIRECTS {
            return Err(HttpError::TooManyRedirects);
        }
        redirects.push(RedirectHop {
            status,
            url: url.to_string(),
        });
        if url.origin() != next.url.origin() {
            auth = None;
        }
        redirect::strip_headers(&mut headers, next.drop_body, &url, &next.url);
        if next.drop_body {
            body = SendBody::None;
        }
        method = next.method;
        url = next.url;
    };
    Ok(Answer {
        response,
        redirects,
        auth: auth_sent,
    })
}

/// Read a response to the end of its body.
pub(crate) async fn read_response(
    mut resp: Response,
    redirects: Vec<RedirectHop>,
    start: Instant,
) -> Result<HttpResponse, HttpError> {
    let head = response_head(&resp, redirects, start);
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| map_body_error(&e))? {
        body.extend_from_slice(&chunk);
    }
    Ok(HttpResponse {
        body: body.into(),
        elapsed: start.elapsed(),
        ..head
    })
}

/// A response without its body.
fn response_head(resp: &Response, redirects: Vec<RedirectHop>, start: Instant) -> HttpResponse {
    let status = resp.status();
    HttpResponse {
        status: status.as_u16(),
        reason: status.canonical_reason().unwrap_or("").to_owned(),
        headers: resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), text(v)))
            .collect(),
        body: Default::default(),
        elapsed: start.elapsed(),
        final_url: resp.url().to_string(),
        redirects,
    }
}

impl SendBody {
    /// The bytes sent; a multipart form has none until it is built.
    fn bytes(&self) -> &[u8] {
        match self {
            SendBody::Bytes(b) => b,
            SendBody::None | SendBody::Multipart(_) => &[],
        }
    }
}

pub(crate) fn text(v: &HeaderValue) -> String {
    String::from_utf8_lossy(v.as_bytes()).into_owned()
}

/// `x-amz-date` as people write it: `X-Amz-Date`.
fn shown_name(name: &HeaderName) -> String {
    name.as_str()
        .split('-')
        .map(|w| w[..1].to_ascii_uppercase() + &w[1..])
        .collect::<Vec<_>>()
        .join("-")
}

async fn send_once(
    client: &Client,
    method: &Method,
    url: &Url,
    headers: HeaderMap,
    body: &SendBody,
) -> Result<Response, HttpError> {
    let builder = client.request(method.clone(), url.clone()).headers(headers);
    let builder = match body {
        SendBody::None => builder,
        SendBody::Bytes(b) => builder.body(b.clone()),
        SendBody::Multipart(parts) => builder.multipart(build_form(parts).await?),
    };
    builder.send().await.map_err(|e| map_error(&e))
}

/// Send without credentials and answer the server's `Digest` challenge, if
/// it makes one this client knows. Returns the last response and the header
/// that got it.
async fn send_digest(
    client: &Client,
    method: &Method,
    url: &Url,
    headers: &HeaderMap,
    body: &SendBody,
    username: &str,
    password: &str,
) -> Result<(Response, Vec<(HeaderName, HeaderValue)>), HttpError> {
    let mut resp = send_once(client, method, url, headers.clone(), body).await?;
    let mut added = Vec::new();
    // A second answer only for a nonce that expired in between: any other
    // refusal means the credentials are wrong.
    for retry in [false, true] {
        if resp.status().as_u16() != 401 {
            break;
        }
        let Some(challenge) = digest::challenge(resp.headers()) else {
            break;
        };
        if retry && !challenge.stale {
            break;
        }
        drain(resp).await;
        let uri = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };
        let target = digest::Target {
            method: method.as_str(),
            uri: &uri,
            body: body.bytes(),
        };
        let cnonce = digest::new_cnonce().map_err(HttpError::Io)?;
        let answer = challenge.answer(username, password, &target, &cnonce);
        let answer = HeaderValue::from_bytes(answer.as_bytes()).map_err(|_| {
            HttpError::InvalidRequest(
                "Digest auth: the username has characters that can't go in a header".into(),
            )
        })?;
        let mut answered = headers.clone();
        answered.insert(AUTHORIZATION, answer.clone());
        added = vec![(AUTHORIZATION, answer)];
        resp = send_once(client, method, url, answered, body).await?;
    }
    Ok((resp, added))
}

/// Read a short body to its end, so the connection can be used again; a long
/// one is dropped, which closes it.
async fn drain(mut resp: Response) {
    let mut left = 64 * 1024usize;
    while let Ok(Some(chunk)) = resp.chunk().await {
        match left.checked_sub(chunk.len()) {
            Some(rest) => left = rest,
            None => return,
        }
    }
}

async fn form_bytes(form: multipart::Form) -> Result<bytes::Bytes, HttpError> {
    use futures_core::Stream as _;
    let mut stream = std::pin::pin!(form.into_stream());
    let mut out = Vec::new();
    while let Some(chunk) = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
        out.extend_from_slice(&chunk.map_err(|e| map_error(&e))?);
    }
    Ok(out.into())
}

async fn build_form(parts: &[PreparedPart]) -> Result<multipart::Form, HttpError> {
    let mut form = multipart::Form::new();
    for part in parts {
        match &part.kind {
            PreparedPartKind::Text(text) => form = form.text(part.name.clone(), text.clone()),
            PreparedPartKind::File { path } => {
                let data = tokio::fs::read(path)
                    .await
                    .map_err(|e| HttpError::Io(format!("{}: {e}", path.display())))?;
                let filename = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mime = mime_guess::from_path(path).first_or_octet_stream();
                let p = multipart::Part::bytes(data)
                    .file_name(filename)
                    .mime_str(mime.as_ref())
                    .map_err(|e| HttpError::InvalidRequest(e.to_string()))?;
                form = form.part(part.name.clone(), p);
            }
        }
    }
    Ok(form)
}

fn has_rustls_error(err: &(dyn StdError + 'static)) -> bool {
    let mut cur: Option<&(dyn StdError + 'static)> = Some(err);
    while let Some(e) = cur {
        if e.is::<rustls::Error>() {
            return true;
        }
        // `io::Error::source` skips its wrapped error, so inspect it explicitly.
        if let Some(inner) = e
            .downcast_ref::<std::io::Error>()
            .and_then(|io| io.get_ref())
            && (inner.is::<rustls::Error>() || has_rustls_error(inner))
        {
            return true;
        }
        cur = e.source();
    }
    false
}

pub(crate) fn error_text(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut cur = err.source();
    while let Some(e) = cur {
        text.push_str(": ");
        text.push_str(&e.to_string());
        cur = e.source();
    }
    text
}

/// Map a reqwest error. The TLS check comes first: a certificate failure
/// also reports `is_connect()`.
pub(crate) fn map_error(err: &reqwest::Error) -> HttpError {
    if has_rustls_error(err) {
        HttpError::Tls(error_text(err))
    } else if err.is_timeout() {
        HttpError::Timeout
    } else if err.is_connect() {
        HttpError::Connect(error_text(err))
    } else if err.is_builder() || err.is_request() {
        HttpError::InvalidRequest(error_text(err))
    } else {
        HttpError::Io(error_text(err))
    }
}

pub(crate) fn map_body_error(err: &reqwest::Error) -> HttpError {
    if err.is_timeout() {
        HttpError::Timeout
    } else {
        HttpError::Io(error_text(err))
    }
}
