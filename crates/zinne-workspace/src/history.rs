//! Turning a finished run into what the history file keeps: a copy masked
//! for disk (R3, R4) and the metadata row around it.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::SystemTime;

use zinne_core::collection::{Collection, RelPath};
use zinne_core::format::write_request;
use zinne_core::model::{Auth, Body, PartValue, Request};
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::{VarContext, var_refs};
use zinne_history::{MAX_BODY, Owner, SendMeta, StoredSend};
use zinne_http::{HttpError, PreparedBody, PreparedPartKind, PreparedRequest};
use zinne_runner::{PrepareError, RunError, RunResult};

use crate::runs::mask_result;
use crate::sent_mask::{MASK, SentMask};
use crate::workspace::{CollectionId, is_within, reroot};

/// The resolved value of every variable declared secret in any environment
/// of `collection` that is already in memory, the `active` one first: what
/// the disk mask adds so a secret typed literally, or reflected by a
/// server, is masked even when the request doesn't reference it. Reads no
/// file.
pub fn collection_secrets(
    collection: &Collection,
    active: Option<&str>,
    runtime: &RuntimeVars,
) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    let all = active
        .into_iter()
        .chain(collection.environments.iter().map(|e| e.name.as_str()))
        .chain(collection.secrets.keys().map(String::as_str));
    for name in all {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for name in names {
        for v in VarContext::new(collection, Some(name), runtime).secret_values() {
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

/// The mask for what goes to disk: `mask`, plus `secrets` (from
/// [`collection_secrets`]) and the secrets the run's scripts bound, plus
/// the value of every capture the run's environment declares secret (the
/// value arrived in the response, so no resolved variable names it). The
/// dock keeps `mask` alone.
pub fn disk_mask(mask: &SentMask, result: &RunResult, secrets: &[String]) -> SentMask {
    let mut values: Vec<String> = secrets.to_vec();
    values.extend(result.secret_values.iter().cloned());
    values.extend(
        result
            .captures
            .iter()
            .filter(|c| mask.is_secret_capture(&c.var))
            .filter_map(|c| c.value.clone()),
    );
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
/// secret (see [`disk_mask`]) masked in the sent request, the response,
/// redirects, the error, script output, asserts and captures; the sent and
/// response bodies cut to [`MAX_BODY`] (the flag says whether the response
/// body was cut); `runtime_ops` and `secret_values` emptied.
pub fn masked_for_disk(
    result: &RunResult,
    mask: &SentMask,
    secrets: &[String],
) -> (RunResult, bool) {
    masked_with(result, &disk_mask(mask, result, secrets))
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

/// A text body masked and then cut to [`MAX_BODY`], so a secret straddling
/// the cap is never left as a prefix; a binary body is cut as received. The
/// flag says whether anything was cut. A long text is first cut to the cap
/// plus the longest masked form, so masking never scans more than that.
fn mask_and_cap(body: &[u8], mask: &SentMask) -> (Vec<u8>, bool) {
    match std::str::from_utf8(body) {
        Ok(text) => {
            let longest = mask.longest_len();
            let mut end = (MAX_BODY + longest).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let precut = end < text.len();
            // A precut can split a secret before masking sees it whole: move
            // the cut back to the start of the run of overlapping secrets it
            // splits, so no prefix of one survives.
            if precut && let Some(start) = mask.straddle_start(text, end) {
                end = start;
            }
            let masked = mask.text(&text[..end]);
            let mut end = masked.len().min(MAX_BODY);
            while !masked.is_char_boundary(end) {
                end -= 1;
            }
            let cut = precut || end < masked.len();
            let mut bytes = masked.into_bytes();
            bytes.truncate(end);
            (bytes, cut)
        }
        Err(_) => {
            let cut = body.len() > MAX_BODY;
            (body[..body.len().min(MAX_BODY)].to_vec(), cut)
        }
    }
}

pub(crate) fn mask_error(e: RunError, mask: &SentMask) -> RunError {
    let t = |s: String| mask.text(&s);
    match e {
        RunError::Prepare(PrepareError::InvalidUrl(s)) => PrepareError::InvalidUrl(t(s)).into(),
        RunError::Prepare(other) => other.into(),
        RunError::Auth(s) => RunError::Auth(t(s)),
        RunError::Grpc(s) => RunError::Grpc(t(s)),
        RunError::NoWebSocket { status, reason } => RunError::NoWebSocket {
            status,
            reason: t(reason),
        },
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
/// in, the as-written request (`{{var}}` references kept, literal secret
/// values masked) and the run masked for disk with [`disk_mask`] (`secrets`
/// from [`collection_secrets`]). `meta.size` is the response body's original length and
/// `meta.duration_ms` is kept as given when no response arrived.
pub fn stored_send(
    mut meta: SendMeta,
    written: &Request,
    result: &RunResult,
    mask: &SentMask,
    secrets: &[String],
) -> StoredSend {
    let disk = disk_mask(mask, result, secrets);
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
        Auth::Basic { username, password } | Auth::Digest { username, password } => {
            m(username);
            m(password);
        }
        Auth::ApiKey { key, value, .. } => {
            m(key);
            m(value);
        }
        Auth::AwsSigV4(a) => {
            for t in a.texts_mut() {
                m(t);
            }
        }
        Auth::OAuth2(o) => {
            for t in o.texts_mut() {
                m(t);
            }
        }
    }
    match &mut r.body {
        Body::None => {}
        Body::Json(t) | Body::Text(t) | Body::Xml(t) => m(t),
        Body::GraphQl(g) => {
            m(&mut g.query);
            m(&mut g.variables);
            m(&mut g.operation);
            m(&mut g.connection);
        }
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
    m(&mut r.grpc.method);
    for path in r.grpc.protos.iter_mut().chain(&mut r.grpc.import_paths) {
        m(path);
    }
    for message in &mut r.messages {
        m(&mut message.name);
        m(&mut message.content);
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

/// Most sends the session keeps per request.
pub const SESSION_PER_REQUEST: usize = 50;
/// Most bytes of response bodies the session keeps across the app.
pub const SESSION_BODY_BUDGET: usize = 200 * 1024 * 1024;

/// A request's history identity within the session: scoped by collection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HistoryKey {
    pub collection: CollectionId,
    pub owner: Owner,
}

/// One send kept in memory: the raw result and the mask the dock shows it with.
#[derive(Clone, Debug)]
pub struct SessionSend {
    pub id: u64,
    pub at: SystemTime,
    pub env: Option<String>,
    pub result: Arc<RunResult>,
    pub mask: Arc<SentMask>,
    /// The response body was dropped to stay inside [`SESSION_BODY_BUDGET`].
    pub body_dropped: bool,
    /// The response body's original length: set when the send is pushed and
    /// kept when the body is dropped. Pass 0 to `push`.
    pub body_size: usize,
}

impl SessionSend {
    fn body_len(&self) -> usize {
        self.result.response.as_ref().map_or(0, |r| r.body.len())
    }
}

/// Per-request send lists for this session, newest first.
#[derive(Debug, Default)]
pub struct SessionHistory {
    lists: HashMap<HistoryKey, VecDeque<Arc<SessionSend>>>,
    next_id: u64,
}

impl SessionHistory {
    pub fn new() -> SessionHistory {
        SessionHistory::default()
    }

    /// A fresh send id, increasing in push order across the session.
    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Newest first.
    pub fn sends(&self, key: &HistoryKey) -> Vec<Arc<SessionSend>> {
        self.lists
            .get(key)
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn get(&self, key: &HistoryKey, id: u64) -> Option<Arc<SessionSend>> {
        self.lists
            .get(key)?
            .iter()
            .find(|s| s.id == id)
            .map(Arc::clone)
    }

    /// Add a send as the newest of `key`, then enforce both caps. Over the
    /// byte budget, the oldest kept bodies app-wide go first (the new send's
    /// body is never dropped).
    pub fn push(&mut self, key: HistoryKey, mut send: SessionSend) {
        send.body_size = send.body_len();
        let newest = send.id;
        let list = self.lists.entry(key).or_default();
        list.push_front(Arc::new(send));
        list.truncate(SESSION_PER_REQUEST);
        self.enforce_budget(newest);
    }

    fn enforce_budget(&mut self, keep: u64) {
        let budget = SESSION_BODY_BUDGET;
        let mut total: usize = self.lists.values().flatten().map(|s| s.body_len()).sum();
        while total > budget {
            // The oldest send (lowest id) that still holds a body.
            let oldest = self
                .lists
                .values()
                .flatten()
                .filter(|s| s.id != keep && s.body_len() > 0)
                .map(|s| s.id)
                .min();
            let Some(id) = oldest else { break };
            for list in self.lists.values_mut() {
                if let Some(slot) = list.iter_mut().find(|s| s.id == id) {
                    total -= slot.body_len();
                    let mut result = (*slot.result).clone();
                    if let Ok(r) = &mut result.response {
                        r.body = Default::default();
                    }
                    *slot = Arc::new(SessionSend {
                        result: Arc::new(result),
                        body_dropped: true,
                        ..(**slot).clone()
                    });
                    break;
                }
            }
        }
    }

    /// Move `from`'s sends to `to`, merging with any already there.
    pub fn rekey(&mut self, from: &HistoryKey, to: HistoryKey) {
        if from == &to {
            return;
        }
        let Some(moved) = self.lists.remove(from) else {
            return;
        };
        let list = self.lists.entry(to).or_default();
        let mut all: Vec<_> = list.drain(..).chain(moved).collect();
        all.sort_by_key(|s| std::cmp::Reverse(s.id));
        all.truncate(SESSION_PER_REQUEST);
        list.extend(all);
    }

    /// Follow a rename or move of `old` (a request file or a folder) to `new`.
    pub fn rekey_under(&mut self, c: CollectionId, old: &RelPath, new: &RelPath) {
        let moves: Vec<(HistoryKey, HistoryKey)> = self
            .lists
            .keys()
            .filter(|k| k.collection == c)
            .filter_map(|k| match &k.owner {
                Owner::Request(p) if is_within(&RelPath::from(p.as_str()), old) => {
                    let to = reroot(&RelPath::from(p.as_str()), old, new);
                    Some((
                        k.clone(),
                        HistoryKey {
                            collection: c,
                            owner: Owner::Request(to.as_str().to_string()),
                        },
                    ))
                }
                _ => None,
            })
            .collect();
        for (from, to) in moves {
            self.rekey(&from, to);
        }
    }

    /// Forget every request at or under `path` (it was deleted).
    pub fn drop_under(&mut self, c: CollectionId, path: &RelPath) {
        self.lists.retain(|k, _| {
            !(k.collection == c
                && matches!(&k.owner, Owner::Request(p) if is_within(&RelPath::from(p.as_str()), path)))
        });
    }

    pub fn clear(&mut self, key: &HistoryKey) {
        self.lists.remove(key);
    }

    pub fn clear_collection(&mut self, c: CollectionId) {
        self.lists.retain(|k, _| k.collection != c);
    }

    pub fn clear_all(&mut self) {
        self.lists.clear();
    }
}

/// How long before `now` something happened, for the History panel:
/// `just now` (under a minute), `{n} min ago`, `{n} h ago`, `{n} d ago`.
/// A time after `now` counts as `just now`.
pub fn ago(now: SystemTime, at: SystemTime) -> String {
    let secs = now.duration_since(at).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86400),
    }
}
