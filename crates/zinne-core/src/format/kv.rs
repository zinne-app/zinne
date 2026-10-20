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

/// Inverse of [`from_tables`]: entries grouped by name in first-seen order,
/// repeated names becoming arrays.
pub(crate) fn to_tables(entries: &[KeyValue]) -> (KvTable, KvTable) {
    let mut tables: [IndexMap<String, Vec<String>>; 2] = Default::default();
    for kv in entries {
        tables[usize::from(!kv.enabled)]
            .entry(kv.name.clone())
            .or_default()
            .push(kv.value.clone());
    }
    let [enabled, disabled] = tables.map(|t| {
        t.into_iter()
            .map(|(name, mut values)| {
                let v = if values.len() == 1 {
                    OneOrMany::One(values.remove(0))
                } else {
                    OneOrMany::Many(values)
                };
                (name, v)
            })
            .collect()
    });
    (enabled, disabled)
}
