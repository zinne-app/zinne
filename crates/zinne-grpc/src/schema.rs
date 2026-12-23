//! The services a server has, and their messages to and from JSON.

use std::path::{Path, PathBuf};

use prost::Message as _;
use prost_reflect::prost_types::FileDescriptorProto;
use prost_reflect::{
    DescriptorPool, DynamicMessage, Kind, MessageDescriptor, MethodDescriptor, ReflectMessage as _,
    SerializeOptions, Value,
};

use crate::example::example;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    /// What the compiler said, with the file and line where it knows them.
    #[error("{0}")]
    Proto(String),
    #[error("the server's description of its services doesn't fit together: {0}")]
    Descriptors(String),
    #[error("the server answered the reflection request with something else: {0}")]
    Reflection(String),
    #[error("{0}")]
    Refused(String),
    /// The method, as it was asked for.
    #[error("there is no method {0}")]
    NoMethod(String),
    /// The message's type and what is wrong with the JSON.
    #[error("the message isn't a valid {name}: {error}")]
    Json { name: String, error: String },
    #[error("the answer isn't a valid {name}: {error}")]
    Answer { name: String, error: String },
}

/// Who sends how many messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CallKind {
    Unary,
    ServerStreaming,
    ClientStreaming,
    Bidirectional,
}

impl CallKind {
    pub fn label(self) -> &'static str {
        match self {
            CallKind::Unary => "Unary",
            CallKind::ServerStreaming => "Server streaming",
            CallKind::ClientStreaming => "Client streaming",
            CallKind::Bidirectional => "Bidirectional streaming",
        }
    }

    /// The caller sends any number of messages.
    pub fn client_streams(self) -> bool {
        matches!(self, CallKind::ClientStreaming | CallKind::Bidirectional)
    }

    /// The server sends any number of messages.
    pub fn server_streams(self) -> bool {
        matches!(self, CallKind::ServerStreaming | CallKind::Bidirectional)
    }
}

/// A service and its methods' names, for choosing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    /// With its package, e.g. `helloworld.Greeter`.
    pub name: String,
    pub methods: Vec<(String, CallKind)>,
}

/// The services of one server and every type they use.
#[derive(Clone, Debug)]
pub struct Schema {
    pool: DescriptorPool,
}

/// `pkg.Service/Method` in its parts. Also takes a leading `/`, and a dot in
/// place of the slash.
pub fn split_method(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let text = text.strip_prefix('/').unwrap_or(text);
    let (service, method) = text.split_once('/').or_else(|| text.rsplit_once('.'))?;
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
    };
    (ok(service) && ok(method)).then_some((service, method))
}

impl Schema {
    /// Compile `files`. An `import` is looked for in `imports`, then beside
    /// each file and in `root`.
    pub fn from_files(
        files: &[PathBuf],
        imports: &[PathBuf],
        root: &Path,
    ) -> Result<Schema, SchemaError> {
        // The compiler only says that a missing one isn't in any folder.
        for path in files.iter().chain(imports) {
            if let Err(e) = std::fs::metadata(path) {
                let path = path.strip_prefix(root).unwrap_or(path);
                let text = format!("{}: {e}", path.display());
                return Err(SchemaError::Proto(text));
            }
        }
        let mut includes: Vec<&Path> = imports.iter().map(PathBuf::as_path).collect();
        let mut beside: Vec<&Path> = files.iter().filter_map(|f| f.parent()).collect();
        beside.sort_by_key(|dir| dir.components().count());
        for dir in beside.into_iter().chain([root]) {
            // A file below a folder already there is named from that one;
            // two names for one file would define everything twice.
            if !includes.iter().any(|i| dir.starts_with(i)) {
                includes.push(dir);
            }
        }
        let proto = |e: protox::Error| SchemaError::Proto(proto_error(&e));
        let mut compiler = protox::Compiler::new(includes).map_err(proto)?;
        compiler.include_imports(true);
        compiler.open_files(files).map_err(proto)?;
        Ok(Schema {
            pool: compiler.descriptor_pool(),
        })
    }

    /// From descriptors in any order, each once.
    pub(crate) fn from_descriptors(files: Vec<FileDescriptorProto>) -> Result<Schema, SchemaError> {
        // Has Google's own types, which a server may leave out.
        let mut pool = DescriptorPool::global();
        let new = files
            .into_iter()
            .filter(|f| pool.get_file_by_name(f.name()).is_none())
            .collect::<Vec<_>>();
        pool.add_file_descriptor_protos(new)
            .map_err(|e| SchemaError::Descriptors(e.to_string()))?;
        Ok(Schema { pool })
    }

    /// The schema as an encoded `FileDescriptorSet`, which
    /// [`Schema::decode`] reads.
    pub fn encode(&self) -> Vec<u8> {
        self.pool.encode_to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<Schema, SchemaError> {
        DescriptorPool::decode(bytes)
            .map(|pool| Schema { pool })
            .map_err(|e| SchemaError::Descriptors(e.to_string()))
    }

    /// The services by name, without the reflection service itself.
    pub fn services(&self) -> Vec<Service> {
        let mut services: Vec<Service> = self
            .pool
            .services()
            .filter(|s| !s.full_name().starts_with("grpc.reflection."))
            .map(|s| Service {
                name: s.full_name().to_string(),
                methods: s
                    .methods()
                    .map(|m| (m.name().to_string(), kind_of(&m)))
                    .collect(),
            })
            .collect();
        services.sort_by(|a, b| a.name.cmp(&b.name));
        services
    }

    /// The method `name` (see [`split_method`]).
    pub fn method(&self, name: &str) -> Result<GrpcMethod, SchemaError> {
        let missing = || SchemaError::NoMethod(name.trim().to_string());
        let (service, method) = split_method(name).ok_or_else(missing)?;
        let service = self.pool.get_service_by_name(service).ok_or_else(missing)?;
        let method = service.methods().find(|m| m.name() == method);
        Ok(GrpcMethod(method.ok_or_else(missing)?))
    }

    pub(crate) fn pool(&self) -> &DescriptorPool {
        &self.pool
    }
}

fn kind_of(m: &MethodDescriptor) -> CallKind {
    match (m.is_client_streaming(), m.is_server_streaming()) {
        (false, false) => CallKind::Unary,
        (false, true) => CallKind::ServerStreaming,
        (true, false) => CallKind::ClientStreaming,
        (true, true) => CallKind::Bidirectional,
    }
}

/// The error and what caused it, on one line.
fn proto_error(e: &protox::Error) -> String {
    let mut text = e.to_string();
    if let Some(file) = e.file()
        && !text.contains(file)
    {
        text = format!("{file}: {text}");
    }
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        let c_text = c.to_string();
        if !text.contains(&c_text) {
            text.push_str(": ");
            text.push_str(&c_text);
        }
        cause = c.source();
    }
    text
}

/// A method and the messages it takes and gives.
#[derive(Clone, Debug, PartialEq)]
pub struct GrpcMethod(MethodDescriptor);

impl GrpcMethod {
    /// As a request file has it: `pkg.Service/Method`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.0.parent_service().full_name(), self.0.name())
    }

    pub fn kind(&self) -> CallKind {
        kind_of(&self.0)
    }

    pub fn input(&self) -> String {
        self.0.input().full_name().to_string()
    }

    pub fn output(&self) -> String {
        self.0.output().full_name().to_string()
    }

    /// A message to start from, every field in it.
    pub fn example(&self) -> String {
        example(&self.0.input())
    }

    /// Protobuf's JSON as the message this method takes; blank is a message
    /// with nothing in it.
    pub fn encode(&self, json: &str) -> Result<Vec<u8>, SchemaError> {
        let desc = self.0.input();
        if json.trim().is_empty() {
            return Ok(Vec::new());
        }
        let wrong = |e: serde_json::Error| SchemaError::Json {
            name: desc.full_name().to_string(),
            error: e.to_string(),
        };
        let mut from = serde_json::Deserializer::from_str(json);
        let message = DynamicMessage::deserialize(desc.clone(), &mut from).map_err(wrong)?;
        from.end().map_err(wrong)?;
        Ok(message.encode_to_vec())
    }

    /// A message this method gave, as JSON on one line.
    pub fn decode(&self, bytes: &[u8]) -> Result<String, SchemaError> {
        to_json(self.0.output(), bytes)
    }
}

/// Names as the `.proto` file has them, fields at their default value
/// included, so that a check can rely on them.
pub(crate) fn to_json(desc: MessageDescriptor, bytes: &[u8]) -> Result<String, SchemaError> {
    let name = desc.full_name().to_string();
    let wrong = |error: String| SchemaError::Answer {
        name: name.clone(),
        error,
    };
    let message = DynamicMessage::decode(desc.clone(), bytes).map_err(|e| wrong(e.to_string()))?;
    let options = SerializeOptions::new()
        .use_proto_field_name(true)
        .skip_default_fields(false);
    let write = |message: &DynamicMessage| {
        let mut out = Vec::new();
        message
            .serialize_with_options(&mut serde_json::Serializer::new(&mut out), &options)
            .map(|()| String::from_utf8(out).expect("serde_json writes UTF-8"))
    };
    match write(&message) {
        Ok(json) => Ok(json),
        // An `Any` of a type nobody described can't be written as JSON.
        Err(e) => {
            let mut types = Vec::new();
            unknown_types(&message, &mut types);
            if types.is_empty() {
                return Err(wrong(e.to_string()));
            }
            let pool = with_placeholders(desc.parent_pool(), &types);
            let desc = pool
                .get_message_by_name(desc.full_name())
                .expect("the pool only gained types");
            let message = DynamicMessage::decode(desc, bytes).map_err(|e| wrong(e.to_string()))?;
            write(&message).map_err(|e| wrong(e.to_string()))
        }
    }
}

/// The types of the `Any`s in `message` its pool doesn't have.
fn unknown_types(message: &DynamicMessage, out: &mut Vec<String>) {
    let pool = message.descriptor().parent_pool().clone();
    if message.descriptor().full_name() == "google.protobuf.Any" {
        let url = message.get_field_by_number(1);
        let bytes = message.get_field_by_number(2);
        let name = url
            .as_ref()
            .and_then(|u| u.as_str())
            .map_or("", |u| u.rsplit('/').next().unwrap_or(u));
        match pool.get_message_by_name(name) {
            None if !name.is_empty() && !out.iter().any(|t| t == name) => out.push(name.into()),
            None => {}
            // What it holds may hold more.
            Some(desc) => {
                if let Some(bytes) = bytes.as_ref().and_then(|b| b.as_bytes())
                    && let Ok(inner) = DynamicMessage::decode(desc, bytes.clone())
                {
                    unknown_types(&inner, out);
                }
            }
        }
        return;
    }
    for (_, value) in message.fields() {
        unknown_in_value(value, out);
    }
}

fn unknown_in_value(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Message(m) => unknown_types(m, out),
        Value::List(items) => items.iter().for_each(|v| unknown_in_value(v, out)),
        Value::Map(map) => map.values().for_each(|v| unknown_in_value(v, out)),
        _ => {}
    }
}

/// `pool` with an empty message for each of `types`, which then shows as its
/// type alone.
fn with_placeholders(pool: &DescriptorPool, types: &[String]) -> DescriptorPool {
    use prost_reflect::prost_types::DescriptorProto;
    let mut pool = pool.clone();
    for (ix, name) in types.iter().enumerate() {
        let (package, message) = name.rsplit_once('.').unwrap_or(("", name));
        let file = FileDescriptorProto {
            name: Some(format!("zinne/unknown/{ix}.proto")),
            package: Some(package.into()),
            message_type: vec![DescriptorProto {
                name: Some(message.into()),
                ..Default::default()
            }],
            syntax: Some("proto3".into()),
            ..Default::default()
        };
        // A name that can't be one stays unknown.
        let _ = pool.add_file_descriptor_proto(file);
    }
    pool
}

/// Whether `kind` is a message, and which.
pub(crate) fn message_of(kind: &Kind) -> Option<&MessageDescriptor> {
    kind.as_message()
}
