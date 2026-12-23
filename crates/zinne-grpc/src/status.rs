//! How a call ended: gRPC's status codes and the details of an error.

use prost::Message;
use prost_reflect::prost_types::Any;
use serde_json::{Value, json};

use crate::schema::{Schema, to_json};

/// The name of a status code, as gRPC writes it.
pub fn code_name(code: u16) -> Option<&'static str> {
    Some(match code {
        0 => "OK",
        1 => "CANCELLED",
        2 => "UNKNOWN",
        3 => "INVALID_ARGUMENT",
        4 => "DEADLINE_EXCEEDED",
        5 => "NOT_FOUND",
        6 => "ALREADY_EXISTS",
        7 => "PERMISSION_DENIED",
        8 => "RESOURCE_EXHAUSTED",
        9 => "FAILED_PRECONDITION",
        10 => "ABORTED",
        11 => "OUT_OF_RANGE",
        12 => "UNIMPLEMENTED",
        13 => "INTERNAL",
        14 => "UNAVAILABLE",
        15 => "DATA_LOSS",
        16 => "UNAUTHENTICATED",
        _ => return None,
    })
}

/// `google.rpc.Status`, sent in `grpc-status-details-bin`.
#[derive(Clone, PartialEq, Message)]
struct RpcStatus {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
    #[prost(message, repeated, tag = "3")]
    details: Vec<Any>,
}

/// Each detail as JSON, with its type under `@type`.
pub type ErrorDetails = Vec<Value>;

/// The standard details of `google/rpc/error_details.proto`, which few
/// servers describe although many send them.
const STANDARD: &str = include_str!("error_details.proto");

/// The details in a `grpc-status-details-bin` value, already decoded from
/// Base64. Types come from `schema`, or are the standard ones; another shows
/// as its name only.
pub fn error_details(schema: &Schema, bytes: &[u8]) -> ErrorDetails {
    let Ok(status) = RpcStatus::decode(bytes) else {
        return Vec::new();
    };
    let known = |name: &str| {
        schema.pool().get_message_by_name(name).or_else(|| {
            let file = protox::file::File::from_source("error_details.proto", STANDARD).ok()?;
            let mut pool = prost_reflect::DescriptorPool::global();
            pool.add_file_descriptor_proto(file.file_descriptor_proto().clone())
                .ok()?;
            pool.get_message_by_name(name)
        })
    };
    status
        .details
        .iter()
        .map(|any| {
            let name = any.type_url.rsplit('/').next().unwrap_or_default();
            let mut out = json!({ "@type": name });
            let fields = known(name)
                .and_then(|desc| to_json(desc, &any.value).ok())
                .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            match fields {
                Some(Value::Object(fields)) => {
                    out.as_object_mut().expect("made above").extend(fields)
                }
                // A type JSON has its own form for, such as a duration.
                Some(value) => out["value"] = value,
                None => {}
            }
            out
        })
        .collect()
}
