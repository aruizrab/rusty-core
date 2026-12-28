//! REST, made from the options of each call in the definition.
//!
//! It works as `google.api.http` describes, with the parts of it that the definition uses. JSON
//! has the names of fields as they are in the definition, which are also those of datasets.

use std::borrow::Cow;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt as _;
use http::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, WWW_AUTHENTICATE, X_CONTENT_TYPE_OPTIONS};
use http::request::Parts;
use http::{HeaderValue, Method, Response, StatusCode};
use http_body::Frame;
use http_body_util::{BodyExt as _, LengthLimitError, Limited, StreamBody};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use prost_reflect::prost::Message as _;
use prost_reflect::{
    DescriptorPool, DeserializeOptions, DynamicMessage, Kind, MessageDescriptor, MethodDescriptor,
    SerializeOptions, ServiceDescriptor,
};
use rusty_core_control::DEFINITION;
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio::task::spawn_blocking;
use tonic::body::Body;
use tonic::{Code, Status};

use crate::budget::{Counted, Held};
use crate::core::{Core, Request};
use crate::listen::MAX_REQUEST;

const SERVICE: &str = "rusty_core.control.v1alpha1.ControlService";
const JSON: HeaderValue = HeaderValue::from_static("application/json");
/// JSON with one value per line.
const LINES: HeaderValue = HeaderValue::from_static("application/x-ndjson");

/// Longer messages are translated on threads of their own, because that takes some milliseconds
/// for each 100 kB, in which a thread of the network could answer others.
const LONG: usize = 16 << 10;

const TWICE: &str = "is there twice";

/// All calls, and how they look in REST.
pub(crate) struct Routes {
    service: ServiceDescriptor,
    all: Vec<Route>,
    calls: Translators,
    streams: Translators,
}

#[derive(Clone)]
struct Translators(Arc<Semaphore>);

impl Translators {
    fn new(threads: usize) -> Self {
        Self(Arc::new(Semaphore::new(threads)))
    }

    /// Does this work, whose message has this many octets.
    async fn translate<T: Send + 'static>(
        &self,
        octets: usize,
        work: impl FnOnce() -> Result<T, Status> + Send + 'static,
    ) -> Result<T, Status> {
        if octets < LONG {
            return work();
        }
        let ends = || Status::unavailable("the core ends");
        let permit = Arc::clone(&self.0).acquire_owned().await;
        let permit = permit.map_err(|_| ends())?;
        let done = spawn_blocking(move || {
            let done = work();
            drop(permit);
            done
        });
        done.await.map_err(|_| ends())?
    }
}

pub(crate) struct Route {
    pub(crate) verb: Method,
    path: Vec<Segment>,
    /// What follows the path after a colon.
    action: Option<String>,
    /// Whether the fields are in the body, and not in the query.
    pub(crate) has_body: bool,
    pub(crate) method: MethodDescriptor,
}

enum Segment {
    Word(String),
    Field(String),
}

/// Reads all calls from the definition, which is a part of this program.
///
/// # Panics
///
/// If the definition has something that is not supported here. A test looks at all of it.
pub(crate) fn definition() -> (ServiceDescriptor, Vec<Route>) {
    let pool = DescriptorPool::decode(DEFINITION).expect("the definition is complete");
    let service = pool.get_service_by_name(SERVICE);
    let service = service.expect("the definition has the service");
    let option = pool.get_extension_by_name("google.api.http");
    let option = option.expect("the definition imports the option");
    let routes = service.methods().map(|method| {
        let options = method.options();
        let rule = options.get_extension(&option);
        let rule = rule.as_message().expect("the option is a message");
        let text = |field| match rule.get_field_by_name(field).as_deref() {
            Some(prost_reflect::Value::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        };
        let verbs = [
            ("get", Method::GET),
            ("post", Method::POST),
            ("delete", Method::DELETE),
        ];
        let mut verbs = verbs.into_iter();
        let found = verbs.find_map(|(field, verb)| Some((verb, text(field)?)));
        let (verb, template) = found.expect("each call has a path");
        let body = text("body");
        assert!(body.is_none() || body.as_deref() == Some("*"));
        Route::new(verb, &template, body.is_some(), method)
    });
    let routes = routes.collect();
    (service, routes)
}

impl Routes {
    /// These are the numbers of long messages of calls and of streams that are translated at the
    /// same time.
    pub(crate) fn new(calls: usize, streams: usize) -> Self {
        let (service, all) = definition();
        Self {
            service,
            all,
            calls: Translators::new(calls),
            streams: Translators::new(streams),
        }
    }

    pub(crate) const fn service(&self) -> &ServiceDescriptor {
        &self.service
    }

    /// Finds the call for a path, with the fields that are in the path.
    fn find(&self, verb: &Method, path: &str) -> Result<(&Route, Map<String, Value>), Failure> {
        let fits = self.all.iter().filter_map(|route| {
            let fields = route.fields(path)?;
            Some((route, fields))
        });
        let fits: Vec<_> = fits.collect();
        if fits.is_empty() {
            let message = format!("there is nothing at {path:?}");
            return Err(Status::not_found(message).into());
        }
        let verbs = fits.iter().map(|(route, _)| route.verb.as_str());
        let verbs = verbs.collect::<Vec<_>>().join(", ");
        let mut fits = fits.into_iter();
        fits.find(|(route, _)| route.verb == verb)
            .ok_or(Failure::Verb(verbs))
    }
}

impl Route {
    fn new(verb: Method, template: &str, has_body: bool, method: MethodDescriptor) -> Self {
        let (path, action) = match template.rsplit_once(':') {
            Some((path, action)) => (path, Some(action.to_owned())),
            None => (template, None),
        };
        let path = path.trim_start_matches('/').split('/').map(|segment| {
            let field = segment
                .strip_prefix('{')
                .and_then(|it| it.strip_suffix('}'));
            field.map_or_else(
                || Segment::Word(segment.to_owned()),
                |field| Segment::Field(field.to_owned()),
            )
        });
        Self {
            verb,
            path: path.collect(),
            action,
            has_body,
            method,
        }
    }

    /// The path with these fields in it, which are taken out of the message. Fails with the name of
    /// a field that is missing.
    pub(crate) fn path(&self, message: &mut Map<String, Value>) -> Result<String, &str> {
        let mut path = String::new();
        for segment in &self.path {
            path.push('/');
            match segment {
                Segment::Word(word) => path.push_str(word),
                Segment::Field(field) => {
                    let value = message.remove(field);
                    let value = value.as_ref().and_then(Value::as_str);
                    let value = value.filter(|value| !value.is_empty()).ok_or(&**field)?;
                    path.extend(utf8_percent_encode(value, NON_ALPHANUMERIC));
                }
            }
        }
        if let Some(action) = &self.action {
            path.push(':');
            path.push_str(action);
        }
        Ok(path)
    }

    /// Whether a field is in the path.
    pub(crate) fn needs(&self, field: &str) -> bool {
        let mut path = self.path.iter();
        path.any(|segment| matches!(segment, Segment::Field(name) if name == field))
    }

    /// The fields in a path, or nothing if it is not for this call.
    fn fields(&self, path: &str) -> Option<Map<String, Value>> {
        let path = path.strip_prefix('/')?;
        let path = match &self.action {
            Some(action) => path.strip_suffix(action.as_str())?.strip_suffix(':')?,
            // The other call that this path is for has an action.
            None if path.contains(':') => return None,
            None => path,
        };
        let mut fields = Map::new();
        let mut segments = path.split('/');
        for expected in &self.path {
            let found = segments.next()?;
            match expected {
                Segment::Word(word) => {
                    if word != found {
                        return None;
                    }
                }
                Segment::Field(field) => {
                    let value = percent_decode_str(found).decode_utf8().ok()?;
                    if value.is_empty() {
                        return None;
                    }
                    fields.insert(field.clone(), Value::String(value.into_owned()));
                }
            }
        }
        segments.next().is_none().then_some(fields)
    }
}

/// Why a request got no answer.
enum Failure {
    Status(Status),
    /// The path exists, but only with these verbs.
    Verb(String),
}

impl From<Status> for Failure {
    fn from(status: Status) -> Self {
        Self::Status(status)
    }
}

/// Answers a request whose sender may call.
pub(crate) async fn answer(
    request: &Parts,
    body: Counted,
    routes: &Routes,
    core: Core,
) -> Response<Body> {
    match try_answer(request, body, routes, core).await {
        Ok(response) => response,
        Err(Failure::Status(status)) => failure(&status),
        Err(Failure::Verb(verbs)) => {
            let message = format!("this path only works with {verbs}");
            let status = StatusCode::METHOD_NOT_ALLOWED;
            let mut response = respond(
                status,
                JSON,
                line(&error(status, "UNIMPLEMENTED", &message)),
            );
            if let Ok(verbs) = verbs.try_into() {
                response.headers_mut().insert(ALLOW, verbs);
            }
            response
        }
    }
}

async fn try_answer(
    request: &Parts,
    body: Counted,
    routes: &Routes,
    core: Core,
) -> Result<Response<Body>, Failure> {
    let held = Arc::clone(&body.held);
    let path = request.uri.path();
    if !is_well_encoded(path) {
        let reason =
            "the path has a % without the two digits of an octet, or text that is not UTF-8";
        return Err(Status::invalid_argument(reason).into());
    }
    let (route, fields) = routes.find(&request.method, path)?;
    let query = request.uri.query().unwrap_or_default().to_owned();
    if route.has_body && !query.is_empty() {
        let reason = "the fields of this call belong in the body, not in the query";
        return Err(Status::invalid_argument(reason).into());
    }
    let json = if route.has_body {
        read(request, body).await?
    } else {
        Bytes::new()
    };
    let input = route.method.input();
    let octets = json.len() + query.len();
    let work = move || to_message(input, &json, &query, fields);
    let message = routes.calls.translate(octets, work).await?;
    let message = Request {
        message,
        held: Arc::clone(&held),
    };

    let (name, output) = (route.method.name(), route.method.output());
    if !route.method.is_server_streaming() {
        let answer = core.call(name, message).await?;
        let octets = answer.len();
        let only_reads = route.verb == Method::GET;
        let work = move || to_counted_json(&held, only_reads, &output, &answer);
        let answer = routes.calls.translate(octets, work).await?;
        return Ok(respond(StatusCode::OK, JSON, answer.into()));
    }
    let answers = core.stream(name, message).await?;
    let translators = routes.streams.clone();
    let lines = answers.then(move |answer| {
        let (translators, output) = (translators.clone(), output.clone());
        async move {
            // The status of the response is long gone, so each line says whether it is an error.
            let answer = match answer {
                Ok(answer) => {
                    let octets = answer.len();
                    let work = move || to_json(&output, &answer);
                    translators.translate(octets, work).await
                }
                Err(status) => Err(status),
            };
            let line = match answer {
                Ok(answer) => [b"{\"result\":", &*answer, b"}\n"].concat().into(),
                Err(status) => line(&describe(&status)),
            };
            Ok::<_, Status>(Frame::data(line))
        }
    });
    let body = Body::new(StreamBody::new(lines));
    Ok(respond_with(StatusCode::OK, LINES, body))
}

/// Whether a path or a query can be read as it was meant. The parsers replace what they cannot read,
/// or leave it as it is.
fn is_well_encoded(text: &str) -> bool {
    let mut encoded = text.split('%').skip(1).map(str::as_bytes);
    encoded.all(|it| matches!(it, [a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit()))
        && percent_decode_str(text).decode_utf8().is_ok()
}

/// Makes the message of a call from what is in the body, the query and the path.
fn to_message(
    input: MessageDescriptor,
    json: &[u8],
    query: &str,
    fields: Map<String, Value>,
) -> Result<Bytes, Status> {
    let mut message: Map<String, Value> = if json.is_empty() {
        Map::new()
    } else {
        let message = serde_json::from_slice(json);
        message.map_err(|error| {
            Status::invalid_argument(format!("the body is no JSON object: {error}"))
        })?
    };
    if !is_well_encoded(query) {
        let reason =
            "the query has a % without the two digits of an octet, or text that is not UTF-8";
        return Err(Status::invalid_argument(reason));
    }
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        add(&mut message, &input, &name, value).map_err(|problem| {
            Status::invalid_argument(format!("{name:?} in the query {problem}"))
        })?;
    }
    for (field, value) in fields {
        let both = message.insert(field.clone(), value.clone());
        if both.is_some_and(|other| other != value) {
            let reason = format!("{field} is not the same as in the path");
            return Err(Status::invalid_argument(reason));
        }
    }
    let options = DeserializeOptions::new().deny_unknown_fields(true);
    let mut track = serde_path_to_error::Track::new();
    let message = Value::Object(message);
    let message = serde_path_to_error::Deserializer::new(message, &mut track);
    let message = DynamicMessage::deserialize_with_options(input, message, &options);
    let message = message.map_err(|error| {
        let field = track.path();
        Status::invalid_argument(format!("cannot read the request at {field}: {error}"))
    })?;
    Ok(message.encode_to_vec().into())
}

/// Reads the body, which has to be JSON.
async fn read(request: &Parts, body: Counted) -> Result<Bytes, Status> {
    let body = Limited::new(body, MAX_REQUEST).collect().await;
    let body = body.map_err(|error| {
        if error.is::<LengthLimitError>() {
            let message = format!("a request can have {MAX_REQUEST} octets");
            // As gRPC says it.
            Status::out_of_range(message)
        } else {
            Status::from_error(error)
        }
    })?;
    let body = body.to_bytes();
    if body.is_empty() {
        return Ok(body);
    }
    let content = request.headers.get(CONTENT_TYPE);
    let content = content.and_then(|content| content.to_str().ok());
    let content = content.and_then(|content| content.split(';').next());
    if !content.is_some_and(|content| content.trim().eq_ignore_ascii_case("application/json")) {
        let message = "the body has to be JSON, with `Content-Type: application/json`";
        return Err(Status::invalid_argument(message));
    }
    Ok(body)
}

/// Adds a field that is given as text, such as `filter.kinds=sent`, or says what is wrong with it.
pub(crate) fn add(
    message: &mut Map<String, Value>,
    descriptor: &MessageDescriptor,
    name: &str,
    value: Cow<'_, str>,
) -> Result<(), &'static str> {
    const UNKNOWN: &str = "is not a field of this call";
    let (first, rest) = match name.split_once('.') {
        Some((first, rest)) => (first, Some(rest)),
        None => (name, None),
    };
    let field = descriptor.get_field_by_name(first).ok_or(UNKNOWN)?;
    let kind = field.kind();
    if let (Some(rest), Kind::Message(inner), false) = (rest, &kind, field.is_list()) {
        let entry = message.entry(first).or_insert_with(|| json!({}));
        return add(entry.as_object_mut().ok_or(TWICE)?, inner, rest, value);
    }
    let value = match kind {
        Kind::Message(_) => return Err("needs the name of a field in it, after a dot"),
        _ if rest.is_some() => return Err(UNKNOWN),
        Kind::Bool => match &*value {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err("has to be true or false"),
        },
        // JSON of protobuf also takes numbers as text.
        _ => Value::String(value.into_owned()),
    };
    if field.is_list() {
        let list = message.entry(first).or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            list.push(value);
        }
    } else if message.insert(first.to_owned(), value).is_some() {
        return Err(TWICE);
    }
    Ok(())
}

/// The answer to a call that is no stream, which counts from now on.
fn to_counted_json(
    held: &Held,
    only_reads: bool,
    descriptor: &MessageDescriptor,
    message: &[u8],
) -> Result<Vec<u8>, Status> {
    // JSON is several times as long. Many answers can have come before the first of them is
    // translated, so what all calls hold has to be looked at again. But a call that has changed
    // something must not look as if it had failed, and those have short answers.
    if only_reads {
        held.check()?;
    }
    let mut answer = to_json(descriptor, message)?;
    answer.push(b'\n');
    held.add(answer.len());
    Ok(answer)
}

fn to_json(descriptor: &MessageDescriptor, message: &[u8]) -> Result<Vec<u8>, Status> {
    let internal = |error: &dyn std::fmt::Display| {
        Status::internal(format!("the answer does not fit the definition: {error}"))
    };
    let message = DynamicMessage::decode(descriptor.clone(), message);
    let message = message.map_err(|error| internal(&error))?;
    // Fields that are zero are there too, so that nobody has to know what is missing.
    let options = SerializeOptions::new()
        .skip_default_fields(false)
        .use_proto_field_name(true);
    let mut json = Vec::new();
    message
        .serialize_with_options(&mut serde_json::Serializer::new(&mut json), &options)
        .map_err(|error| internal(&error))?;
    Ok(json)
}

/// The answer to a call that failed.
pub(crate) fn failure(status: &Status) -> Response<Body> {
    let mut response = respond(kind(status.code()).0, JSON, line(&describe(status)));
    if status.code() == Code::Unauthenticated {
        let how = HeaderValue::from_static("Bearer");
        response.headers_mut().insert(WWW_AUTHENTICATE, how);
    }
    response
}

fn describe(status: &Status) -> Value {
    let (code, name) = kind(status.code());
    error(code, name, status.message())
}

/// In the form that APIs of Google use too.
fn error(code: StatusCode, name: &str, message: &str) -> Value {
    json!({ "error": { "code": code.as_u16(), "status": name, "message": message } })
}

/// The status of HTTP for one of gRPC, as `google.rpc.Code` says, and its name there.
const fn kind(code: Code) -> (StatusCode, &'static str) {
    match code {
        Code::InvalidArgument => (StatusCode::BAD_REQUEST, "INVALID_ARGUMENT"),
        Code::FailedPrecondition => (StatusCode::BAD_REQUEST, "FAILED_PRECONDITION"),
        Code::OutOfRange => (StatusCode::BAD_REQUEST, "OUT_OF_RANGE"),
        Code::Unauthenticated => (StatusCode::UNAUTHORIZED, "UNAUTHENTICATED"),
        Code::PermissionDenied => (StatusCode::FORBIDDEN, "PERMISSION_DENIED"),
        Code::NotFound => (StatusCode::NOT_FOUND, "NOT_FOUND"),
        Code::ResourceExhausted => (StatusCode::TOO_MANY_REQUESTS, "RESOURCE_EXHAUSTED"),
        Code::Unimplemented => (StatusCode::NOT_IMPLEMENTED, "UNIMPLEMENTED"),
        Code::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "UNAVAILABLE"),
        Code::DeadlineExceeded => (StatusCode::GATEWAY_TIMEOUT, "DEADLINE_EXCEEDED"),
        Code::AlreadyExists => (StatusCode::CONFLICT, "ALREADY_EXISTS"),
        Code::Aborted => (StatusCode::CONFLICT, "ABORTED"),
        // There, it has the status 499, which HTTP does not know.
        Code::Cancelled => (StatusCode::BAD_REQUEST, "CANCELLED"),
        Code::DataLoss => (StatusCode::INTERNAL_SERVER_ERROR, "DATA_LOSS"),
        Code::Unknown => (StatusCode::INTERNAL_SERVER_ERROR, "UNKNOWN"),
        // No failure has the code `Ok`.
        Code::Internal | Code::Ok => (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL"),
    }
}

fn line(value: &Value) -> Bytes {
    Bytes::from(format!("{value}\n"))
}

fn respond(status: StatusCode, content: HeaderValue, body: Bytes) -> Response<Body> {
    respond_with(status, content, Body::new(http_body_util::Full::new(body)))
}

fn respond_with(status: StatusCode, content: HeaderValue, body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, content);
    // Browsers and proxies must not keep what only holders of the token may see.
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::Budget;

    #[test]
    fn fields_from_the_query_have_their_kind() {
        let routes = Routes::new(1, 1);
        let path = "/v1alpha1/runs/run-1/events";
        let (route, _) = routes.find(&Method::GET, path).ok().unwrap();
        let add = |name: &str, value: &'static str| {
            let mut message = Map::new();
            add(&mut message, &route.method.input(), name, value.into()).map(|()| message.into())
        };
        for (name, value, expected) in [
            ("stop_at_newest", "true", json!({ "stop_at_newest": true })),
            (
                "stop_at_newest",
                "false",
                json!({ "stop_at_newest": false }),
            ),
            ("after", "5", json!({ "after": "5" })),
            (
                "filter.kinds",
                "sent",
                json!({ "filter": { "kinds": ["sent"] } }),
            ),
        ] {
            let message: Value = add(name, value).unwrap();
            assert_eq!(message, expected);
        }
        let refused = add("filter", "x").unwrap_err();
        assert!(refused.contains("after a dot"), "{refused}");
    }

    #[test]
    fn translated_answers_count() {
        let routes = Routes::new(1, 1);
        let (route, _) = routes.find(&Method::GET, "/v1alpha1/hello").ok().unwrap();
        let output = route.method.output();
        let connection = Arc::default();
        let budget = Budget::new(100_000);
        let other = budget.start(&connection, 0).unwrap();
        let held = budget.start(&connection, 0).unwrap();
        let before = held.octets();
        let answer = to_counted_json(&held, true, &output, b"").unwrap();
        assert_eq!(held.octets(), before + answer.len());
        other.add(100_000);
        let refused = to_counted_json(&held, true, &output, b"").unwrap_err();
        assert_eq!(refused.code(), Code::ResourceExhausted);
        // This one has changed something, so it is too late to refuse it.
        assert!(to_counted_json(&held, false, &output, b"").is_ok());
    }
}
