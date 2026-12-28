//! gRPC, for every call in the definition.

use std::pin::Pin;
use std::sync::Arc;

use bytes::{Buf as _, BufMut as _, Bytes};
use futures_util::Stream;
use http::request::Parts;
use prost_reflect::ServiceDescriptor;
use tonic::body::Body;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::server::{Grpc, ServerStreamingService, UnaryService};
use tonic::{Request, Response, Status};

use crate::budget::{Counted, Held};
use crate::core::{self, Core};
use crate::listen::MAX_REQUEST;

type BoxFuture<T> = Pin<Box<dyn Future<Output = Result<Response<T>, Status>> + Send>>;

/// Whether a request is one of gRPC, or wants to be.
pub(crate) fn is_grpc(request: &Parts) -> bool {
    let content = request.headers.get(http::header::CONTENT_TYPE);
    content.is_some_and(|content| content.as_bytes().starts_with(b"application/grpc"))
}

/// Answers a request whose sender may call.
pub(crate) async fn answer(
    parts: Parts,
    body: Counted,
    service: &ServiceDescriptor,
    core: Core,
) -> http::Response<Body> {
    let content = parts.headers.get(http::header::CONTENT_TYPE);
    let content = content.map(http::HeaderValue::as_bytes);
    if !matches!(
        content,
        Some(b"application/grpc" | b"application/grpc+proto")
    ) {
        return Status::unimplemented("only application/grpc+proto works here").into_http();
    }
    let path = parts.uri.path().strip_prefix('/');
    let named = path.and_then(|path| path.split_once('/'));
    let method = named.filter(|(name, _)| *name == service.full_name());
    let method = method.and_then(|(_, name)| service.methods().find(|it| it.name() == name));
    let Some(method) = method else {
        // It does not repeat the path, because a long one would not fit in the header.
        let message = format!("only the methods of {} work here", service.full_name());
        return Status::unimplemented(message).into_http();
    };
    let call = Call {
        core,
        method: method.name().to_owned(),
        held: Arc::clone(&body.held),
    };
    let request = http::Request::from_parts(parts, body);
    let mut grpc = Grpc::new(Octets).max_decoding_message_size(MAX_REQUEST);
    if method.is_server_streaming() {
        grpc.server_streaming(call, request).await
    } else {
        grpc.unary(call, request).await
    }
}

struct Call {
    core: Core,
    method: String,
    held: Arc<Held>,
}

impl Call {
    /// What to ask, and whom.
    fn prepare(&self, request: Request<Bytes>) -> (Core, String, core::Request) {
        let request = core::Request {
            message: request.into_inner(),
            held: Arc::clone(&self.held),
        };
        (self.core.clone(), self.method.clone(), request)
    }
}

impl UnaryService<Bytes> for Call {
    type Response = Vec<u8>;
    type Future = BoxFuture<Vec<u8>>;

    fn call(&mut self, request: Request<Bytes>) -> Self::Future {
        let (core, method, request) = self.prepare(request);
        Box::pin(async move {
            let answer = core.call(&method, request).await?;
            Ok(Response::new(answer))
        })
    }
}

impl ServerStreamingService<Bytes> for Call {
    type Response = Vec<u8>;
    type ResponseStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, Status>> + Send>>;
    type Future = BoxFuture<Self::ResponseStream>;

    fn call(&mut self, request: Request<Bytes>) -> Self::Future {
        let (core, method, request) = self.prepare(request);
        Box::pin(async move {
            let answers = core.stream(&method, request).await?;
            Ok(Response::new(Box::pin(answers) as Self::ResponseStream))
        })
    }
}

/// Leaves messages as they are, because the core reads and writes them itself.
struct Octets;

impl Codec for Octets {
    type Encode = Vec<u8>;
    type Decode = Bytes;
    type Encoder = Self;
    type Decoder = Self;

    fn encoder(&mut self) -> Self {
        Self
    }

    fn decoder(&mut self) -> Self {
        Self
    }
}

impl Encoder for Octets {
    type Item = Vec<u8>;
    type Error = Status;

    fn encode(&mut self, message: Vec<u8>, buffer: &mut EncodeBuf<'_>) -> Result<(), Status> {
        buffer.put_slice(&message);
        Ok(())
    }
}

impl Decoder for Octets {
    type Item = Bytes;
    type Error = Status;

    fn decode(&mut self, buffer: &mut DecodeBuf<'_>) -> Result<Option<Bytes>, Status> {
        Ok(Some(buffer.copy_to_bytes(buffer.remaining())))
    }
}
