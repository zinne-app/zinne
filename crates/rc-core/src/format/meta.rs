//! Collection, folder, environment and secrets files <-> their models.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, Value};

use super::kv::{KvTable, from_tables};
use super::request::{FileAuth, FileScripts, from_toml};
use super::write::{Schema, reconcile, to_document};
use crate::error::FormatError;
use crate::model::{Auth, KeyValue, Scripts};

/// `collection.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct CollectionMeta {
    pub version: u32,
    pub name: String,
    pub vars: IndexMap<String, String>,
    pub headers: Vec<KeyValue>,
    /// Defaults to `Auth::None`: the collection is the end of the inherit chain.
    pub auth: Auth,
    pub scripts: Scripts,
}

/// `_folder.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderMeta {
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub scripts: Scripts,
    pub order: Vec<String>,
}

impl Default for FolderMeta {
    fn default() -> Self {
        Self {
            headers: Vec::new(),
            auth: Auth::Inherit,
            scripts: Scripts::default(),
            order: Vec::new(),
        }
    }
}

/// `environments/<name>.toml`; `name` is the file stem.
#[derive(Clone, Debug, PartialEq)]
pub struct Environment {
    pub name: String,
    pub vars: IndexMap<String, String>,
    pub secret_names: Vec<String>,
}

fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(default)]
struct FileCollection {
    version: u32,
    name: String,
    vars: IndexMap<String, String>,
    headers: KvTable,
    headers_disabled: KvTable,
    auth: Option<FileAuth>,
    script: FileScripts,
}

impl Default for FileCollection {
    fn default() -> Self {
        Self {
            version: one(),
            name: String::new(),
            vars: IndexMap::new(),
            headers: KvTable::new(),
            headers_disabled: KvTable::new(),
            auth: None,
            script: FileScripts::default(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct FileFolder {
    order: Vec<String>,
    headers: KvTable,
    headers_disabled: KvTable,
    auth: Option<FileAuth>,
    script: FileScripts,
}

/// `secrets` is declared first: TOML needs plain values before tables.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileEnvironment {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    vars: IndexMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileSecrets {
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    vars: IndexMap<String, String>,
}

/// Parse `collection.toml`. The version is returned as written; the caller
/// decides whether it is supported.
pub fn parse_collection(text: &str) -> Result<CollectionMeta, FormatError> {
    let f: FileCollection = from_toml(text)?;
    Ok(CollectionMeta {
        version: f.version,
        name: f.name,
        vars: f.vars,
        headers: from_tables(f.headers, f.headers_disabled),
        auth: f
            .auth
            .map(FileAuth::into_model)
            .transpose()?
            .unwrap_or(Auth::None),
        scripts: f.script.into_model(),
    })
}

pub fn parse_folder(text: &str) -> Result<FolderMeta, FormatError> {
    let f: FileFolder = from_toml(text)?;
    Ok(FolderMeta {
        headers: from_tables(f.headers, f.headers_disabled),
        auth: f
            .auth
            .map(FileAuth::into_model)
            .transpose()?
            .unwrap_or_default(),
        scripts: f.script.into_model(),
        order: f.order,
    })
}

/// Parse an environment file; `name` is the file stem.
pub fn parse_environment(name: &str, text: &str) -> Result<Environment, FormatError> {
    let f: FileEnvironment = from_toml(text)?;
    Ok(Environment {
        name: name.to_string(),
        vars: f.vars,
        secret_names: f.secrets,
    })
}

/// Parse a secrets file into its variables.
pub fn parse_secrets(text: &str) -> Result<IndexMap<String, String>, FormatError> {
    Ok(from_toml::<FileSecrets>(text)?.vars)
}

/// Write an environment file; with `existing`, only what changed is rewritten.
pub fn write_environment(env: &Environment, existing: Option<&str>) -> String {
    let fresh = to_document(&FileEnvironment {
        secrets: env.secret_names.clone(),
        vars: env.vars.clone(),
    });
    reconciled(fresh, existing, &EnvironmentSchema)
}

/// Write a secrets file; with `existing`, only what changed is rewritten.
pub fn write_secrets(vars: &IndexMap<String, String>, existing: Option<&str>) -> String {
    let fresh = to_document(&FileSecrets { vars: vars.clone() });
    reconciled(fresh, existing, &SecretsSchema)
}

fn reconciled(fresh: DocumentMut, existing: Option<&str>, schema: &dyn Schema) -> String {
    match existing.and_then(|text| text.parse::<DocumentMut>().ok()) {
        Some(mut doc) => {
            reconcile(&mut doc, &fresh, schema);
            doc.to_string()
        }
        None => fresh.to_string(),
    }
}

/// An absent or empty `vars` table / `secrets` list equals the model default;
/// every entry of `vars` means something.
fn is_empty_container(item: &Item) -> bool {
    match item {
        Item::Table(_) | Item::Value(Value::InlineTable(_)) => true,
        Item::Value(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

struct EnvironmentSchema;

impl Schema for EnvironmentSchema {
    fn owns(&self, path: &[&str], key: &str) -> bool {
        match path {
            [] => matches!(key, "vars" | "secrets"),
            _ => path == ["vars"],
        }
    }

    fn ordered(&self, path: &[&str]) -> bool {
        path == ["vars"]
    }

    fn is_default(&self, path: &[&str], _key: &str, item: &Item) -> bool {
        path.is_empty() && is_empty_container(item)
    }
}

struct SecretsSchema;

impl Schema for SecretsSchema {
    fn owns(&self, path: &[&str], key: &str) -> bool {
        match path {
            [] => key == "vars",
            _ => path == ["vars"],
        }
    }

    fn ordered(&self, path: &[&str]) -> bool {
        path == ["vars"]
    }

    fn is_default(&self, path: &[&str], _key: &str, item: &Item) -> bool {
        path.is_empty() && is_empty_container(item)
    }
}
