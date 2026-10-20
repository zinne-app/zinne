//! Secret-candidate detection (R19).

use indexmap::IndexMap;

use crate::PmEnvironment;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretScope {
    Environment(String),
    Collection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretReason {
    MarkedSecret,
    LooksSecret,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretCandidate {
    pub scope: SecretScope,
    pub name: String,
    pub reason: SecretReason,
    /// the user's choice
    pub secret: bool,
}

const SECRET_WORDS: [&str; 8] = [
    "token",
    "password",
    "passwd",
    "secret",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
];

/// R19: the lower-cased, alphanumerics-only name contains a secret word.
pub fn looks_secret(name: &str) -> bool {
    let key: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SECRET_WORDS.iter().any(|w| key.contains(w))
}

/// Candidates in order: each environment's vars in file order, then collection
/// vars, then globals (also `Collection` scope); `secret = true`.
pub fn secret_candidates(
    envs: &[PmEnvironment],
    collection_vars: &IndexMap<String, String>,
    globals: &IndexMap<String, String>,
) -> Vec<SecretCandidate> {
    let mut out = Vec::new();
    let mut push = |scope: SecretScope, name: &str, marked: bool| {
        let reason = if marked {
            SecretReason::MarkedSecret
        } else if looks_secret(name) {
            SecretReason::LooksSecret
        } else {
            return;
        };
        out.push(SecretCandidate {
            scope,
            name: name.to_string(),
            reason,
            secret: true,
        });
    };
    for env in envs {
        for name in env.vars.keys() {
            let marked = env.marked_secret.contains(name);
            push(SecretScope::Environment(env.name.clone()), name, marked);
        }
    }
    for name in collection_vars.keys() {
        push(SecretScope::Collection, name, false);
    }
    for name in globals.keys().filter(|n| !collection_vars.contains_key(*n)) {
        push(SecretScope::Collection, name, false);
    }
    out
}
