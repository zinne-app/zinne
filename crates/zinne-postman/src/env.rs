//! Postman environments and globals (R18).

use indexmap::IndexMap;
use serde_json::Value;
use zinne_core::fsops::slugify;

use crate::collection::enabled_variables;
use crate::{PostmanFile, ReportItem};

#[derive(Clone, Debug, PartialEq)]
pub struct PmEnvironment {
    pub name: String,
    /// slug, unique within one import
    pub file_name: String,
    pub vars: IndexMap<String, String>,
    pub marked_secret: Vec<String>,
}

/// The `values` list of an environment, or the file itself for a bare-array globals export.
fn values_of(file: &PostmanFile) -> Option<&Value> {
    match &file.json {
        Value::Array(_) => Some(&file.json),
        other => other.get("values"),
    }
}

fn map_values(file: &PostmanFile, scope: &str) -> (IndexMap<String, String>, Vec<ReportItem>) {
    let mut report = Vec::new();
    let vars = enabled_variables(values_of(file), |kind, message| {
        report.push(ReportItem {
            kind,
            item: Some(scope.to_string()),
            message,
            request: None,
        });
    });
    (vars, report)
}

/// R18: name is `name`, else the file stem without `.postman_environment`.
pub fn map_environment(file: &PostmanFile) -> (PmEnvironment, Vec<ReportItem>) {
    let name = file
        .json
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let stem = file
                .path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            stem.strip_suffix(".postman_environment")
                .unwrap_or(&stem)
                .to_string()
        });
    let (vars, report) = map_values(file, &format!("environment {name}"));
    // A `secret` value counts only if it survived as the enabled, winning entry.
    let mut marked_secret: Vec<String> = Vec::new();
    for entry in values_of(file)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let key = entry.get("key").and_then(Value::as_str);
        let enabled = entry.get("disabled").and_then(Value::as_bool) != Some(true)
            && entry.get("enabled").and_then(Value::as_bool) != Some(false);
        if let Some(key) = key
            && enabled
            && entry.get("type").and_then(Value::as_str) == Some("secret")
            && vars.contains_key(key)
            && !marked_secret.iter().any(|m| m == key)
        {
            marked_secret.push(key.to_string());
        }
    }
    let file_name = slugify(&name);
    (
        PmEnvironment {
            name,
            file_name,
            vars,
            marked_secret,
        },
        report,
    )
}

pub fn map_globals(file: &PostmanFile) -> (IndexMap<String, String>, Vec<ReportItem>) {
    map_values(file, "globals")
}
