//! What the environment menu shows of the active environment: each
//! variable's current value, secrets masked, runtime values marked.

use zinne_core::vars::{VarContext, VarSource};
use zinne_workspace::sent_mask::MASK;
use zinne_workspace::workspace::OpenCollection;

/// The most variables listed; the rest are counted in `more`.
const MAX_ROWS: usize = 12;
/// The longest value shown, in characters, ellipsis included.
const MAX_VALUE: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct PreviewVar {
    pub name: String,
    pub shown: String,
    /// The value was set at runtime (a capture or a script), not in the file.
    pub runtime: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnvPreview {
    /// "local · 3 variables" or "No environment".
    pub title: String,
    pub vars: Vec<PreviewVar>,
    /// Variables beyond the ones listed.
    pub more: usize,
    /// Any runtime value exists for the active environment or the collection.
    pub has_runtime: bool,
}

/// The preview of `open`'s active environment.
pub fn env_preview(open: &OpenCollection) -> EnvPreview {
    let runtime = &open.runtime;
    let active = open.active_env.as_deref();
    let env_runtime = active.and_then(|a| runtime.env.get(a));
    let has_runtime =
        !runtime.collection.is_empty() || env_runtime.is_some_and(|vars| !vars.is_empty());
    let Some(env) = active.and_then(|a| open.collection.environments.iter().find(|e| e.name == a))
    else {
        return EnvPreview {
            title: "No environment".to_string(),
            vars: Vec::new(),
            more: 0,
            has_runtime,
        };
    };
    let mut names: Vec<&str> = env.vars.keys().map(String::as_str).collect();
    let extra = env.secret_names.iter().map(String::as_str).chain(
        env_runtime
            .into_iter()
            .flat_map(|v| v.keys().map(String::as_str)),
    );
    for name in extra {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let vars = VarContext::new(&open.collection, active, runtime);
    let total = names.len();
    let rows = names
        .into_iter()
        .take(MAX_ROWS)
        .map(|name| {
            let found = vars.lookup(name);
            let runtime = matches!(found, Some((_, VarSource::RuntimeEnv)));
            let shown = if vars.is_secret(name) {
                MASK.to_string()
            } else {
                cut(&found.map(|(value, _)| value).unwrap_or_default())
            };
            PreviewVar {
                name: name.to_string(),
                shown,
                runtime,
            }
        })
        .collect();
    let noun = if total == 1 { "variable" } else { "variables" };
    EnvPreview {
        title: format!("{} · {total} {noun}", env.name),
        vars: rows,
        more: total.saturating_sub(MAX_ROWS),
        has_runtime,
    }
}

/// `value`, cut to [`MAX_VALUE`] characters with an ellipsis.
fn cut(value: &str) -> String {
    if value.chars().count() <= MAX_VALUE {
        return value.to_string();
    }
    let mut out: String = value.chars().take(MAX_VALUE - 1).collect();
    out.push('…');
    out
}
