//! Asking a server for its services by gRPC server reflection, one message
//! at a time; the caller carries them.

use std::collections::{HashSet, VecDeque};

use prost::Message;
use prost_reflect::prost_types::FileDescriptorProto;

use crate::schema::{Schema, SchemaError};

/// The method to call, the newest version first. A server that has only the
/// other one answers with "unimplemented".
pub const REFLECTION_METHODS: [&str; 2] = [
    "grpc.reflection.v1.ServerReflection/ServerReflectionInfo",
    "grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo",
];

/// Both versions have the same messages.
#[derive(Clone, PartialEq, Message)]
struct Request {
    #[prost(string, tag = "1")]
    host: String,
    #[prost(oneof = "Ask", tags = "3, 4, 7")]
    ask: Option<Ask>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum Ask {
    #[prost(string, tag = "3")]
    FileByFilename(String),
    #[prost(string, tag = "4")]
    FileContainingSymbol(String),
    #[prost(string, tag = "7")]
    ListServices(String),
}

#[derive(Clone, PartialEq, Message)]
struct Response {
    #[prost(oneof = "Answer", tags = "4, 6, 7")]
    answer: Option<Answer>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum Answer {
    #[prost(message, tag = "4")]
    Files(Files),
    #[prost(message, tag = "6")]
    Services(Services),
    #[prost(message, tag = "7")]
    Error(Refusal),
}

#[derive(Clone, PartialEq, Message)]
struct Files {
    #[prost(bytes = "vec", repeated, tag = "1")]
    files: Vec<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
struct Services {
    #[prost(message, repeated, tag = "1")]
    services: Vec<Named>,
}

#[derive(Clone, PartialEq, Message)]
struct Named {
    #[prost(string, tag = "1")]
    name: String,
}

#[derive(Clone, PartialEq, Message)]
struct Refusal {
    #[prost(int32, tag = "1")]
    code: i32,
    #[prost(string, tag = "2")]
    message: String,
}

/// One round of questions. Send [`Reflection::next`]'s message, hand its one
/// answer to [`Reflection::answer`], until there is no next.
#[derive(Debug)]
pub struct Reflection {
    asks: VecDeque<Ask>,
    /// The files and services asked for already.
    asked: HashSet<String>,
    files: Vec<FileDescriptorProto>,
    have: HashSet<String>,
    /// The first thing the server wouldn't tell.
    refused: Option<String>,
}

impl Default for Reflection {
    fn default() -> Self {
        Reflection {
            asks: VecDeque::from([Ask::ListServices(String::new())]),
            asked: HashSet::new(),
            files: Vec::new(),
            have: HashSet::new(),
            refused: None,
        }
    }
}

impl Reflection {
    /// The next message to send, encoded.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            let ask = self.asks.pop_front()?;
            // It may have come with another file meanwhile.
            if let Ask::FileByFilename(name) = &ask
                && self.have.contains(name)
            {
                continue;
            }
            let request = Request {
                host: String::new(),
                ask: Some(ask),
            };
            return Some(request.encode_to_vec());
        }
    }

    pub fn answer(&mut self, bytes: &[u8]) -> Result<(), SchemaError> {
        let bad = |e: prost::DecodeError| SchemaError::Reflection(e.to_string());
        match Response::decode(bytes).map_err(bad)?.answer {
            Some(Answer::Services(list)) => {
                for service in list.services {
                    if self.asked.insert(format!("service {}", service.name)) {
                        self.asks.push_back(Ask::FileContainingSymbol(service.name));
                    }
                }
            }
            Some(Answer::Files(list)) => {
                for file in list.files {
                    let file = FileDescriptorProto::decode(file.as_slice()).map_err(bad)?;
                    if !self.have.insert(file.name().to_string()) {
                        continue;
                    }
                    for needs in &file.dependency {
                        if self.asked.insert(format!("file {needs}")) {
                            self.asks.push_back(Ask::FileByFilename(needs.clone()));
                        }
                    }
                    self.files.push(file);
                }
            }
            // One service less; whatever needs a missing file says so later.
            Some(Answer::Error(e)) => {
                self.refused.get_or_insert(e.message);
            }
            None => return Err(SchemaError::Reflection("an empty answer".into())),
        }
        Ok(())
    }

    /// What the answers add up to.
    pub fn finish(self) -> Result<Schema, SchemaError> {
        if let Some(why) = self.refused.as_ref().filter(|_| self.files.is_empty()) {
            return Err(SchemaError::Refused(why.clone()));
        }
        let refused = self.refused;
        Schema::from_descriptors(self.files).map_err(|e| match refused {
            Some(why) => SchemaError::Refused(format!("{e} (the server said: {why})")),
            None => e,
        })
    }
}
