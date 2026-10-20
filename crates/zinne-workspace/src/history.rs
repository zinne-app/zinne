//! Turning a finished run into what the history file keeps: a copy masked
//! for disk (R3, R4) and the metadata row around it.

use zinne_core::format::write_request;
use zinne_core::model::Request;
use zinne_history::{MAX_BODY, SendMeta, StoredSend};
use zinne_http::{HttpError, PreparedBody, PreparedPartKind, PreparedRequest};
use zinne_runner::{PrepareError, RunError, RunResult};

use crate::runs::mask_result;
use crate::sent_mask::{MASK, SentMask};

/// `mask` plus the value of every capture the run's environment declares
/// secret: the value arrived in the response, so no resolved variable names it.
pub fn disk_mask(mask: &SentMask, result: &RunResult) -> SentMask {
    let values: Vec<String> = result
        .captures
        .iter()
        .filter(|c| mask.is_secret_capture(&c.var))
        .filter_map(|c| c.value.clone())
        .collect();
    mask.clone().with_values(&values)
}

/// A self-contained copy of `result` that is safe to write: every declared
/// secret masked in the sent request, the response, redirects, the error,
/// script output, asserts and captures; the response body cut to
/// [`MAX_BODY`]; `runtime_ops` and `secret_values` emptied. The flag says
/// whether the body was cut.
pub fn masked_for_disk(result: &RunResult, mask: &SentMask) -> (RunResult, bool) {
    let mask = disk_mask(mask, result);
    let mut out = result.clone();
    out.runtime_ops.clear();
    out.secret_values.clear();
    // Console, tests, script failures, assert messages and values.
    mask_result(&mut out, &mask);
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
        mask_sent(sent, &mask);
    }
    let mut truncated = false;
    out.response = match std::mem::replace(&mut out.response, Err(HttpError::Cancelled.into())) {
        Ok(mut r) => {
            for (name, value) in &mut r.headers {
                *name = mask.text(name);
                *value = mask.header_value(name, value);
            }
            r.final_url = mask.text(&r.final_url);
            for hop in &mut r.redirects {
                hop.url = mask.text(&hop.url);
            }
            let (body, cut) = mask_and_cap(&r.body, &mask);
            truncated = cut;
            r.body = body.into();
            Ok(r)
        }
        Err(e) => Err(mask_error(e, &mask)),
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
            if let Ok(text) = std::str::from_utf8(bytes) {
                *bytes = mask.text(text).into_bytes();
            }
        }
        PreparedBody::Multipart(parts) => {
            for part in parts {
                part.name = mask.text(&part.name);
                // A file part is stored as its path.
                if let PreparedPartKind::Text(t) = &mut part.kind {
                    *t = mask.text(t);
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
    let (masked, truncated) = masked_for_disk(result, mask);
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
        // A value typed literally into the draft (a pasted token) is the
        // same leak as one in the response, so the text is masked too;
        // `{{var}}` references hold no value and pass through.
        written: disk_mask(mask, result).text(&write_request(written, None)),
        result: masked,
    }
}
