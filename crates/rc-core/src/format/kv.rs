//! `(enabled table, disabled table)` <-> `Vec<KeyValue>`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::model::KeyValue;

/// A table value: one string, or several strings meaning repeated entries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

pub(crate) type KvTable = IndexMap<String, OneOrMany>;

/// Enabled entries first, then disabled ones, each in file order.
pub(crate) fn from_tables(enabled: KvTable, disabled: KvTable) -> Vec<KeyValue> {
    let mut out = Vec::new();
    for (table, on) in [(enabled, true), (disabled, false)] {
        for (name, v) in table {
            let values = match v {
                OneOrMany::One(s) => vec![s],
                OneOrMany::Many(v) => v,
            };
            out.extend(values.into_iter().map(|value| KeyValue {
                name: name.clone(),
                value,
                enabled: on,
            }));
        }
    }
    out
}
