//! A message with every field in it, to start writing from.

use prost_reflect::{FieldDescriptor, Kind, MessageDescriptor};
use serde_json::{Map, Value, json};

use crate::schema::message_of;

/// How deep messages in messages go.
const MAX_DEPTH: usize = 6;

/// And how many fields there are at most.
const MAX_FIELDS: usize = 400;

/// Indented JSON that is a valid `desc`.
pub(crate) fn example(desc: &MessageDescriptor) -> String {
    let mut left = MAX_FIELDS;
    let value = message(desc, &mut Vec::new(), &mut left).unwrap_or_else(|| json!({}));
    serde_json::to_string_pretty(&value).expect("a JSON value is JSON")
}

/// `None` where the message would go on inside itself, or can't have a
/// value made up for it.
fn message(desc: &MessageDescriptor, within: &mut Vec<String>, left: &mut usize) -> Option<Value> {
    let name = desc.full_name();
    match name {
        "google.protobuf.Timestamp" => return Some(json!("2026-01-01T00:00:00Z")),
        "google.protobuf.Duration" => return Some(json!("0s")),
        "google.protobuf.Struct" | "google.protobuf.Empty" => return Some(json!({})),
        "google.protobuf.ListValue" => return Some(json!([])),
        "google.protobuf.FieldMask" | "google.protobuf.StringValue" => return Some(json!("")),
        "google.protobuf.Value" => return Some(Value::Null),
        "google.protobuf.BytesValue" => return Some(json!("")),
        "google.protobuf.BoolValue" => return Some(json!(false)),
        "google.protobuf.Int64Value" | "google.protobuf.UInt64Value" => return Some(json!("0")),
        "google.protobuf.Int32Value"
        | "google.protobuf.UInt32Value"
        | "google.protobuf.FloatValue"
        | "google.protobuf.DoubleValue" => return Some(json!(0)),
        // It needs the name of a type.
        "google.protobuf.Any" => return None,
        _ => {}
    }
    if within.len() >= MAX_DEPTH || within.iter().any(|n| n == name) {
        return None;
    }
    within.push(name.to_string());
    let mut out = Map::new();
    let mut oneofs = Vec::new();
    // In the order they are written in, not numbered.
    let mut fields: Vec<FieldDescriptor> = desc.fields().collect();
    fields.sort_by_key(|f| f.path().last().copied());
    for field in fields {
        if *left == 0 {
            break;
        }
        // Only one field of a `oneof` can be there: the first.
        if let Some(oneof) = field.containing_oneof() {
            if oneofs.contains(&oneof.full_name().to_string()) {
                continue;
            }
            oneofs.push(oneof.full_name().to_string());
        }
        *left -= 1;
        if let Some(value) = field_value(&field, within, left) {
            out.insert(field.name().to_string(), value);
        }
    }
    within.pop();
    Some(Value::Object(out))
}

fn field_value(
    field: &FieldDescriptor,
    within: &mut Vec<String>,
    left: &mut usize,
) -> Option<Value> {
    if field.is_map() {
        let entry = field.kind();
        let entry = message_of(&entry)?;
        let key = match entry.map_entry_key_field().kind() {
            Kind::String => "key",
            Kind::Bool => "true",
            _ => "1",
        };
        let value = single(&entry.map_entry_value_field().kind(), within, left)?;
        return Some(json!({ key: value }));
    }
    let value = single(&field.kind(), within, left);
    if field.is_list() {
        return Some(Value::Array(value.into_iter().collect()));
    }
    value
}

fn single(kind: &Kind, within: &mut Vec<String>, left: &mut usize) -> Option<Value> {
    Some(match kind {
        Kind::Double | Kind::Float => json!(0.0),
        Kind::Int32 | Kind::Sint32 | Kind::Sfixed32 | Kind::Uint32 | Kind::Fixed32 => json!(0),
        // As text, which is how 64-bit numbers keep all their digits.
        Kind::Int64 | Kind::Sint64 | Kind::Sfixed64 | Kind::Uint64 | Kind::Fixed64 => json!("0"),
        Kind::Bool => json!(false),
        Kind::String | Kind::Bytes => json!(""),
        Kind::Enum(e) if e.full_name() == "google.protobuf.NullValue" => Value::Null,
        Kind::Enum(e) => json!(e.default_value().name()),
        Kind::Message(m) => return message(m, within, left),
    })
}
