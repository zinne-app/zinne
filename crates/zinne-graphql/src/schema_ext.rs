//! Questions the editor asks of a schema.

use std::collections::HashSet;

use zinne_core::graphql_schema::{Field, InputValue, Schema, Type, TypeKind, TypeRef};

use crate::parser::OperationKind;

pub fn root_type(schema: &Schema, kind: OperationKind) -> Option<&Type> {
    let name = match kind {
        OperationKind::Query => &schema.query_type.name,
        OperationKind::Mutation => &schema.mutation_type.as_ref()?.name,
        OperationKind::Subscription => &schema.subscription_type.as_ref()?.name,
    };
    schema.type_named(name)
}

/// Whether a field of this type has fields of its own.
pub fn is_composite(ty: &Type) -> bool {
    matches!(
        ty.kind,
        TypeKind::Object | TypeKind::Interface | TypeKind::Union
    )
}

pub fn is_input(ty: &Type) -> bool {
    matches!(
        ty.kind,
        TypeKind::Scalar | TypeKind::Enum | TypeKind::InputObject
    )
}

pub fn field<'s>(ty: &'s Type, name: &str) -> Option<&'s Field> {
    ty.fields.iter().find(|f| f.name == name)
}

pub fn input<'s>(list: &'s [InputValue], name: &str) -> Option<&'s InputValue> {
    list.iter().find(|v| v.name == name)
}

/// Must be given: not null and no default.
pub fn is_required(value: &InputValue) -> bool {
    matches!(value.ty, TypeRef::NonNull(_)) && value.default_value.is_none()
}

/// The object types a value of `ty` can be.
fn objects(ty: &Type) -> HashSet<&str> {
    match ty.kind {
        TypeKind::Object => HashSet::from([ty.name.as_str()]),
        _ => ty.possible_types.iter().map(|n| n.name.as_str()).collect(),
    }
}

/// Whether a value of type `a` can also be a `b`, so a fragment on `b` fits
/// in a selection of `a`.
pub fn overlap(a: &Type, b: &Type) -> bool {
    a.name == b.name || !objects(a).is_disjoint(&objects(b))
}

/// `(limit: Int = 10, after: ID!)`, or nothing without arguments.
pub fn arguments_text(args: &[InputValue]) -> String {
    if args.is_empty() {
        return String::new();
    }
    let args: Vec<String> = args.iter().map(input_text).collect();
    format!("({})", args.join(", "))
}

/// `limit: Int = 10`
pub fn input_text(value: &InputValue) -> String {
    match &value.default_value {
        Some(default) => format!("{}: {} = {default}", value.name, value.ty),
        None => format!("{}: {}", value.name, value.ty),
    }
}

/// The known name `name` is most likely a slip for.
pub fn nearest<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> Option<&'n str> {
    let most = (name.len() / 3).clamp(1, 3);
    known
        .map(|k| (distance(name, k), k))
        .filter(|(d, _)| *d <= most)
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// Edits between the two, ignoring case. Swapped neighbours are one edit.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_ascii_lowercase().chars().collect();
    let b: Vec<char> = b.to_ascii_lowercase().chars().collect();
    let mut rows: Vec<Vec<usize>> = vec![(0..=b.len()).collect()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let change = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut least = change.min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(rows[i - 2][j - 2] + 1);
            }
            row.push(least);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}
