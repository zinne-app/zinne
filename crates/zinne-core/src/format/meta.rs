//! Collection, folder, environment and secrets files <-> their models.

use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use toml_edit::{DocumentMut, Item, TableLike, Value};

use super::kv::{KvTable, from_tables, to_tables};
use super::request::{FileAuth, FileScripts, RequestSchema, from_toml};
use super::write::{Schema, reconcile, to_document};
use crate::error::FormatError;
use crate::model::{Auth, KeyValue, Scripts};

/// `collection.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct CollectionMeta {
    pub version: u32,
    pub name: String,
    /// Environment names in display order. Names without a file are ignored and
    /// environments not listed come after, in file-name order.
    pub environments: Vec<String>,
    pub vars: IndexMap<String, String>,
    pub headers: Vec<KeyValue>,
    /// Defaults to `Auth::None`: the collection is the end of the inherit chain.
    pub auth: Auth,
    pub scripts: Scripts,
    /// `[[openapi]]` sources, in file order.
    pub openapi: Vec<OpenApiSource>,
}

/// One `[[openapi]]` table: a spec the collection's requests were imported from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenApiSource {
    pub name: String,
    pub source: String,
    pub snapshot: String,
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

/// Fields are in canonical file order: plain values before tables.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct FileCollection {
    version: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    environments: Vec<String>,
    #[serde(
        skip_serializing_if = "IndexMap::is_empty",
        deserialize_with = "scalar_vars"
    )]
    vars: IndexMap<String, String>,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    headers: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    headers_disabled: KvTable,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth: Option<FileAuth>,
    #[serde(skip_serializing_if = "FileScripts::is_empty")]
    script: FileScripts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    openapi: Vec<FileOpenApi>,
}

#[derive(Serialize, Deserialize)]
struct FileOpenApi {
    name: String,
    source: String,
    #[serde(default)]
    snapshot: String,
}

impl Default for FileCollection {
    fn default() -> Self {
        Self {
            version: one(),
            name: String::new(),
            environments: Vec::new(),
            vars: IndexMap::new(),
            headers: KvTable::new(),
            headers_disabled: KvTable::new(),
            auth: None,
            script: FileScripts::default(),
            openapi: Vec::new(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileFolder {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    order: Vec<String>,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    headers: KvTable,
    #[serde(skip_serializing_if = "KvTable::is_empty")]
    headers_disabled: KvTable,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth: Option<FileAuth>,
    #[serde(skip_serializing_if = "FileScripts::is_empty")]
    script: FileScripts,
}

/// `secrets` is declared first: TOML needs plain values before tables.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileEnvironment {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
    #[serde(
        skip_serializing_if = "IndexMap::is_empty",
        deserialize_with = "scalar_vars"
    )]
    vars: IndexMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct FileSecrets {
    #[serde(
        skip_serializing_if = "IndexMap::is_empty",
        deserialize_with = "scalar_vars"
    )]
    vars: IndexMap<String, String>,
}

/// The string a scalar `[vars]` value stands for: strings as they are; integers,
/// floats and booleans in their TOML form (`8080`, `1.5`, `true`). Arrays,
/// tables and datetimes have none.
fn var_string(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(_) | toml::Value::Float(_) | toml::Value::Boolean(_) => {
            Some(value.to_string())
        }
        toml::Value::Datetime(_) | toml::Value::Array(_) | toml::Value::Table(_) => None,
    }
}

/// Read a `[vars]` table, accepting any scalar value as its string form.
fn scalar_vars<'de, D: Deserializer<'de>>(d: D) -> Result<IndexMap<String, String>, D::Error> {
    IndexMap::<String, toml::Value>::deserialize(d)?
        .into_iter()
        .map(|(key, value)| match var_string(&value) {
            Some(s) => Ok((key, s)),
            None => Err(serde::de::Error::custom(format!(
                "var `{key}` must be a string, number or boolean, not {}",
                value.type_str()
            ))),
        })
        .collect()
}

/// Parse `collection.toml`. The version is returned as written; the caller
/// decides whether it is supported.
pub fn parse_collection(text: &str) -> Result<CollectionMeta, FormatError> {
    let f: FileCollection = from_toml(text)?;
    Ok(CollectionMeta {
        version: f.version,
        name: f.name,
        environments: f.environments,
        vars: f.vars,
        headers: from_tables(f.headers, f.headers_disabled),
        auth: f
            .auth
            .map(FileAuth::into_model)
            .transpose()?
            .unwrap_or(Auth::None),
        scripts: f.script.into_model(),
        openapi: f
            .openapi
            .into_iter()
            .map(|o| OpenApiSource {
                name: o.name,
                source: o.source,
                snapshot: o.snapshot,
            })
            .collect(),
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

/// Write `collection.toml`; with `existing`, only what changed is rewritten.
/// `version` is always written as `1`. Callers must pass `existing` text that
/// parses as TOML: unparseable text is replaced by the canonical layout.
/// `Collection::save_collection_meta` refuses such files.
pub fn write_collection(meta: &CollectionMeta, existing: Option<&str>) -> String {
    let (headers, headers_disabled) = to_tables(&meta.headers);
    let fresh = to_document(&FileCollection {
        version: 1,
        name: meta.name.clone(),
        environments: meta.environments.clone(),
        vars: meta.vars.clone(),
        headers,
        headers_disabled,
        // The collection ends the inherit chain: no `[auth]` means `Auth::None`.
        auth: match &meta.auth {
            Auth::None => None,
            Auth::Inherit => Some(FileAuth {
                kind: "inherit".to_string(),
                ..Default::default()
            }),
            a => FileAuth::from_model(a),
        },
        script: file_scripts(&meta.scripts),
        openapi: meta
            .openapi
            .iter()
            .map(|o| FileOpenApi {
                name: o.name.clone(),
                source: o.source.clone(),
                snapshot: o.snapshot.clone(),
            })
            .collect(),
    });
    reconciled(
        fresh,
        existing,
        &MetaSchema {
            root_keys: &[
                "name",
                "environments",
                "vars",
                "headers",
                "headers_disabled",
                "auth",
                "script",
                "openapi",
            ],
            default_auth: "none",
        },
    )
}

/// Write `_folder.toml`; with `existing`, only what changed is rewritten.
/// Callers must pass `existing` text that parses as TOML: unparseable text is
/// replaced by the canonical layout. `Collection::save_folder_meta` refuses such files.
pub fn write_folder(meta: &FolderMeta, existing: Option<&str>) -> String {
    let (headers, headers_disabled) = to_tables(&meta.headers);
    let fresh = to_document(&FileFolder {
        order: meta.order.clone(),
        headers,
        headers_disabled,
        auth: FileAuth::from_model(&meta.auth),
        script: file_scripts(&meta.scripts),
    });
    reconciled(
        fresh,
        existing,
        &MetaSchema {
            root_keys: &["order", "headers", "headers_disabled", "auth", "script"],
            default_auth: "inherit",
        },
    )
}

fn file_scripts(s: &Scripts) -> FileScripts {
    FileScripts {
        pre: s.pre.clone(),
        post: s.post.clone(),
    }
}

/// Write an environment file; with `existing`, only what changed is rewritten.
/// Callers must pass `existing` text that parses as TOML: unparseable text is
/// replaced by the canonical layout. `Collection::save_*` refuses such files.
pub fn write_environment(env: &Environment, existing: Option<&str>) -> String {
    let fresh = to_document(&FileEnvironment {
        secrets: env.secret_names.clone(),
        vars: env.vars.clone(),
    });
    reconciled(fresh, existing, &EnvironmentSchema)
}

/// Write a secrets file; with `existing`, only what changed is rewritten.
/// Callers must pass `existing` text that parses as TOML: unparseable text is
/// replaced by the canonical layout. `Collection::save_*` refuses such files.
pub fn write_secrets(vars: &IndexMap<String, String>, existing: Option<&str>) -> String {
    let fresh = to_document(&FileSecrets { vars: vars.clone() });
    reconciled(fresh, existing, &SecretsSchema)
}

/// Reconcile `fresh` onto `existing`. Callers must pass parseable `existing`
/// text: unparseable text yields `fresh` alone, losing the old content. The
/// `Collection::save_*` methods refuse to save over a malformed file.
fn reconciled(fresh: DocumentMut, existing: Option<&str>, schema: &dyn Schema) -> String {
    match existing.and_then(|text| text.parse::<DocumentMut>().ok()) {
        Some(mut doc) => {
            reconcile(&mut doc, &fresh, schema);
            doc.to_string()
        }
        None => fresh.to_string(),
    }
}

/// A scalar in `[vars]` means its string form, so a hand-typed `port = 8080`
/// equals the model's `"8080"` and is kept as written.
fn canonical_var(path: &[&str], value: toml::Value) -> toml::Value {
    match path {
        ["vars"] => var_string(&value).map_or(value, toml::Value::String),
        _ => value,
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
    fn canonical(&self, path: &[&str], _key: &str, value: toml::Value) -> toml::Value {
        canonical_var(path, value)
    }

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
    fn canonical(&self, path: &[&str], _key: &str, value: toml::Value) -> toml::Value {
        canonical_var(path, value)
    }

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

/// Layout of `collection.toml` and `_folder.toml`: a few root keys, then the
/// `[vars]`, header, `[auth]` and `[script]` tables, whose rules are the request
/// file's.
struct MetaSchema {
    /// The root keys the model owns; others (and `version`) are never removed.
    root_keys: &'static [&'static str],
    /// The `[auth] type` equal to the model default: `none` for a collection
    /// (the end of the inherit chain), `inherit` for a folder.
    default_auth: &'static str,
}

impl Schema for MetaSchema {
    fn canonical(&self, path: &[&str], _key: &str, value: toml::Value) -> toml::Value {
        canonical_var(path, value)
    }

    fn owns(&self, path: &[&str], key: &str) -> bool {
        match path {
            [] => self.root_keys.contains(&key),
            ["openapi"] => matches!(key, "name" | "source" | "snapshot"),
            _ => RequestSchema.owns(path, key),
        }
    }

    fn ordered(&self, path: &[&str]) -> bool {
        path == ["vars"] || RequestSchema.ordered(path)
    }

    fn ignored(&self, path: &[&str], key: &str, table: &dyn TableLike) -> bool {
        RequestSchema.ignored(path, key, table)
    }

    fn is_default(&self, path: &[&str], key: &str, item: &Item) -> bool {
        match (path, key) {
            ([], "name") => item.as_str() == Some(""),
            ([], _) => is_empty_container(item),
            (["vars"], _) => false,
            (["openapi"], "snapshot") => item.as_str() == Some(""),
            (["openapi"], _) => false,
            (["auth"], "type") => item.as_str().is_some_and(|s| {
                s == self.default_auth || (s.is_empty() && self.default_auth == "inherit")
            }),
            _ => RequestSchema.is_default(path, key, item),
        }
    }
}
