//! Per-field three-way merge of requests (spec §8c).
//!
//! base = generated from the old snapshot, ours = the user's file,
//! theirs = generated from the new spec.

use std::collections::HashMap;

use zinne_core::model::{ApiKeyLocation, Auth, Body, KeyValue, OAuth2Grant, PartValue, Request};
use zinne_core::path_params::{path_param_names, path_param_rows};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Method,
    Url,
    /// (name, nth occurrence of that name), case-sensitive.
    Param(String, usize),
    /// (name, nth occurrence), case-sensitive.
    PathParam(String, usize),
    /// (lower-cased name, nth occurrence); headers are case-insensitive.
    Header(String, usize),
    Body,
    Auth,
}

impl Field {
    pub fn label(&self) -> String {
        match self {
            Field::Name => "Name".into(),
            Field::Method => "Method".into(),
            Field::Url => "URL".into(),
            Field::Param(n, i) => format!("Query param `{n}`{}", nth_suffix(*i)),
            Field::PathParam(n, i) => format!("Path param `{n}`{}", nth_suffix(*i)),
            Field::Header(n, i) => format!("Header `{n}`{}", nth_suffix(*i)),
            Field::Body => "Body".into(),
            Field::Auth => "Auth".into(),
        }
    }
}

fn nth_suffix(i: usize) -> String {
    if i == 0 {
        String::new()
    } else {
        format!(" (#{})", i + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldOutcome {
    TakeTheirs,
    KeepOurs,
    Conflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pick {
    #[default]
    Mine,
    Spec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDiff {
    pub field: Field,
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
    pub outcome: FieldOutcome,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Merge {
    pub merged: Request,
    pub diffs: Vec<FieldDiff>,
}

/// Three-way decision for one value. `None` = absent. Returns the merged
/// value and the diff outcome (`None` when ours == theirs).
fn decide<T: PartialEq + Clone>(
    has_base: bool,
    base: Option<&T>,
    ours: Option<&T>,
    theirs: Option<&T>,
    pick: Pick,
) -> (Option<T>, Option<FieldOutcome>) {
    if ours == theirs {
        (ours.cloned(), None)
    } else if has_base && base == ours {
        (theirs.cloned(), Some(FieldOutcome::TakeTheirs))
    } else if has_base && base == theirs {
        (ours.cloned(), Some(FieldOutcome::KeepOurs))
    } else {
        let v = match pick {
            Pick::Mine => ours,
            Pick::Spec => theirs,
        };
        (v.cloned(), Some(FieldOutcome::Conflict))
    }
}

type Entry<'a> = (String, usize, &'a KeyValue);

/// Entries keyed by (name, nth occurrence), in list order.
fn keyed(list: &[KeyValue], fold: bool) -> Vec<Entry<'_>> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    list.iter()
        .map(|kv| {
            let key = if fold {
                kv.name.to_lowercase()
            } else {
                kv.name.clone()
            };
            let n = seen.entry(key.clone()).or_insert(0);
            let nth = *n;
            *n += 1;
            (key, nth, kv)
        })
        .collect()
}

fn find<'a>(l: &[Entry<'a>], k: &str, n: usize) -> Option<&'a KeyValue> {
    l.iter()
        .find(|(key, nth, _)| key == k && *nth == n)
        .map(|(_, _, kv)| *kv)
}

fn kv_value(kv: &KeyValue) -> (String, bool) {
    (kv.value.clone(), kv.enabled)
}

fn kv_display(v: &(String, bool)) -> String {
    if v.1 {
        v.0.clone()
    } else {
        format!("{} (disabled)", v.0)
    }
}

fn merge_list(
    base: Option<&[KeyValue]>,
    ours: &[KeyValue],
    theirs: &[KeyValue],
    fold: bool,
    make_field: fn(String, usize) -> Field,
    pick: &dyn Fn(&Field) -> Pick,
    diffs: &mut Vec<FieldDiff>,
) -> Vec<KeyValue> {
    let b_list = base.map(|b| keyed(b, fold)).unwrap_or_default();
    let o_list = keyed(ours, fold);
    let t_list = keyed(theirs, fold);
    let mut out = Vec::new();
    let mut step = |key: &str,
                    nth: usize,
                    o: Option<&KeyValue>,
                    t: Option<&KeyValue>,
                    out: &mut Vec<KeyValue>| {
        let b = find(&b_list, key, nth);
        let field = make_field(key.to_string(), nth);
        let (bv, ov, tv) = (b.map(kv_value), o.map(kv_value), t.map(kv_value));
        let (val, oc) = decide(
            base.is_some(),
            bv.as_ref(),
            ov.as_ref(),
            tv.as_ref(),
            pick(&field),
        );
        if let Some(outcome) = oc {
            diffs.push(FieldDiff {
                field,
                base: bv.as_ref().map(kv_display),
                ours: ov.as_ref().map(kv_display),
                theirs: tv.as_ref().map(kv_display),
                outcome,
            });
        }
        if let Some((value, enabled)) = val {
            // Ours' spelling of the name wins; a spec addition uses theirs'.
            let name = o.or(t).map(|k| k.name.clone()).unwrap_or_default();
            out.push(KeyValue {
                name,
                value,
                enabled,
            });
        }
    };

    for (key, nth, o) in &o_list {
        step(key, *nth, Some(o), find(&t_list, key, *nth), &mut out);
    }
    for (key, nth, t) in &t_list {
        if find(&o_list, key, *nth).is_none() {
            step(key, *nth, None, Some(t), &mut out);
        }
    }
    out
}

fn body_display(b: &Body) -> String {
    match b {
        Body::None => "none".into(),
        Body::Json(s) => format!("json: {s}"),
        Body::Text(s) => format!("text: {s}"),
        Body::Xml(s) => format!("xml: {s}"),
        Body::GraphQl(g) => format!("graphql: {}", g.payload()),
        Body::FormUrlEncoded(f) => format!(
            "form: {}",
            f.iter()
                .map(|kv| format!("{}={}", kv.name, kv_display(&kv_value(kv))))
                .collect::<Vec<_>>()
                .join("&")
        ),
        Body::Multipart(parts) => format!(
            "multipart: {}",
            parts
                .iter()
                .map(|p| {
                    let v = match &p.value {
                        PartValue::Text(t) => t.clone(),
                        PartValue::File(f) => format!("@{}", f.display()),
                    };
                    let off = if p.enabled { "" } else { " (disabled)" };
                    format!("{}={v}{off}", p.name)
                })
                .collect::<Vec<_>>()
                .join("; ")
        ),
        Body::File(p) => format!("file: {}", p.display()),
    }
}

fn auth_display(a: &Auth) -> String {
    match a {
        Auth::Inherit => "Inherit".into(),
        Auth::None => "None".into(),
        Auth::Bearer { token } => format!("Bearer {token}"),
        Auth::Basic { username, password } => format!("Basic {username}:{password}"),
        Auth::Digest { username, password } => format!("Digest {username}:{password}"),
        Auth::AwsSigV4(a) => format!(
            "AWS Signature id={} secret={} region={} service={}",
            a.access_key, a.secret_key, a.region, a.service
        ),
        Auth::OAuth2(o) => {
            let client_auth = match o.client_auth {
                zinne_core::model::ClientAuth::Basic => "basic",
                zinne_core::model::ClientAuth::Body => "body",
            };
            // The grant's own fields; never the password.
            let grant = match &o.grant {
                OAuth2Grant::ClientCredentials => String::new(),
                OAuth2Grant::AuthorizationCode {
                    auth_url,
                    redirect_uri,
                    pkce,
                } => format!(" auth_url={auth_url} redirect_uri={redirect_uri} pkce={pkce}"),
                OAuth2Grant::Password { username, .. } => format!(" username={username}"),
            };
            format!(
                "OAuth2 {} {} id={} secret={} scope={} ({client_auth}){grant}",
                o.grant.id(),
                o.token_url,
                o.client_id,
                o.client_secret,
                o.scope,
            )
        }
        Auth::ApiKey {
            key,
            value,
            location,
        } => {
            let loc = match location {
                ApiKeyLocation::Header => "header",
                ApiKeyLocation::Query => "query",
            };
            format!("ApiKey {key}={value} ({loc})")
        }
    }
}

/// Merge one whole-value field, recording a diff when ours and theirs differ.
fn merge_value<T: PartialEq + Clone>(
    field: Field,
    base: Option<&T>,
    ours: &T,
    theirs: &T,
    pick: &dyn Fn(&Field) -> Pick,
    show: impl Fn(&T) -> String,
    diffs: &mut Vec<FieldDiff>,
) -> T {
    let (val, oc) = decide(base.is_some(), base, Some(ours), Some(theirs), pick(&field));
    if let Some(outcome) = oc {
        diffs.push(FieldDiff {
            field,
            base: base.map(&show),
            ours: Some(show(ours)),
            theirs: Some(show(theirs)),
            outcome,
        });
    }
    val.unwrap_or_else(|| ours.clone())
}

/// `base` None = no common ancestor: every field where ours and theirs
/// differ is a conflict, including one-sided additions.
/// Asserts, captures, scripts, settings and `source` always come from ours.
pub fn merge(
    base: Option<&Request>,
    ours: &Request,
    theirs: &Request,
    pick: &dyn Fn(&Field) -> Pick,
) -> Merge {
    let mut diffs = Vec::new();
    let mut merged = ours.clone();

    merged.name = merge_value(
        Field::Name,
        base.map(|b| &b.name),
        &ours.name,
        &theirs.name,
        pick,
        |s| s.clone(),
        &mut diffs,
    );
    merged.method = merge_value(
        Field::Method,
        base.map(|b| &b.method),
        &ours.method,
        &theirs.method,
        pick,
        |m| m.as_str().to_string(),
        &mut diffs,
    );
    merged.url = merge_value(
        Field::Url,
        base.map(|b| &b.url),
        &ours.url,
        &theirs.url,
        pick,
        |s| s.clone(),
        &mut diffs,
    );
    merged.params = merge_list(
        base.map(|b| b.params.as_slice()),
        &ours.params,
        &theirs.params,
        false,
        Field::Param,
        pick,
        &mut diffs,
    );
    merged.path_params = merge_list(
        base.map(|b| b.path_params.as_slice()),
        &ours.path_params,
        &theirs.path_params,
        false,
        Field::PathParam,
        pick,
        &mut diffs,
    );
    // A picked URL and its list always agree.
    merged.path_params = path_param_rows(&merged.url, &merged.path_params);
    // A path param the picked URL can't contain is neither a conflict nor shown.
    let url_conflict = diffs
        .iter()
        .any(|d| d.field == Field::Url && d.outcome == FieldOutcome::Conflict);
    let allowed: Vec<String> = if url_conflict {
        let mut names = path_param_names(&ours.url);
        names.extend(path_param_names(&theirs.url));
        names
    } else {
        path_param_names(&merged.url)
    };
    diffs.retain(|d| match &d.field {
        Field::PathParam(name, _) => allowed.contains(name),
        _ => true,
    });
    merged.headers = merge_list(
        base.map(|b| b.headers.as_slice()),
        &ours.headers,
        &theirs.headers,
        true,
        Field::Header,
        pick,
        &mut diffs,
    );
    merged.body = merge_value(
        Field::Body,
        base.map(|b| &b.body),
        &ours.body,
        &theirs.body,
        pick,
        body_display,
        &mut diffs,
    );
    merged.auth = merge_value(
        Field::Auth,
        base.map(|b| &b.auth),
        &ours.auth,
        &theirs.auth,
        pick,
        auth_display,
        &mut diffs,
    );
    Merge { merged, diffs }
}

#[cfg(test)]
mod tests {
    use zinne_core::model::{ClientAuth, OAuth2};

    use super::*;

    fn oauth(grant: OAuth2Grant) -> Auth {
        Auth::OAuth2(OAuth2 {
            grant,
            token_url: "https://h/token".into(),
            client_id: "{{id}}".into(),
            client_secret: "{{secret}}".into(),
            scope: "read".into(),
            client_auth: ClientAuth::Basic,
        })
    }

    #[test]
    fn oauth2_display_per_grant() {
        assert_eq!(
            auth_display(&oauth(OAuth2Grant::ClientCredentials)),
            "OAuth2 client_credentials https://h/token id={{id}} secret={{secret}} scope=read (basic)"
        );
        assert_eq!(
            auth_display(&oauth(OAuth2Grant::AuthorizationCode {
                auth_url: "https://h/auth".into(),
                redirect_uri: String::new(),
                pkce: true,
            })),
            "OAuth2 authorization_code https://h/token id={{id}} secret={{secret}} scope=read \
             (basic) auth_url=https://h/auth redirect_uri= pkce=true"
        );
        let shown = auth_display(&oauth(OAuth2Grant::Password {
            username: "alice".into(),
            password: "pw-plain-1".into(),
        }));
        assert_eq!(
            shown,
            "OAuth2 password https://h/token id={{id}} secret={{secret}} scope=read (basic) \
             username=alice"
        );
        assert!(!shown.contains("pw-plain-1"));
    }
}
