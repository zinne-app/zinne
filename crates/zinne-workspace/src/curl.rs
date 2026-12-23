//! Workspace-level cURL operations: a new draft from a command, pasting a
//! command over a tab's draft, and "Copy as cURL" with every variable resolved.

use std::path::{Path, PathBuf};

use zinne_core::collection::{Collection, RelPath};
use zinne_core::inherit::resolve_effective;
use zinne_core::model::{Auth, Body, KeyValue, Method, PartValue, Request};
use zinne_core::path_params::{path_param_rows, substitute_path_params};
use zinne_core::runtime::RuntimeVars;
use zinne_core::vars::VarContext;
use zinne_curl::{CurlError, CurlImport, CurlNotice, parse_curl, substitute_base_url, to_curl};
use zinne_http::HttpSettings;

use crate::sent_mask::SentMask;
use crate::workspace::{CollectionId, TabId, Workspace};

/// The result of "Copy as cURL".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurlCopy {
    pub text: String,
    /// The command contains a secret value in plain text.
    pub has_secret: bool,
    /// Variables that could not be resolved. Names in path param values come
    /// before the template's own names; each is listed once.
    pub unresolved: Vec<String>,
}

/// The effective request of `request` at `location` with every variable
/// resolved, file paths absolute against `collection.root` and the effective
/// follow-redirects / skip-verify settings filled in from `defaults`.
/// Also returns the unresolved variable names: those in path param values
/// first, then the template's own, each once.
pub fn resolve_for_copy(
    collection: &Collection,
    location: &RelPath,
    request: &Request,
    env: Option<&str>,
    runtime: &RuntimeVars,
    defaults: &HttpSettings,
) -> (Request, Vec<String>) {
    let mut x = Resolver {
        ctx: VarContext::new(collection, env, runtime),
        root: &collection.root,
        unresolved: Vec::new(),
    };
    // `Auth::Inherit` is resolved here.
    let mut r = resolve_effective(collection, location, request).request;
    r.name = x.text(&r.name);
    // Interpolate each value once, so a repeated name gets one value (`{{$guid}}`).
    let values: std::collections::HashMap<String, String> = path_param_rows(&r.url, &r.path_params)
        .into_iter()
        .map(|kv| {
            let value = x.text(&kv.value);
            (kv.name, value)
        })
        .collect();
    let tpl = substitute_path_params(&r.url, |name| values.get(name).cloned().unwrap_or_default());
    r.url = x.text(&tpl);
    r.path_params.clear();
    x.pairs(&mut r.params);
    x.pairs(&mut r.headers);
    match &mut r.auth {
        Auth::Inherit | Auth::None => {}
        Auth::Bearer { token } => *token = x.text(token),
        Auth::Basic { username, password } | Auth::Digest { username, password } => {
            *username = x.text(username);
            *password = x.text(password);
        }
        Auth::ApiKey { key, value, .. } => {
            *key = x.text(key);
            *value = x.text(value);
        }
        Auth::AwsSigV4(a) => {
            for t in a.texts_mut() {
                *t = x.text(t);
            }
        }
        // Copied without a token: getting one means a network call.
        Auth::OAuth2(o) => {
            for t in o.texts_mut() {
                *t = x.text(t);
            }
        }
    }
    r.grpc.method = x.text(&r.grpc.method);
    for path in r.grpc.protos.iter_mut().chain(&mut r.grpc.import_paths) {
        *path = x.path(Path::new(path)).to_string_lossy().into_owned();
    }
    if r.method == Method::Grpc {
        for m in &mut r.messages {
            m.content = x.text(&m.content);
        }
    } else {
        // cURL has no way to send them.
        r.messages.clear();
    }
    match &mut r.body {
        Body::None => {}
        Body::Json(s) | Body::Text(s) | Body::Xml(s) => *s = x.text(s),
        Body::GraphQl(g) => {
            for t in [&mut g.query, &mut g.variables, &mut g.operation] {
                *t = x.text(t);
            }
        }
        Body::FormUrlEncoded(list) => x.pairs(list),
        Body::Multipart(parts) => {
            for part in parts {
                part.name = x.text(&part.name);
                match &mut part.value {
                    PartValue::Text(s) => *s = x.text(s),
                    PartValue::File(p) => *p = x.path(p),
                }
            }
        }
        Body::File(p) => *p = x.path(p),
    }
    r.settings.follow_redirects = Some(r.settings.follow_redirects.unwrap_or(true));
    r.settings.skip_tls_verify = Some(
        r.settings
            .skip_tls_verify
            .unwrap_or(defaults.skip_tls_verify),
    );
    (r, x.unresolved)
}

struct Resolver<'a> {
    ctx: VarContext<'a>,
    root: &'a Path,
    unresolved: Vec<String>,
}

impl Resolver<'_> {
    fn text(&mut self, s: &str) -> String {
        let done = self.ctx.interpolate(s);
        for name in done.unresolved {
            if !self.unresolved.contains(&name) {
                self.unresolved.push(name);
            }
        }
        done.text
    }

    fn pairs(&mut self, list: &mut [KeyValue]) {
        for kv in list {
            kv.name = self.text(&kv.name);
            kv.value = self.text(&kv.value);
        }
    }

    fn path(&mut self, p: &Path) -> PathBuf {
        let resolved = PathBuf::from(self.text(&p.to_string_lossy()));
        // An unset path stays empty rather than naming the root folder.
        if resolved.as_os_str().is_empty() || resolved.is_absolute() {
            resolved
        } else {
            self.root.join(resolved)
        }
    }
}

/// `"<METHOD> <url path>"`, or `"<METHOD> <host>"` when the path is `/`.
fn request_name(request: &Request) -> String {
    let method = request.method.as_str();
    match url::Url::parse(&request.url) {
        Ok(u) if u.path() == "/" || u.path().is_empty() => {
            format!("{method} {}", u.host_str().unwrap_or(&request.url))
        }
        Ok(u) => format!("{method} {}", u.path()),
        Err(_) => format!("{method} {}", request.url),
    }
}

impl Workspace {
    /// Replace the active environment's resolved `baseUrl` at the start of
    /// the imported URL with `{{baseUrl}}`, noting what was replaced.
    fn substitute_active_base_url(&self, c: CollectionId, import: &mut CurlImport) {
        let Some(open) = self.collection(c) else {
            return;
        };
        let ctx = VarContext::new(&open.collection, open.active_env.as_deref(), &open.runtime);
        if let Some((raw, _)) = ctx.lookup("baseUrl") {
            let base = ctx.interpolate(&raw).text;
            if let Some(notice) = substitute_base_url(&mut import.request, &base) {
                import.notices.push(notice);
            }
        }
    }

    /// New unsaved draft tab in `c` from `command`, named per R18, with the
    /// active environment's resolved `baseUrl` replaced by `{{baseUrl}}`. It
    /// becomes the active tab.
    pub fn new_draft_from_curl(
        &mut self,
        c: CollectionId,
        command: &str,
    ) -> Result<(TabId, Vec<CurlNotice>), CurlError> {
        let mut import = parse_curl(command)?;
        import.request.name = request_name(&import.request);
        self.substitute_active_base_url(c, &mut import);
        let tab = self.push_tab(c, None, None, import.request);
        Ok((tab, import.notices))
    }

    /// Replace the tab's method, url, params, headers, auth, body and settings
    /// from `command` (R18); name, `source`, asserts, captures, scripts, the
    /// location and `saved` stay, so the tab becomes dirty. A missing tab
    /// gives `Ok(vec![])`.
    pub fn replace_draft_from_curl(
        &mut self,
        tab: TabId,
        command: &str,
    ) -> Result<Vec<CurlNotice>, CurlError> {
        if self.tab(tab).is_none() {
            return Ok(Vec::new());
        }
        let mut import = parse_curl(command)?;
        if let Some(c) = self.tab(tab).map(|t| t.collection) {
            self.substitute_active_base_url(c, &mut import);
        }
        let parsed = import.request;
        if let Some(t) = self.tab_mut(tab) {
            let d = &mut t.draft;
            d.method = parsed.method;
            d.url = parsed.url;
            d.path_params = path_param_rows(&d.url, &d.path_params);
            d.params = parsed.params;
            d.headers = parsed.headers;
            d.auth = parsed.auth;
            d.body = parsed.body;
            d.settings = parsed.settings;
        }
        Ok(import.notices)
    }

    /// The tab's effective request as a cURL command with every variable
    /// resolved; a gRPC request as a `grpcurl` one. `None` for a missing tab or collection.
    pub fn copy_as_curl(&self, tab: TabId) -> Option<CurlCopy> {
        let t = self.tab(tab)?;
        let open = self.collection(t.collection)?;
        let location = t.effective_location();
        let env = open.active_env.as_deref();
        let (mut request, unresolved) = resolve_for_copy(
            &open.collection,
            &location,
            &t.draft,
            env,
            &open.runtime,
            &self.settings().http_settings(),
        );
        // The others wouldn't be sent either.
        if !t.ws.call.is_some_and(|kind| kind.client_streams()) {
            request.messages.truncate(1);
        }
        let has_secret = !SentMask::compute(
            &open.collection,
            &location,
            &t.draft,
            env,
            &open.runtime,
            None,
        )
        .is_empty();
        Some(CurlCopy {
            text: to_curl(&request),
            has_secret,
            unresolved,
        })
    }
}
