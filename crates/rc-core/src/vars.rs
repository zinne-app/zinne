//! Variable precedence and `{{name}}` interpolation.

use std::collections::HashMap;
use std::ops::Range;

use chrono::{SecondsFormat, Utc};
use indexmap::IndexMap;
use uuid::Uuid;

use crate::collection::Collection;
use crate::runtime::RuntimeVars;

/// Expanding variable values nests at most this deep.
const MAX_DEPTH: usize = 10;

/// Cap on one expansion's length. A cycle with fan-out would otherwise grow
/// exponentially in output size even though the depth is bounded.
const MAX_LEN: usize = 1 << 20;

/// Which layer a variable came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarSource {
    RuntimeEnv,
    RuntimeCollection,
    Secret,
    Environment,
    Collection,
    Dynamic,
}

/// Result of interpolation: the text and the names that could not be resolved
/// (unique, in order of first appearance).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interpolated {
    pub text: String,
    pub unresolved: Vec<String>,
}

type Layer<'a> = (&'a IndexMap<String, String>, VarSource);

/// The variable layers for one active environment, highest priority first.
pub struct VarContext<'a> {
    layers: Vec<Layer<'a>>,
    /// The active environment's secret names: its `secrets = [..]`.
    secret_names: &'a [String],
    /// The active environment's secrets file.
    secrets: Option<&'a IndexMap<String, String>>,
}

/// An expanded piece of text plus what was found while expanding it.
struct Expansion {
    text: String,
    unresolved: Vec<String>,
    /// Contains dynamic values, so it must not be reused from the cache.
    volatile: bool,
}

type Cache = HashMap<(String, usize), Expansion>;

impl<'a> VarContext<'a> {
    pub fn new(collection: &'a Collection, env: Option<&str>, runtime: &'a RuntimeVars) -> Self {
        let mut layers: Vec<Layer<'a>> = Vec::with_capacity(5);
        let env_name = env;
        let mut secret_names: &'a [String] = &[];
        let mut secrets = None;
        if let Some(vars) = env_name.and_then(|e| runtime.env_vars(e)) {
            layers.push((vars, VarSource::RuntimeEnv));
        }
        layers.push((&runtime.collection, VarSource::RuntimeCollection));
        if let Some(e) = env_name {
            if let Some(vars) = collection.secrets.get(e) {
                layers.push((vars, VarSource::Secret));
                secrets = Some(vars);
            }
            if let Some(environment) = collection.environments.iter().find(|x| x.name == e) {
                layers.push((&environment.vars, VarSource::Environment));
                secret_names = &environment.secret_names;
            }
        }
        layers.push((&collection.meta.vars, VarSource::Collection));
        VarContext {
            layers,
            secret_names,
            secrets,
        }
    }

    /// Whether the active environment declares `name` secret (listed in its
    /// `secrets = [..]` or present in its secrets file), whichever layer
    /// resolves it: a captured runtime value of a secret is still a secret.
    pub fn is_secret(&self, name: &str) -> bool {
        self.secret_names.iter().any(|n| n == name)
            || self.secrets.is_some_and(|s| s.contains_key(name))
    }

    /// Raw (unexpanded) value of `name` and the layer it came from.
    pub fn lookup(&self, name: &str) -> Option<(String, VarSource)> {
        if let Some(value) = dynamic(name) {
            return Some((value, VarSource::Dynamic));
        }
        self.layers
            .iter()
            .find_map(|(vars, source)| vars.get(name).map(|v| (v.clone(), *source)))
    }

    /// Replace every `{{name}}` with its value, expanding values recursively.
    /// Unknown names stay literal and are reported.
    pub fn interpolate(&self, input: &str) -> Interpolated {
        let mut cache = Cache::new();
        let e = self.expand(input, 0, &mut cache);
        Interpolated {
            text: e.text,
            unresolved: e.unresolved,
        }
    }

    fn expand(&self, input: &str, depth: usize, cache: &mut Cache) -> Expansion {
        let mut out = Expansion {
            text: String::with_capacity(input.len()),
            unresolved: Vec::new(),
            volatile: false,
        };
        let mut copied = 0;
        let mut from = 0;
        while let Some((range, name)) = next_ref(input, from) {
            out.text.push_str(&input[copied..range.start]);
            let literal = &input[range.clone()];
            let expanded = if out.text.len() >= MAX_LEN {
                None
            } else {
                self.expand_name(&name, depth, cache)
            };
            match expanded {
                Some(e) => {
                    out.text.push_str(&e.text);
                    out.volatile |= e.volatile;
                    merge(&mut out.unresolved, &e.unresolved);
                }
                None => {
                    out.text.push_str(literal);
                    merge(&mut out.unresolved, &[name]);
                }
            }
            copied = range.end;
            from = range.end;
        }
        out.text.push_str(&input[copied..]);
        out
    }

    /// `None` when the name is unknown or the depth limit is reached.
    /// Returns a copy so the cache can keep its entry.
    fn expand_name(&self, name: &str, depth: usize, cache: &mut Cache) -> Option<Expansion> {
        if depth >= MAX_DEPTH {
            return None;
        }
        if let Some(value) = dynamic(name) {
            return Some(Expansion {
                text: value,
                unresolved: Vec::new(),
                volatile: true,
            });
        }
        let key = (name.to_string(), depth);
        if let Some(hit) = cache.get(&key) {
            return Some(Expansion {
                text: hit.text.clone(),
                unresolved: hit.unresolved.clone(),
                volatile: false,
            });
        }
        let raw = self
            .layers
            .iter()
            .find_map(|(vars, _)| vars.get(name))?
            .as_str();
        let e = self.expand(raw, depth + 1, cache);
        if !e.volatile {
            cache.insert(
                key,
                Expansion {
                    text: e.text.clone(),
                    unresolved: e.unresolved.clone(),
                    volatile: false,
                },
            );
        }
        Some(e)
    }
}

/// The next `{{name}}` reference in `input` at or after byte `from`: its byte
/// range and trimmed name. Unclosed `{{`, empty names and `{{{a}}}`-style
/// text are not references (the latter is rescanned one brace later).
fn next_ref(input: &str, mut from: usize) -> Option<(Range<usize>, String)> {
    loop {
        let start = from + input[from..].find("{{")?;
        let after = &input[start + 2..];
        let end = after.find("}}")?;
        if after[..end].contains('{') {
            from = start + 1;
            continue;
        }
        let name = after[..end].trim();
        let stop = start + 2 + end + 2;
        if name.is_empty() {
            from = stop;
            continue;
        }
        return Some((start..stop, name.to_string()));
    }
}

/// Every `{{name}}` reference in `text`, with its byte range, in order.
pub fn var_refs(text: &str) -> Vec<(Range<usize>, String)> {
    let mut refs = Vec::new();
    let mut from = 0;
    while let Some((range, name)) = next_ref(text, from) {
        from = range.end;
        refs.push((range, name));
    }
    refs
}

fn merge(into: &mut Vec<String>, names: &[String]) {
    for n in names {
        if !into.contains(n) {
            into.push(n.clone());
        }
    }
}

fn dynamic(name: &str) -> Option<String> {
    match name {
        "$guid" => Some(Uuid::new_v4().to_string()),
        "$timestamp" => Some(Utc::now().timestamp().to_string()),
        "$isoTimestamp" => Some(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)),
        "$randomInt" => Some((Uuid::new_v4().as_u128() % 1001).to_string()),
        _ => None,
    }
}
