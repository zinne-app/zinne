use std::collections::HashMap;
use std::error::Error as StdError;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, Url, multipart};
use reqwest_cookie_store::CookieStoreMutex;
use tokio_util::sync::CancellationToken;

use crate::{
    CookieInfo, HttpError, HttpResponse, HttpSettings, PreparedBody, PreparedPart,
    PreparedPartKind, PreparedRequest, RedirectHop,
};
use crate::{redirect, tls};

/// One engine per open collection. Owns the cookie jar shared by all its clients.
pub struct HttpEngine {
    settings: HttpSettings,
    cookies: Arc<CookieStoreMutex>,
    /// Lazily built clients, keyed by `skip_tls_verify`.
    clients: Mutex<HashMap<bool, Client>>,
}

impl HttpEngine {
    pub fn new(settings: HttpSettings) -> Result<HttpEngine, HttpError> {
        let engine = HttpEngine {
            settings,
            cookies: Arc::new(CookieStoreMutex::default()),
            clients: Mutex::new(HashMap::new()),
        };
        // Build the verifying client eagerly so bad settings surface at construction.
        engine.client(false)?;
        Ok(engine)
    }

    fn client(&self, skip_tls_verify: bool) -> Result<Client, HttpError> {
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = clients.get(&skip_tls_verify) {
            return Ok(c.clone());
        }
        let client = self.build_client(skip_tls_verify)?;
        clients.insert(skip_tls_verify, client.clone());
        Ok(client)
    }

    fn build_client(&self, skip_tls_verify: bool) -> Result<Client, HttpError> {
        // Redirects are followed by hand in `exchange` so every hop is recorded.
        let builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .cookie_provider(self.cookies.clone())
            // A request's own `User-Agent` header replaces this.
            .user_agent(crate::DEFAULT_USER_AGENT);
        let builder = tls::apply_tls(builder, &self.settings, skip_tls_verify)?;
        let builder = tls::apply_proxy(builder, &self.settings.proxy)?;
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

    pub async fn send(
        &self,
        req: PreparedRequest,
        cancel: CancellationToken,
    ) -> Result<HttpResponse, HttpError> {
        let client = self.client(req.skip_tls_verify)?;
        let timeout = req.timeout.unwrap_or(self.settings.default_timeout);
        let start = Instant::now();
        let exchange = tokio::time::timeout(timeout, exchange(&client, req, start));
        tokio::select! {
            _ = cancel.cancelled() => Err(HttpError::Cancelled),
            r = exchange => r.unwrap_or(Err(HttpError::Timeout)),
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
/// body. The caller's timeout and cancellation cover this whole chain.
async fn exchange(
    client: &Client,
    req: PreparedRequest,
    start: Instant,
) -> Result<HttpResponse, HttpError> {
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
    let mut body = match req.body {
        PreparedBody::None => SendBody::None,
        PreparedBody::Bytes(b) => SendBody::Bytes(b.into()),
        PreparedBody::Multipart(parts) => SendBody::Multipart(parts),
    };
    let mut redirects = Vec::new();

    let mut resp = loop {
        let mut builder = client
            .request(method.clone(), url.clone())
            .headers(headers.clone());
        builder = match &body {
            SendBody::None => builder,
            SendBody::Bytes(b) => builder.body(b.clone()),
            SendBody::Multipart(parts) => builder.multipart(build_form(parts).await?),
        };
        let resp = builder.send().await.map_err(|e| map_error(&e))?;
        if !req.follow_redirects {
            break resp;
        }
        let status = resp.status().as_u16();
        let Some(next) = redirect::next_hop(status, resp.headers(), &url, &method) else {
            break resp;
        };
        if redirects.len() == redirect::MAX_REDIRECTS {
            return Err(HttpError::TooManyRedirects);
        }
        redirects.push(RedirectHop {
            status,
            url: url.to_string(),
        });
        redirect::strip_headers(&mut headers, next.drop_body, &url, &next.url);
        if next.drop_body {
            body = SendBody::None;
        }
        method = next.method;
        url = next.url;
    };

    let status = resp.status();
    let final_url = resp.url().to_string();
    let headers = resp
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| map_body_error(&e))? {
        body.extend_from_slice(&chunk);
    }
    Ok(HttpResponse {
        status: status.as_u16(),
        reason: status.canonical_reason().unwrap_or("").to_owned(),
        headers,
        body: body.into(),
        elapsed: start.elapsed(),
        final_url,
        redirects,
    })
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

fn error_text(err: &reqwest::Error) -> String {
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
fn map_error(err: &reqwest::Error) -> HttpError {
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

fn map_body_error(err: &reqwest::Error) -> HttpError {
    if err.is_timeout() {
        HttpError::Timeout
    } else {
        HttpError::Io(error_text(err))
    }
}
