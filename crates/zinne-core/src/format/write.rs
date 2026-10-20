//! Format-preserving writes. A file kind serializes its model into a fresh,
//! canonical [`DocumentMut`] ([`to_document`]); when the file already exists,
//! [`reconcile`] applies only the semantic differences to the parsed original,
//! so comments, spacing, key order and unknown keys survive.

use serde::Serialize;
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

/// What a file kind's model knows about its TOML layout. Paths name the tables
/// leading to a key; elements of an array of tables share their array's path.
pub trait Schema {
    /// Whether the model owns `key` in the table at `path`. Keys the model does
    /// not own are never removed.
    fn owns(&self, path: &[&str], key: &str) -> bool;

    /// Whether `item` at `path`/`key` parses to the same model as the key being
    /// absent. For a table this answers for the table's presence alone; its
    /// owned children are checked separately.
    fn is_default(&self, path: &[&str], key: &str, item: &Item) -> bool;

    /// Whether key order in the table at `path` carries meaning (e.g. a list of
    /// headers stored as a table). Such tables are reordered to match `fresh`.
    fn ordered(&self, _path: &[&str]) -> bool {
        false
    }

    /// Whether the parser ignores `key` in `table` (at `path`) given its sibling
    /// values, e.g. a body `content` under a form body. Such stale keys are kept
    /// while nothing else in their table changes, and removed once it does.
    fn ignored(&self, _path: &[&str], _key: &str, _table: &dyn TableLike) -> bool {
        false
    }

    /// The meaning of `value` at `path`/`key`, used when comparing the target
    /// with `fresh`. Values that the parser reads alike (e.g. `8080` and `"8080"`
    /// in a table of string variables) should map to the same result, so an
    /// existing hand-typed value is kept while it still means the model value.
    fn canonical(&self, _path: &[&str], _key: &str, value: toml::Value) -> toml::Value {
        value
    }
}

/// Serialize `value` into a canonical document. Strings containing a newline
/// become multi-line strings (`'''` literals where possible).
pub fn to_document<T: Serialize>(value: &T) -> DocumentMut {
    let text = toml::to_string(value).expect("model serializes to TOML");
    let mut doc: DocumentMut = text.parse().expect("serializer output parses");
    multiline_strings(doc.as_item_mut());
    doc
}

/// Apply `fresh` onto `target`, touching only what differs semantically:
/// - equal keys are left alone (formatting and comments kept);
/// - differing values are replaced in place, keeping the key's and value's decor;
///   differing tables and arrays of tables (by index) are reconciled recursively;
/// - keys only in `fresh` are appended to their table, unless default-equivalent;
/// - owned keys only in `target` are removed unless default-equivalent; unknown
///   keys are kept. Keys the parser ignores ([`Schema::ignored`]) are kept too
///   while no value in their table changed. A table left empty by this is removed too, unless it carries
///   a comment;
/// - tables whose order matters ([`Schema::ordered`]) follow `fresh`'s order.
pub fn reconcile(target: &mut DocumentMut, fresh: &DocumentMut, schema: &dyn Schema) {
    reconcile_table(
        target.as_table_mut(),
        fresh.as_table(),
        &mut Vec::new(),
        schema,
    );
}

fn reconcile_table(
    target: &mut dyn TableLike,
    fresh: &dyn TableLike,
    path: &mut Vec<String>,
    schema: &dyn Schema,
) {
    let changed = fresh.iter().any(|(key, f)| match target.get(key) {
        Some(t) => plain(schema, path, key, t) != plain(schema, path, key, f),
        None => !item_is_default(schema, path, key, f),
    });
    for (key, f) in fresh.iter() {
        match target.get_mut(key) {
            Some(t) => reconcile_item(t, f, path, key, schema),
            None => {
                if !item_is_default(schema, path, key, f) {
                    target.insert(key, unpositioned(f.clone()));
                }
            }
        }
    }
    remove_extra(target, fresh, path, schema, !changed);
}

/// Prune the owned keys of `target` that `fresh` lacks. With `keep_ignored`,
/// keys the parser ignores stay.
fn remove_extra(
    target: &mut dyn TableLike,
    fresh: &dyn TableLike,
    path: &mut Vec<String>,
    schema: &dyn Schema,
    keep_ignored: bool,
) {
    let extra: Vec<String> = target
        .iter()
        .map(|(k, _)| k.to_string())
        .filter(|k| !fresh.contains_key(k) && owns(schema, path, k))
        .collect();
    for key in extra {
        if keep_ignored && schema.ignored(&as_strs(path), &key, &*target) {
            continue;
        }
        prune(target, &key, path, schema);
    }
}

fn reconcile_item(t: &mut Item, f: &Item, path: &mut Vec<String>, key: &str, schema: &dyn Schema) {
    let equal = plain(schema, path, key, t) == plain(schema, path, key, f);
    if let (Some(tt), Some(ft)) = (t.as_table_like_mut(), f.as_table_like()) {
        path.push(key.to_string());
        let ordered = schema.ordered(&as_strs(path));
        if !equal {
            reconcile_table(tt, ft, path, schema);
        }
        path.pop();
        if ordered {
            follow_order(t, ft);
        }
        return;
    }
    if equal {
        return;
    }
    if let (Item::ArrayOfTables(ta), Item::ArrayOfTables(fa)) = (&mut *t, f) {
        path.push(key.to_string());
        for (i, ft) in fa.iter().enumerate() {
            match ta.get_mut(i) {
                Some(tt) => reconcile_table(tt, ft, path, schema),
                None => ta.push(unpositioned_table(ft.clone())),
            }
        }
        path.pop();
        while ta.len() > fa.len() {
            ta.remove(ta.len() - 1);
        }
        return;
    }
    match (t, f) {
        (Item::Value(tv), Item::Value(fv)) => {
            let decor = tv.decor().clone();
            *tv = fv.clone();
            *tv.decor_mut() = decor;
        }
        // A value stays a value: its parent may be an inline table.
        (Item::Value(tv), f) => {
            if let Ok(mut fv) = f.clone().into_value() {
                *fv.decor_mut() = tv.decor().clone();
                *tv = fv;
            }
        }
        (t, f) => *t = unpositioned(f.clone()),
    }
}

/// An owned key exists only in the target: drop what is not default-equivalent.
fn prune(target: &mut dyn TableLike, key: &str, path: &mut Vec<String>, schema: &dyn Schema) {
    let Some(item) = target.get_mut(key) else {
        return;
    };
    let mut emptied = false;
    if let Some(table) = item.as_table_like_mut() {
        let was_empty = table.is_empty();
        path.push(key.to_string());
        remove_extra(table, &Table::new(), path, schema, false);
        path.pop();
        emptied = !was_empty && table.is_empty();
    }
    if (emptied && !has_comment(item)) || !item_is_default(schema, path, key, item) {
        target.remove(key);
    }
}

/// Tables cloned from `fresh` carry `fresh`'s document positions; clear them so
/// they render right after the table that precedes them in `target`.
fn unpositioned(mut item: Item) -> Item {
    match &mut item {
        Item::Table(t) => clear_positions(t),
        Item::ArrayOfTables(a) => a.iter_mut().for_each(clear_positions),
        _ => {}
    }
    item
}

fn unpositioned_table(mut t: Table) -> Table {
    clear_positions(&mut t);
    t
}

fn clear_positions(t: &mut Table) {
    t.set_position(None);
    for (_, item) in t.iter_mut() {
        match item {
            Item::Table(t) => clear_positions(t),
            Item::ArrayOfTables(a) => a.iter_mut().for_each(clear_positions),
            _ => {}
        }
    }
}

/// Reorder `t`'s keys to follow `fresh`; keys not in `fresh` go last.
fn follow_order(t: &mut Item, fresh: &dyn TableLike) {
    let rank = |k: &toml_edit::Key| {
        fresh
            .iter()
            .position(|(fk, _)| fk == k.get())
            .unwrap_or(usize::MAX)
    };
    let Some(table) = t.as_table_like() else {
        return;
    };
    let ranks: Vec<usize> = table
        .iter()
        .filter_map(|(k, _)| table.key(k).map(rank))
        .collect();
    if ranks.is_sorted() {
        return;
    }
    match t {
        Item::Table(table) => table.sort_values_by(|a, _, b, _| rank(a).cmp(&rank(b))),
        Item::Value(Value::InlineTable(table)) => {
            table.sort_values_by(|a, _, b, _| rank(a).cmp(&rank(b)))
        }
        _ => {}
    }
}

fn has_comment(item: &Item) -> bool {
    let decor = match item {
        Item::Table(t) => t.decor(),
        Item::Value(v) => v.decor(),
        _ => return false,
    };
    [decor.prefix(), decor.suffix()]
        .into_iter()
        .flatten()
        .any(|raw| raw.as_str().is_some_and(|s| s.contains('#')))
}

/// Default-equivalent: the schema says so, and for a table every owned child is.
fn item_is_default(schema: &dyn Schema, path: &mut Vec<String>, key: &str, item: &Item) -> bool {
    if !schema.is_default(&as_strs(path), key, item) {
        return false;
    }
    let Some(table) = item.as_table_like() else {
        return true;
    };
    path.push(key.to_string());
    let all = table
        .iter()
        .all(|(k, v)| !owns(schema, path, k) || item_is_default(schema, path, k, v));
    path.pop();
    all
}

fn owns(schema: &dyn Schema, path: &[String], key: &str) -> bool {
    schema.owns(&as_strs(path), key)
}

fn as_strs(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

/// The item's meaning, without formatting, as [`Schema::canonical`] sees it.
/// `path` leads to the table holding `key`.
fn plain(
    schema: &dyn Schema,
    path: &mut Vec<String>,
    key: &str,
    item: &Item,
) -> Option<toml::Value> {
    let value = match item {
        Item::None => return None,
        Item::Value(v) => plain_value(schema, path, key, v),
        Item::Table(t) => plain_table(schema, path, key, t),
        Item::ArrayOfTables(a) => toml::Value::Array(
            a.iter()
                .map(|t| plain_table(schema, path, key, t))
                .collect(),
        ),
    };
    Some(schema.canonical(&as_strs(path), key, value))
}

/// The table `t`, found at `path`/`key`; its children live at `path` + `key`.
fn plain_table(
    schema: &dyn Schema,
    path: &mut Vec<String>,
    key: &str,
    t: &dyn TableLike,
) -> toml::Value {
    path.push(key.to_string());
    let table = t
        .iter()
        .filter_map(|(k, v)| Some((k.to_string(), plain(schema, path, k, v)?)))
        .collect();
    path.pop();
    toml::Value::Table(table)
}

fn plain_value(schema: &dyn Schema, path: &mut Vec<String>, key: &str, v: &Value) -> toml::Value {
    match v {
        Value::String(s) => toml::Value::String(s.value().clone()),
        Value::Integer(i) => toml::Value::Integer(*i.value()),
        Value::Float(f) => toml::Value::Float(*f.value()),
        Value::Boolean(b) => toml::Value::Boolean(*b.value()),
        Value::Datetime(d) => toml::Value::Datetime(*d.value()),
        Value::Array(a) => toml::Value::Array(
            a.iter()
                .map(|e| plain_value(schema, path, key, e))
                .collect(),
        ),
        Value::InlineTable(t) => plain_table(schema, path, key, t),
    }
}

fn multiline_strings(item: &mut Item) {
    match item {
        Item::Value(v) => multiline_value(v),
        Item::Table(t) => t.iter_mut().for_each(|(_, i)| multiline_strings(i)),
        Item::ArrayOfTables(a) => a
            .iter_mut()
            .for_each(|t| t.iter_mut().for_each(|(_, i)| multiline_strings(i))),
        Item::None => {}
    }
}

fn multiline_value(v: &mut Value) {
    match v {
        Value::String(s) if s.value().contains('\n') => {
            let decor = s.decor().clone();
            *v = multiline(s.value());
            *v.decor_mut() = decor;
        }
        Value::Array(a) => a.iter_mut().for_each(multiline_value),
        Value::InlineTable(t) => t.iter_mut().for_each(|(_, v)| multiline_value(v)),
        _ => {}
    }
}

/// A multi-line string value: a `'''` literal when it can hold `s`, otherwise a
/// `"""` basic string. The newline after the opening quotes is dropped by TOML,
/// so the value is exactly `s`.
fn multiline(s: &str) -> Value {
    let literal_ok = !s.contains("'''")
        && !s.contains('\r')
        && s.chars().all(|c| c == '\n' || c == '\t' || !c.is_control());
    let repr = if literal_ok {
        format!("'''\n{s}'''")
    } else {
        format!("\"\"\"\n{}\"\"\"", escape_basic(s))
    };
    let doc: DocumentMut = format!("v = {repr}")
        .parse()
        .expect("multi-line string repr parses");
    doc["v"].as_value().expect("value").clone()
}

fn escape_basic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
