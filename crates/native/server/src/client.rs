//! The other side of the API: calls a core over REST, on this machine or another.
//!
//! What can be called comes from the definition of the API, so a new call needs no change here.

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use http::uri::{Authority, Scheme};
use http::{Request, Uri};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use prost_reflect::prost_types::FileDescriptorProto;
use prost_reflect::prost_types::source_code_info::Location;
use prost_reflect::{Kind, MessageDescriptor};
use serde_json::{Map, Value};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::pem::PemObject as _;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, version::TLS13};

use crate::Token;
use crate::rest::{Route, add, definition};

/// How long it can take until there is a connection.
const CONNECT: Duration = Duration::from_secs(10);

/// How long a core can take to answer, except for what a stream has to say. It never waits for
/// time in a run to pass, so then something is wrong.
const ANSWER: Duration = Duration::from_secs(60);

/// The most that is read of one answer, or of one line of a stream. A core uses less memory for
/// all of them together.
const MOST: usize = 128 << 20;

/// How often a stream looks whether somebody wants it to end.
const LOOK: Duration = Duration::from_millis(50);

/// One call of the API.
pub struct Call(Route);

/// A field of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Its name, after those of the messages that it is in, such as `filter.kinds`.
    pub name: String,
    /// What it takes: `text`, `number`, `true or false`, `the fields below`, or the names that
    /// there are.
    pub takes: String,
    /// Whether it can be there several times.
    pub is_list: bool,
    /// Whether nothing works without it.
    pub is_needed: bool,
    /// What the definition says about it.
    pub comment: String,
    /// What it says about the names that it takes, as far as it does.
    pub values: Vec<(String, String)>,
}

/// A part of an answer, in the order of the definition.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    /// The names of fields and what they hold.
    Fields(Vec<(String, Self)>),
    /// Everything in a list.
    List(Vec<Self>),
    /// A text, a number, or the name of a value.
    Text(String),
}

/// All calls that this version knows.
///
/// # Panics
///
/// Never, because the definition is a part of this program and a test reads it.
#[must_use]
pub fn calls() -> Vec<Call> {
    definition().1.into_iter().map(Call).collect()
}

impl Call {
    /// Its name in the definition, such as `CreateRun`.
    #[must_use]
    pub fn name(&self) -> &str {
        self.0.method.name()
    }

    /// What the definition says about it.
    #[must_use]
    pub fn comment(&self) -> String {
        let method = &self.0.method;
        let file = method.parent_file();
        comment(file.file_descriptor_proto(), method.path())
    }

    /// Whether answers come one after the other, and not only one.
    #[must_use]
    pub fn is_stream(&self) -> bool {
        self.0.method.is_server_streaming()
    }

    /// An answer to it without what is empty, for people. What this version does not know is
    /// missing.
    #[must_use]
    pub fn show(&self, answer: &Value) -> Shown {
        Shown::Fields(show(&self.0.method.output(), answer))
    }

    /// Everything that it can be told.
    #[must_use]
    pub fn fields(&self) -> Vec<Field> {
        let mut fields = Vec::new();
        add_fields(&self.0.method.input(), "", &mut fields);
        // In a request, only what is in such a message can be told.
        fields.retain(|field| field.takes != FIELDS);
        for field in &mut fields {
            field.is_needed = self.0.needs(&field.name);
        }
        fields
    }

    /// Everything that an answer can have, or each answer of a stream. What is in an entry of a
    /// list has `[]` in its name, such as `runs[].state`.
    #[must_use]
    pub fn answer(&self) -> Vec<Field> {
        let mut fields = Vec::new();
        add_fields(&self.0.method.output(), "", &mut fields);
        fields
    }
}

/// What a field has that holds others.
const FIELDS: &str = "the fields below";

fn add_fields(message: &MessageDescriptor, before: &str, fields: &mut Vec<Field>) {
    let file = message.parent_file_descriptor_proto();
    for field in message.fields() {
        let name = format!("{before}{}", field.name());
        let mut values = Vec::new();
        let takes = match field.kind() {
            Kind::Message(_) => FIELDS.to_owned(),
            Kind::String | Kind::Bytes => "text".to_owned(),
            Kind::Bool => "true or false".to_owned(),
            Kind::Enum(names) => {
                let file = names.parent_file_descriptor_proto();
                let all = names.values().filter(|value| value.number() != 0);
                values = all
                    .map(|value| (value.name().to_owned(), comment(file, value.path())))
                    .collect();
                let names = values.iter().map(|(name, _)| &**name);
                names.collect::<Vec<_>>().join(", ")
            }
            _ => "number".to_owned(),
        };
        values.retain(|(_, comment)| !comment.is_empty());
        let mut about = vec![comment(file, field.path())];
        let choice = field.containing_oneof().filter(|it| !it.is_synthetic());
        if let Some(choice) = choice {
            about.push(comment(file, choice.path()));
            let names = choice.fields().map(|field| format!("`{}`", field.name()));
            let names = names.collect::<Vec<_>>().join(", ");
            about.push(format!("Only one of {names} can be there."));
        }
        about.retain(|it| !it.is_empty());
        let inside = if field.is_list() {
            format!("{name}[].")
        } else {
            format!("{name}.")
        };
        fields.push(Field {
            is_needed: false,
            name,
            takes,
            is_list: field.is_list(),
            comment: about.join(" "),
            values,
        });
        if let Kind::Message(inner) = field.kind() {
            add_fields(&inner, &inside, fields);
        }
    }
}

impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Call").field(&self.name()).finish()
    }
}

fn show(message: &MessageDescriptor, answer: &Value) -> Vec<(String, Shown)> {
    let fields = message.fields().filter_map(|field| {
        let kind = field.kind();
        let one = |value: &Value| match (&kind, value) {
            (Kind::Message(inner), _) => Some(Shown::Fields(show(inner, value))),
            (_, Value::String(text)) if text.is_empty() => None,
            (_, Value::String(text)) => Some(Shown::Text(text.clone())),
            _ => Some(Shown::Text(value.to_string())),
        };
        let shown = match answer.get(field.name())? {
            Value::Array(entries) if entries.is_empty() => None,
            Value::Array(entries) => Some(Shown::List(entries.iter().filter_map(one).collect())),
            value => one(value),
        };
        Some((field.name().to_owned(), shown?))
    });
    fields.collect()
}

/// The comment before something in the definition, in one line.
fn comment(file: &FileDescriptorProto, path: &[i32]) -> String {
    let places = file.source_code_info.iter().flat_map(|info| &info.location);
    let mut places = places.filter(|place| place.path == path);
    let comment = places.next().map(Location::leading_comments);
    let words = comment.unwrap_or_default().split_whitespace();
    words.collect::<Vec<_>>().join(" ")
}

/// Why a call did not work.
#[derive(Debug)]
#[non_exhaustive]
pub enum Failure {
    /// The address of the core cannot be used, for this reason.
    Address(&'static str),
    /// The file with the certificates has none, or something else.
    Certificates,
    /// The call cannot be sent like this. This is the field, and what is wrong with it.
    Field(String, &'static str),
    /// There is no connection to the core, or it broke.
    Connection(io::Error),
    /// What answered is no core, or one that this version does not understand.
    Answer(String),
    /// The core refused. These are the status and the message, as in the definition of gRPC.
    Refused {
        /// Such as `NOT_FOUND`.
        status: String,
        /// Why.
        message: String,
    },
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(problem) => write!(f, "the address of the core {problem}"),
            Self::Certificates => f.write_str("there is no certificate in the PEM format"),
            Self::Field(field, problem) => write!(f, "`{field}` {problem}"),
            Self::Connection(error) => write!(f, "no connection to the core: {error}"),
            Self::Answer(problem) => write!(f, "the answer is not that of a core: {problem}"),
            Self::Refused { status, message } => write!(f, "{status}: {message}"),
        }
    }
}

impl std::error::Error for Failure {}

/// Somebody who may call a core.
pub struct Client {
    runtime: Runtime,
    authority: Authority,
    /// The name or address in it, without the brackets around one of IPv6.
    host: String,
    port: u16,
    token: Token,
    tls: Option<TlsConnector>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = f.debug_struct("Client");
        debug.field("authority", &self.authority);
        debug.finish_non_exhaustive()
    }
}

impl Client {
    /// For the core at an address such as `https://core.example.org:5117`. With `https`, it has to
    /// show a certificate that is one of these or comes from them. They are in the PEM format.
    ///
    /// # Errors
    ///
    /// If the address or the certificates cannot be used.
    pub fn new(address: &str, token: Token, certificates: Option<&[u8]>) -> Result<Self, Failure> {
        let wrong = Failure::Address("has to be like http://127.0.0.1:5117");
        let Ok(address) = address.parse::<Uri>() else {
            return Err(wrong);
        };
        let (Some(scheme), Some(authority)) = (address.scheme(), address.authority()) else {
            return Err(wrong);
        };
        let is_encrypted = *scheme == Scheme::HTTPS;
        let has_more = !matches!(address.path(), "" | "/") || address.query().is_some();
        // What is before an @ would be a password.
        if !(is_encrypted || *scheme == Scheme::HTTP)
            || has_more
            || authority.as_str().contains('@')
            || authority.host().is_empty()
        {
            return Err(wrong);
        }
        let tls = match (is_encrypted, certificates) {
            (true, Some(certificates)) => Some(connector(certificates)?),
            (true, None) => {
                return Err(Failure::Address(
                    "starts with https, so it needs the certificates to trust",
                ));
            }
            (false, Some(_)) => {
                return Err(Failure::Address(
                    "has to start with https if there are certificates",
                ));
            }
            (false, None) => None,
        };
        let host = authority.host();
        let in_brackets = host.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
        Ok(Self {
            runtime: Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(Failure::Connection)?,
            host: in_brackets.unwrap_or(host).to_owned(),
            port: authority
                .port_u16()
                .unwrap_or(if is_encrypted { 443 } else { 80 }),
            authority: authority.clone(),
            token,
            tls,
        })
    }

    /// Makes a call with these fields, and gives each answer to `each` until that breaks off. For
    /// a call that is no stream, there is one. A stream ends as soon as `is_over`. Any other call
    /// goes on, or nobody would know whether the core has done it.
    ///
    /// # Errors
    ///
    /// If it did not work. A stream can have had answers before.
    pub fn call(
        &self,
        call: &Call,
        fields: &[(String, String)],
        is_over: impl Fn() -> bool,
        mut each: impl FnMut(Value) -> ControlFlow<()>,
    ) -> Result<(), Failure> {
        let request = self.request(call, fields)?;
        self.runtime.block_on(async {
            let is_over = || call.is_stream() && is_over();
            let asked = self.ask(request);
            let Some(response) = unless(&is_over, asked).await else {
                return Ok(());
            };
            let response = response?;
            let mut answer = Answer {
                is_success: response.status().is_success(),
                body: response.into_body(),
                rest: Vec::new(),
            };
            if !call.is_stream() || !answer.is_success {
                let Some(whole) = unless(&is_over, answer.whole()).await else {
                    return Ok(());
                };
                let whole = whole?;
                if answer.is_success {
                    // There is nothing more to break off.
                    let (ControlFlow::Continue(()) | ControlFlow::Break(())) = each(whole);
                    return Ok(());
                }
                return Err(refusal(&whole));
            }
            while let Some(line) = unless(&is_over, answer.line()).await {
                let Some(line) = line? else { break };
                let Some(result) = line.get("result") else {
                    return Err(refusal(&line));
                };
                if each(result.clone()).is_break() {
                    break;
                }
            }
            Ok(())
        })
    }

    fn request(
        &self,
        call: &Call,
        fields: &[(String, String)],
    ) -> Result<Request<Full<Bytes>>, Failure> {
        let route = &call.0;
        let mut message = Map::new();
        for (name, value) in fields {
            add(
                &mut message,
                &route.method.input(),
                name,
                Cow::Borrowed(value),
            )
            .map_err(|problem| Failure::Field(name.clone(), problem))?;
        }
        let missing = |field: &str| Failure::Field(field.to_owned(), "has to be there");
        let mut path = route.path(&mut message).map_err(missing)?;
        let body = if route.has_body {
            Value::Object(message).to_string()
        } else {
            let in_query = fields.iter().filter(|(name, _)| !route.needs(name));
            let mut query = form_urlencoded::Serializer::new(String::new());
            let query = query.extend_pairs(in_query).finish();
            if !query.is_empty() {
                path = format!("{path}?{query}");
            }
            String::new()
        };
        let request = Request::builder()
            .method(route.verb.clone())
            .uri(path)
            .header(HOST, self.authority.as_str())
            .header(AUTHORIZATION, self.token.header())
            .header(CONTENT_TYPE, "application/json")
            .body(Full::new(body.into()));
        request.map_err(|_| Failure::Field(call.name().to_owned(), "has too long fields"))
    }

    async fn ask(
        &self,
        request: Request<Full<Bytes>>,
    ) -> Result<http::Response<Incoming>, Failure> {
        let stream = timeout(CONNECT, self.connect()).await;
        let stream = stream.unwrap_or_else(|_| Err(late()));
        let mut sender = stream.map_err(Failure::Connection)?;
        let answer = timeout(ANSWER, sender.send_request(request)).await;
        let answer = answer.map_err(|_| Failure::Connection(late()))?;
        answer.map_err(|error| {
            if error.is_parse() && self.tls.is_none() {
                // A server with TLS answers with an alert.
                let problem = "it is not HTTP, so maybe the core needs https";
                return Failure::Answer(problem.to_owned());
            }
            broken(error)
        })
    }

    async fn connect(&self) -> io::Result<http1::SendRequest<Full<Bytes>>> {
        let addresses = tokio::net::lookup_host((&*self.host, self.port)).await?;
        let addresses: Vec<SocketAddr> = addresses.collect();
        let Some(tls) = &self.tls else {
            // Others could read the token on its way.
            if !addresses
                .iter()
                .all(|it| it.ip().to_canonical().is_loopback())
            {
                let message = "it is on another machine, so it needs https";
                return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
            }
            return start(TcpStream::connect(&*addresses).await?).await;
        };
        let name = ServerName::try_from(self.host.clone());
        let name = name.map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let stream = TcpStream::connect(&*addresses).await?;
        let stream = tls.connect(name, stream).await.map_err(|error| {
            // What `openssl req -x509` makes without more options.
            if error.to_string().contains("CaUsedAsEndEntity") {
                let message = "its certificate is one of an authority (CA:TRUE), which cannot be \
                               that of a server too";
                return io::Error::new(io::ErrorKind::InvalidData, message);
            }
            error
        })?;
        start(stream).await
    }
}

/// Starts to speak HTTP. The connection lives as long as its answer is read.
async fn start(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
) -> io::Result<http1::SendRequest<Full<Bytes>>> {
    let started = http1::handshake(TokioIo::new(stream)).await;
    let (sender, connection) = started.map_err(io::Error::other)?;
    tokio::spawn(connection);
    Ok(sender)
}

fn connector(certificates: &[u8]) -> Result<TlsConnector, Failure> {
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(certificates) {
        let certificate = certificate.map_err(|_| Failure::Certificates)?;
        roots.add(certificate).map_err(|_| Failure::Certificates)?;
    }
    if roots.is_empty() {
        return Err(Failure::Certificates);
    }
    let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&TLS13])
        .map_err(|_| Failure::Certificates)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Waits for something, or returns nothing once `is_over`.
async fn unless<T>(is_over: &impl Fn() -> bool, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    while !is_over() {
        if let Ok(done) = timeout(LOOK, &mut work).await {
            return Some(done);
        }
    }
    None
}

struct Answer {
    is_success: bool,
    body: Incoming,
    /// What has come of the answer, or of the next line of a stream.
    rest: Vec<u8>,
}

impl Answer {
    async fn whole(&mut self) -> Result<Value, Failure> {
        let whole = timeout(ANSWER, async {
            while self.more().await? {}
            Ok(())
        });
        whole
            .await
            .unwrap_or_else(|_| Err(Failure::Connection(late())))?;
        parse(&self.rest)
    }

    /// Reads some more, and returns whether there was any.
    async fn more(&mut self) -> Result<bool, Failure> {
        let Some(frame) = self.body.frame().await else {
            return Ok(false);
        };
        if let Ok(data) = frame.map_err(broken)?.into_data() {
            if self.rest.len() + data.len() > MOST {
                return Err(Failure::Answer("it is too long".to_owned()));
            }
            self.rest.extend_from_slice(&data);
        }
        Ok(true)
    }

    /// The next line, or nothing if there is none.
    async fn line(&mut self) -> Result<Option<Value>, Failure> {
        // Where nobody has looked for its end yet.
        let mut new = 0;
        loop {
            let end = self.rest[new..].iter().position(|octet| *octet == b'\n');
            if let Some(end) = end {
                let line: Vec<_> = self.rest.drain(..=new + end).collect();
                return parse(&line).map(Some);
            }
            new = self.rest.len();
            if !self.more().await? {
                return if self.rest.is_empty() {
                    Ok(None)
                } else {
                    Err(Failure::Answer("it ends in the middle".to_owned()))
                };
            }
        }
    }
}

fn parse(json: &[u8]) -> Result<Value, Failure> {
    serde_json::from_slice(json).map_err(|error| Failure::Answer(error.to_string()))
}

fn late() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "it does not answer")
}

fn broken(error: hyper::Error) -> Failure {
    Failure::Connection(io::Error::other(error))
}

fn refusal(answer: &Value) -> Failure {
    let error = &answer["error"];
    match (error["status"].as_str(), error["message"].as_str()) {
        (Some(status), Some(message)) => Failure::Refused {
            status: status.to_owned(),
            message: message.to_owned(),
        },
        _ => Failure::Answer("it says neither a result nor an error".to_owned()),
    }
}
