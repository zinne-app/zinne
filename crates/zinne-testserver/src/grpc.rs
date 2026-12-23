//! A gRPC service with reflection, built on tonic so that it shares no code
//! with what it tests.

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::http;
use futures_util::{Stream, StreamExt as _, stream};
use tonic::body::Body;
use tonic::codec::CompressionEncoding;
use tonic::codegen::{BoxFuture, Service};
use tonic::metadata::{KeyAndValueRef, MetadataMap, MetadataValue};
use tonic::server::{Grpc, NamedService};
use tonic::{Code, Request, Response, Status, Streaming};
use tonic_prost::ProstCodec;
use tower::service_fn;

#[derive(Clone, PartialEq, prost::Message)]
pub struct Word {
    #[prost(string, tag = "1")]
    pub text: String,
    #[prost(int32, tag = "2")]
    pub count: i32,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Reply {
    #[prost(string, tag = "1")]
    pub text: String,
    #[prost(int32, tag = "2")]
    pub number: i32,
    #[prost(map = "string, string", tag = "3")]
    pub metadata: HashMap<String, String>,
}

/// Which reflection the server offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reflection {
    /// `v1`, for those who send `authorization` metadata only.
    Guarded,
    Both,
    Alpha,
    None,
}

/// The folder of the service's `.proto` files; `zinne/echo.proto` in it
/// describes the service.
pub fn proto_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("protos")
}

/// The service, at `/zinne.test.Echo/…`. Any other path is a method it
/// doesn't have.
pub fn routes(reflection: Reflection) -> Router {
    let files = protox::compile(["zinne/echo.proto"], [proto_dir()]).expect("our own protos");
    let builder = || {
        tonic_reflection::server::Builder::configure().register_file_descriptor_set(files.clone())
    };
    let v1 = || builder().build_v1().expect("our own protos");
    let alpha = || builder().build_v1alpha().expect("our own protos");
    let guard = |r: Request<()>| match r.metadata().get("authorization") {
        Some(_) => Ok(r),
        None => Err(Status::unauthenticated("who are you?")),
    };
    let routes = tonic::service::Routes::new(Echo);
    match reflection {
        Reflection::None => routes,
        Reflection::Both => routes.add_service(v1()).add_service(alpha()),
        Reflection::Alpha => routes.add_service(alpha()),
        Reflection::Guarded => routes.add_service(
            tonic::service::interceptor::InterceptedService::new(v1(), guard),
        ),
    }
    .into_axum_router()
}

#[derive(Clone)]
struct Echo;

impl NamedService for Echo {
    const NAME: &'static str = "zinne.test.Echo";
}

type Replies = Pin<Box<dyn Stream<Item = Result<Reply, Status>> + Send>>;

impl Service<http::Request<Body>> for Echo {
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = BoxFuture<Self::Response, Self::Error>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, req: http::Request<Body>) -> Self::Future {
        let mut grpc = Grpc::new(ProstCodec::<Reply, Word>::default())
            .send_compressed(CompressionEncoding::Gzip)
            .accept_compressed(CompressionEncoding::Gzip);
        Box::pin(async move {
            let method = req.uri().path().rsplit('/').next().unwrap_or_default();
            Ok(match method.to_owned().as_str() {
                "Say" => grpc.unary(service_fn(say), req).await,
                "Repeat" => grpc.server_streaming(service_fn(repeat), req).await,
                "Collect" => grpc.client_streaming(service_fn(collect), req).await,
                "Chat" => grpc.streaming(service_fn(chat), req).await,
                _ => Status::unimplemented("no such method").into_http(),
            })
        })
    }
}

/// `google.rpc.Status` with an `ErrorInfo` of reason `NO_WORD`.
const DETAILS: &[u8] = b"\x08\x05\x1a\x35\
    \x0a\x28type.googleapis.com/google.rpc.ErrorInfo\
    \x12\x09\x0a\x07NO_WORD";

fn fail() -> Status {
    let mut metadata = MetadataMap::new();
    metadata.insert("x-why", MetadataValue::from_static("because"));
    let details = axum::body::Bytes::from_static(DETAILS);
    Status::with_details_and_metadata(Code::NotFound, "no such word: ü, 100%", details, metadata)
}

async fn heed(word: &Word) -> Result<(), Status> {
    match word.text.as_str() {
        "fail" => Err(fail()),
        "slow" => std::future::pending().await,
        _ => Ok(()),
    }
}

fn reply(text: impl Into<String>, number: i32) -> Reply {
    Reply {
        text: text.into(),
        number,
        metadata: HashMap::new(),
    }
}

fn with_metadata<T>(body: T) -> Response<T> {
    let mut response = Response::new(body);
    let header = MetadataValue::from_static("early");
    response.metadata_mut().insert("x-header", header);
    response
}

async fn say(req: Request<Word>) -> Result<Response<Reply>, Status> {
    heed(req.get_ref()).await?;
    let metadata = req
        .metadata()
        .iter()
        .map(|kv| match kv {
            KeyAndValueRef::Ascii(k, v) => (k.to_string(), v.to_str().unwrap_or("?").to_string()),
            KeyAndValueRef::Binary(k, v) => {
                let bytes = v.to_bytes().unwrap_or_default();
                (k.to_string(), format!("{:?}", &bytes[..]))
            }
        })
        .collect();
    let word = req.into_inner();
    Ok(with_metadata(Reply {
        metadata,
        ..reply(word.text, word.count)
    }))
}

async fn repeat(req: Request<Word>) -> Result<Response<Replies>, Status> {
    let word = req.into_inner();
    let count = match word.count {
        -1 => i32::MAX,
        -2 => 2,
        n => n,
    };
    // An error, too, only after the replies before it.
    let text = word.text;
    let replies = stream::unfold(1, move |n| {
        let text = text.clone();
        async move {
            if n > count {
                if text == "fail" && n == count + 1 {
                    return Some((Err(fail()), n + 1));
                }
                if word.count == -2 {
                    std::future::pending::<()>().await;
                }
                return None;
            }
            if word.count < 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Some((Ok(reply(text, n)), n + 1))
        }
    });
    Ok(with_metadata(Box::pin(replies)))
}

async fn collect(req: Request<Streaming<Word>>) -> Result<Response<Reply>, Status> {
    let mut words = req.into_inner();
    let mut all = Vec::new();
    while let Some(word) = words.message().await? {
        heed(&word).await?;
        all.push(word.text);
    }
    Ok(with_metadata(reply(all.join(" "), all.len() as i32)))
}

async fn chat(req: Request<Streaming<Word>>) -> Result<Response<Replies>, Status> {
    let replies = stream::unfold((req.into_inner(), 1), |(mut words, n)| async move {
        let word = match words.next().await? {
            Ok(w) => w,
            Err(e) => return Some((Err(e), (words, n + 1))),
        };
        if word.text == "bye" {
            return None;
        }
        let answer = heed(&word).await.map(|()| reply(word.text, n));
        Some((answer, (words, n + 1)))
    });
    Ok(with_metadata(Box::pin(replies)))
}
