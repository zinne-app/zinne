//! Turning a finished run into what the history file keeps: a copy masked
//! for disk (R3, R4) and the metadata row around it.

use zinne_core::format::write_request;
use zinne_core::model::{Auth, Body, PartValue, Request};
use zinne_core::vars::var_refs;
use zinne_history::{MAX_BODY, SendMeta, StoredSend};
use zinne_http::{HttpError, PreparedBody, PreparedPartKind, PreparedRequest};
use zinne_runner::{PrepareError, RunError, RunResult};

use crate::runs::mask_result;
use crate::sent_mask::{MASK, SentMask};

/// `mask` plus the value of every capture the run's environment declares
/// secret: the value arrived in the response, so no resolved variable names it.
pub fn disk_mask(mask: &SentMask, result: &RunResult) -> SentMask {
    let mut values: Vec<String> = result
        .captures
        .iter()
        .filter(|c| mask.is_secret_capture(&c.var))
        .filter_map(|c| c.value.clone())
        .collect();
    // A secret-derived header (Basic auth's base64, say) can't be matched by
    // a resolved value, so its raw sent value and the credential after the
    // scheme are masked wherever a server reflects them.
    if let Some(sent) = &result.sent {
        for (name, value) in &sent.headers {
            if !mask.is_secret_header(name) || value == MASK {
                continue;
            }
            values.push(value.clone());
            if let Some((scheme, credential)) = value.split_once(' ')
                && (scheme.eq_ignore_ascii_case("basic") || scheme.eq_ignore_ascii_case("bearer"))
            {
                values.push(credential.trim().to_string());
            }
        }
    }
    mask.clone().with_values(&values)
}

/// A self-contained copy of `result` that is safe to write: every declared
/// secret masked in the sent request, the response, redirects, the error,
/// script output, asserts and captures; the response body cut to
/// [`MAX_BODY`]; `runtime_ops` and `secret_values` emptied. The flag says
/// whether the body was cut.
pub fn masked_for_disk(result: &RunResult, mask: &SentMask) -> (RunResult, bool) {
    masked_with(result, &disk_mask(mask, result))
}

/// [`masked_for_disk`] with the disk mask already built.
fn masked_with(result: &RunResult, mask: &SentMask) -> (RunResult, bool) {
    let mut out = result.clone();
    out.runtime_ops.clear();
    out.secret_values.clear();
    // Console, tests, script failures, assert messages and values.
    mask_result(&mut out, mask);
    for a in &mut out.asserts {
        a.expr = mask.text(&a.expr);
    }
    for c in &mut out.captures {
        if mask.is_secret_capture(&c.var) {
            if c.value.is_some() {
                c.value = Some(MASK.to_string());
            }
        } else {
            c.value = c.value.as_deref().map(|v| mask.text(v));
        }
        c.error = c.error.as_deref().map(|e| mask.text(e));
    }
    if let Some(sent) = &mut out.sent {
        mask_sent(sent, mask);
    }
    let mut truncated = false;
    out.response = match std::mem::replace(&mut out.response, Err(HttpError::Cancelled.into())) {
        Ok(mut r) => {
            r.reason = mask.text(&r.reason);
            for (name, value) in &mut r.headers {
                // The value first, as for the sent headers.
                *value = mask.header_value(name, value);
                *name = mask.text(name);
            }
            r.final_url = mask.text(&r.final_url);
            for hop in &mut r.redirects {
                hop.url = mask.text(&hop.url);
            }
            let (body, cut) = mask_and_cap(&r.body, mask);
            truncated = cut;
            r.body = body.into();
            Ok(r)
        }
        Err(e) => Err(mask_error(e, mask)),
    };
    (out, truncated)
}

fn mask_sent(sent: &mut PreparedRequest, mask: &SentMask) {
    sent.url = mask.text(&sent.url);
    for (name, value) in &mut sent.headers {
        // The value first: whether it is masked whole depends on the name.
        *value = mask.header_value(name, value);
        *name = mask.text(name);
    }
    match &mut sent.body {
        PreparedBody::None => {}
        PreparedBody::Bytes(bytes) => {
            // R4: only text is masked; a binary body is stored as sent.
            *bytes = mask_and_cap(bytes, mask).0;
        }
        PreparedBody::Multipart(parts) => {
            for part in parts {
                part.name = mask.text(&part.name);
                match &mut part.kind {
                    PreparedPartKind::Text(t) => {
                        let (bytes, _) = mask_and_cap(t.as_bytes(), mask);
                        *t = String::from_utf8(bytes).expect("a cut text part stays UTF-8");
                    }
                    // A file part is stored as its path, which may name a secret.
                    PreparedPartKind::File { path } => {
                        *path = mask.text(&path.to_string_lossy()).into();
                    }
                }
            }
        }
    }
}

/// A text body masked whole and then cut, so a secret straddling the cap is
/// never left as a prefix; a binary body is cut as received. The flag says
/// whether anything was cut.
fn mask_and_cap(body: &[u8], mask: &SentMask) -> (Vec<u8>, bool) {
    match std::str::from_utf8(body) {
        Ok(text) => {
            let masked = mask.text(text);
            if masked.len() <= MAX_BODY {
                return (masked.into_bytes(), false);
            }
            let mut end = MAX_BODY;
            while !masked.is_char_boundary(end) {
                end -= 1;
            }
            (masked.as_bytes()[..end].to_vec(), true)
        }
        Err(_) => {
            let cut = body.len() > MAX_BODY;
            (body[..body.len().min(MAX_BODY)].to_vec(), cut)
        }
    }
}

fn mask_error(e: RunError, mask: &SentMask) -> RunError {
    let t = |s: String| mask.text(&s);
    match e {
        RunError::Prepare(PrepareError::InvalidUrl(s)) => PrepareError::InvalidUrl(t(s)).into(),
        RunError::Prepare(other) => other.into(),
        RunError::Http(h) => match h {
            HttpError::Connect(s) => HttpError::Connect(t(s)),
            HttpError::Tls(s) => HttpError::Tls(t(s)),
            HttpError::InvalidRequest(s) => HttpError::InvalidRequest(t(s)),
            HttpError::Io(s) => HttpError::Io(t(s)),
            other @ (HttpError::Cancelled | HttpError::Timeout | HttpError::TooManyRedirects) => {
                other
            }
        }
        .into(),
    }
}

/// The row to store for a finished run: `meta` with its result fields filled
/// in, the as-written request (`{{var}}` references kept, literal secret values masked) and the run masked
/// for disk. `meta.size` is the response body's original length and
/// `meta.duration_ms` is kept as given when no response arrived.
pub fn stored_send(
    mut meta: SendMeta,
    written: &Request,
    result: &RunResult,
    mask: &SentMask,
) -> StoredSend {
    let disk = disk_mask(mask, result);
    let (masked, truncated) = masked_with(result, &disk);
    if let Some(sent) = &masked.sent {
        meta.method = sent.method.clone();
        meta.url = sent.url.clone();
    }
    meta.truncated = truncated;
    match (&result.response, &masked.response) {
        (Ok(raw), Ok(r)) => {
            meta.status = Some(r.status);
            meta.error = None;
            meta.duration_ms = r.elapsed.as_millis() as u64;
            meta.size = raw.body.len() as u64;
        }
        (_, Err(e)) => {
            meta.status = None;
            meta.error = Some(e.to_string());
            meta.size = 0;
        }
        _ => {}
    }
    StoredSend {
        meta,
        written: write_request(&masked_request(written, &disk), None),
        result: masked,
    }
}

/// `text` with secrets masked everywhere except inside `{{...}}` references,
/// which stay byte for byte.
fn mask_outside_refs(mask: &SentMask, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, _) in var_refs(text) {
        out.push_str(&mask.text(&text[at..range.start]));
        out.push_str(&text[range.clone()]);
        at = range.end;
    }
    out.push_str(&mask.text(&text[at..]));
    out
}

/// The as-written request with every string value masked outside its
/// references, so a secret typed literally into the draft (a pasted token)
/// is not stored. Keys and structure are not touched, because the masking
/// is done on the model, before it is written as TOML.
fn masked_request(request: &Request, mask: &SentMask) -> Request {
    let m = |s: &mut String| *s = mask_outside_refs(mask, s);
    let kvs = |list: &mut Vec<zinne_core::model::KeyValue>| {
        for kv in list {
            kv.name = mask_outside_refs(mask, &kv.name);
            kv.value = mask_outside_refs(mask, &kv.value);
        }
    };
    let mut r = request.clone();
    m(&mut r.name);
    m(&mut r.url);
    kvs(&mut r.params);
    kvs(&mut r.path_params);
    kvs(&mut r.headers);
    match &mut r.auth {
        Auth::Inherit | Auth::None => {}
        Auth::Bearer { token } => m(token),
        Auth::Basic { username, password } => {
            m(username);
            m(password);
        }
        Auth::ApiKey { key, value, .. } => {
            m(key);
            m(value);
        }
    }
    match &mut r.body {
        Body::None => {}
        Body::Json(t) | Body::Text(t) | Body::Xml(t) => m(t),
        Body::FormUrlEncoded(fields) => kvs(fields),
        Body::Multipart(parts) => {
            for part in parts {
                m(&mut part.name);
                match &mut part.value {
                    PartValue::Text(t) => m(t),
                    PartValue::File(p) => *p = mask_outside_refs(mask, &p.to_string_lossy()).into(),
                }
            }
        }
        Body::File(p) => *p = mask_outside_refs(mask, &p.to_string_lossy()).into(),
    }
    for a in &mut r.asserts {
        m(&mut a.expr);
        if let Some(v) = &mut a.value {
            mask_json(v, mask);
        }
    }
    for c in &mut r.captures {
        m(&mut c.from);
    }
    m(&mut r.scripts.pre);
    m(&mut r.scripts.post);
    r
}

fn mask_json(value: &mut serde_json::Value, mask: &SentMask) {
    use serde_json::Value;
    match value {
        Value::String(s) => *s = mask_outside_refs(mask, s),
        Value::Array(items) => items.iter_mut().for_each(|v| mask_json(v, mask)),
        Value::Object(map) => {
            for v in map.values_mut() {
                mask_json(v, mask);
            }
        }
        _ => {}
    }
}
