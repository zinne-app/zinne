//! gRPC's messages without its transport: services described by `.proto`
//! files or by a server's reflection, and their messages as JSON.

mod example;
mod reflect;
mod schema;
mod status;

pub use reflect::{REFLECTION_METHODS, Reflection};
pub use schema::{CallKind, GrpcMethod, Schema, SchemaError, Service, split_method};
pub use status::{ErrorDetails, code_name, error_details};
