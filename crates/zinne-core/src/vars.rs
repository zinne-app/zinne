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
    /// A run-local value set by `pm.variables.set`.
    Local,
    /// A column of the current data-file row (data-driven runs).
    Data,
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

    /// The same context with `locals` as the highest-priority layer.
    pub fn with_locals(mut self, locals: &'a IndexMap<String, String>) -> Self {
        self.layers.insert(0, (locals, VarSource::Local));
        self
    }

    /// The same context with `data` (the current data-file row) just below
    /// `Local`, or on top when there is no `Local` layer yet. `with_locals`
    /// always inserts on top, so either call order gives Local, Data,
    /// RuntimeEnv, ….
    pub fn with_data(mut self, data: &'a IndexMap<String, String>) -> Self {
        let at = usize::from(
            self.layers
                .first()
                .is_some_and(|(_, source)| *source == VarSource::Local),
        );
        self.layers.insert(at, (data, VarSource::Data));
        self
    }

    /// Values of every name the active environment declares secret, from
    /// every layer that holds it (locals and data included), not only the one that
    /// wins: a script's scopes read layers the full priority skips
    /// (`pm.environment` skips the runtime collection set). Each value is
    /// interpolated; deduplicated in declaration order, then layer priority;
    /// empty values skipped.
    pub fn secret_values(&self) -> Vec<String> {
        let file_keys = self.secrets.into_iter().flat_map(|s| s.keys());
        let mut seen: Vec<&str> = Vec::new();
        let mut out: Vec<String> = Vec::new();
        for name in self.secret_names.iter().chain(file_keys) {
            if seen.contains(&name.as_str()) {
                continue;
            }
            seen.push(name);
            for (vars, _) in &self.layers {
                if let Some(raw) = vars.get(name.as_str()) {
                    let value = self.interpolate(raw).text;
                    if !value.is_empty() && !out.contains(&value) {
                        out.push(value);
                    }
                }
            }
        }
        out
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
        if let Some(value) = dynamic_value(name) {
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
        if let Some(value) = dynamic_value(name) {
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

/// Built-in dynamic variables, resolved at use time.
pub const DYNAMIC_NAMES: &[&str] = &[
    "$guid",
    "$randomUUID",
    "$timestamp",
    "$isoTimestamp",
    "$randomInt",
    "$randomAlphaNumeric",
    "$randomBoolean",
    "$randomIP",
    "$randomEmail",
    "$randomPassword",
];

const ALPHANUMERIC: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

pub fn dynamic_value(name: &str) -> Option<String> {
    match name {
        "$guid" | "$randomUUID" => Some(Uuid::new_v4().to_string()),
        "$timestamp" => Some(Utc::now().timestamp().to_string()),
        "$isoTimestamp" => Some(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)),
        "$randomInt" => Some((Uuid::new_v4().as_u128() % 1001).to_string()),
        "$randomAlphaNumeric" => {
            let b = Uuid::new_v4().as_bytes()[0] as usize;
            let set = b"abcdefghijklmnopqrstuvwxyz0123456789";
            Some((set[b % set.len()] as char).to_string())
        }
        "$randomBoolean" => Some((Uuid::new_v4().as_bytes()[0] & 1 == 0).to_string()),
        "$randomIP" => {
            let b = Uuid::new_v4();
            let b = b.as_bytes();
            Some(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]))
        }
        "$randomEmail" => {
            let n = Uuid::new_v4().as_u128() % 10_000;
            Some(format!("user{n}@example.com"))
        }
        "$randomPassword" => Some(password_from(
            *Uuid::new_v4().as_bytes(),
            *Uuid::new_v4().as_bytes(),
        )),
        _ => None,
    }
}

/// 15 chars of [`ALPHANUMERIC`] from the fully random bytes of two v4 UUIDs:
/// byte 6 holds the version nibble and byte 8 the variant bits, so both are
/// skipped (14 random bytes per UUID).
fn password_from(a: [u8; 16], b: [u8; 16]) -> String {
    let random = |u: [u8; 16]| {
        u.into_iter()
            .enumerate()
            .filter(|(i, _)| *i != 6 && *i != 8)
            .map(|(_, b)| b)
    };
    random(a)
        .chain(random(b))
        .take(15)
        .map(|b| ALPHANUMERIC[b as usize % ALPHANUMERIC.len()] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M2: byte 6 (version nibble) and byte 8 (variant bits) aren't random.
    #[test]
    fn password_skips_version_and_variant_bytes() {
        let mut u = [0u8; 16];
        u[6] = 1;
        u[8] = 2;
        assert_eq!(password_from(u, u), "a".repeat(15));
        let mut v = [0u8; 16];
        for (i, b) in v.iter_mut().enumerate() {
            *b = i as u8;
        }
        // Bytes 0-5, 7 and 9-15 of the first UUID, then byte 0 of the second.
        assert_eq!(password_from(v, [0u8; 16]), "abcdefhjklmnopa");
    }
}
