//! Clients of both kinds against a server with real sockets.

#![expect(
    clippy::unwrap_used,
    reason = "a test fails if anything goes wrong, also in its helpers"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::{Buf as _, BufMut as _, Bytes};
use prost::Message;
use prost_reflect::DescriptorPool;
use rusty_core_control::v1alpha1::{
    CreateRunRequest, EventFilter, HelloRequest, HelloResponse, PlayRequest, Run,
    StreamEventsRequest, StreamEventsResponse,
};
use rusty_core_control::{Control, DEFINITION, Limits};
use rusty_core_server::client::{Client, Failure, calls};
use rusty_core_server::{Server, Settings, Tls, TlsError, Token};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tonic::client::Grpc;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};
use tonic::{Code, Request, Response, Status, Streaming};

const PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
const GROUPS: &str = include_str!("../../../../scenarios/two-groups.yaml");
const TOKEN: &str = "a-token-of-32-characters-or-more";
const SERVICE: &str = "rusty_core.control.v1alpha1.ControlService";

/// A server that ends with the test.
struct Running {
    address: SocketAddr,
    end: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(tls: Option<Tls>) -> Self {
        let (end, ended) = oneshot::channel();
        let (opened, address) = mpsc::channel();
        let thread = thread::spawn(move || {
            let server = Server::open(Settings {
                listen: "127.0.0.1:0".parse().unwrap(),
                names: vec!["core.example.org".to_owned()],
                token: Token::new(TOKEN.to_owned()).unwrap(),
                tls,
            });
            let server = server.unwrap();
            opened.send(server.address().unwrap()).unwrap();
            let end = async move { ended.await.unwrap_or(()) };
            server.run(Control::new(Limits::default()), end);
        });
        let address = address.recv().unwrap();
        Self {
            address,
            end: Some(end),
            thread: Some(thread),
        }
    }

    /// Sends a request of HTTP/1.1 as it is, and returns the whole answer.
    fn exchange(&self, line: &str, headers: &[&str], body: &str) -> String {
        let mut connection = TcpStream::connect(self.address).unwrap();
        let length = body.len();
        let head = format!(
            "{line} HTTP/1.1\r\nConnection: close\r\nContent-Length: {length}\r\n{}\r\n\r\n",
            headers.join("\r\n")
        );
        connection.write_all(head.as_bytes()).unwrap();
        // The server may answer without reading a long body.
        let sent = connection.write_all(body.as_bytes());
        let mut answer = Vec::new();
        let read = connection.read_to_end(&mut answer);
        assert!(sent.is_ok() && read.is_ok() || !answer.is_empty());
        String::from_utf8(answer).unwrap()
    }

    /// The same, but returns the status and the body.
    fn send(&self, line: &str, headers: &[&str], body: &str) -> (u16, String) {
        let answer = self.exchange(line, headers, body);
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, body.to_owned())
    }

    /// A call that is allowed, whose body is JSON.
    fn rest(&self, line: &str, body: &str) -> (u16, Value) {
        let token = format!("Authorization: Bearer {TOKEN}");
        let headers = ["Host: localhost", &token, "Content-Type: application/json"];
        let (status, body) = self.send(line, &headers, body);
        // The lengths of the parts of a stream are around it.
        let line = body.lines().find(|line| line.starts_with('{')).unwrap();
        (status, serde_json::from_str(line).unwrap())
    }

    /// Opens a stream over REST and returns the first line of the answer.
    fn stream(&self, run: &str) -> (TcpStream, String) {
        let mut connection = TcpStream::connect(self.address).unwrap();
        let head = format!(
            "GET /v1alpha1/runs/{run}/events HTTP/1.1\r\nHost: localhost\r\n\
             Authorization: Bearer {TOKEN}\r\n\r\n"
        );
        connection.write_all(head.as_bytes()).unwrap();
        let mut start = [0; 12];
        connection.read_exact(&mut start).unwrap();
        (connection, String::from_utf8(start.to_vec()).unwrap())
    }

    async fn channel(&self) -> Grpc<Channel> {
        let endpoint = Endpoint::from_shared(format!("http://{}", self.address));
        Grpc::new(endpoint.unwrap().connect().await.unwrap())
    }

    /// Waits until a run has played to its end.
    fn wait_for_end(&self, run: &str) -> Value {
        let start = Instant::now();
        loop {
            let (_, found) = self.rest(&format!("GET /v1alpha1/runs/{run}"), "");
            if found["state"] == "RUN_STATE_ENDED" {
                return found;
            }
            assert!(start.elapsed() < Duration::from_mins(1), "{found}");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.end.take());
        let ended = self.thread.take().map(JoinHandle::join);
        assert!(thread::panicking() || ended.is_some_and(|it| it.is_ok()));
    }
}

/// A client that leaves messages as they are.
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

fn request(message: Vec<u8>, token: Option<&str>) -> Request<Vec<u8>> {
    let mut request = Request::new(message);
    if let Some(token) = token {
        let token = format!("Bearer {token}").parse().unwrap();
        request.metadata_mut().insert("authorization", token);
    }
    request
}

async fn call<A: Message + Default>(
    client: &mut Grpc<Channel>,
    method: &str,
    message: &impl Message,
) -> Result<A, Status> {
    client.ready().await.unwrap();
    let path = format!("/{SERVICE}/{method}").parse().unwrap();
    let request = request(message.encode_to_vec(), Some(TOKEN));
    let answer = client.unary(request, path, Octets).await?;
    Ok(A::decode(answer.into_inner()).unwrap())
}

async fn stream(
    client: &mut Grpc<Channel>,
    message: &StreamEventsRequest,
) -> Result<Streaming<Bytes>, Status> {
    client.ready().await.unwrap();
    let path = format!("/{SERVICE}/StreamLabeledEvents").parse().unwrap();
    let request = request(message.encode_to_vec(), Some(TOKEN));
    let answers = client.server_streaming(request, path, Octets).await;
    answers.map(Response::into_inner)
}

fn body(scenario: &str) -> String {
    json!({ "scenario": scenario }).to_string()
}

#[test]
fn rest_creates_plays_and_shows_a_run() {
    let server = Running::start(None);
    let (status, hello) = server.rest("GET /v1alpha1/hello", "");
    assert_eq!((status, &hello["mode"]), (200, &json!("MODE_SIM")));

    let (status, run) = server.rest("POST /v1alpha1/runs", &body(PING));
    assert_eq!((status, &run["run"]), (200, &json!("run-1")), "{run}");
    // Zero is there too, and fields have the names of the definition.
    assert_eq!(run["time_ns"], "0");
    let (status, _) = server.rest("POST /v1alpha1/runs/run-1:play", "");
    assert_eq!(status, 200);
    let run = server.wait_for_end("run-1");

    let path = "GET /v1alpha1/runs/run-1/events?filter.kinds=sent&filter.names=RegistrationRequest\
                &filter.nodes=phone%2D1";
    let (status, answer) = server.rest(path, "");
    let answer = &answer["result"];
    assert_eq!((status, &answer["cursor"]), (200, &run["events"]));
    let events = answer["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["node"], "phone-1");

    let path = "GET /v1alpha1/runs/run%2d1/nodes?names=amf&names=gnb-1&page_size=5";
    let (_, nodes) = server.rest(path, "");
    assert_eq!(nodes["nodes"].as_array().unwrap().len(), 2, "{nodes}");

    let (status, _) = server.rest("DELETE /v1alpha1/runs/run-1", "");
    assert_eq!(status, 200);
    let (_, runs) = server.rest("GET /v1alpha1/runs", "");
    assert_eq!(runs, json!({ "runs": [] }));
}

#[test]
fn rest_says_what_is_wrong() {
    let server = Running::start(None);
    let (_, run) = server.rest("POST /v1alpha1/runs", &body(PING));
    assert_eq!(run["run"], "run-1");
    let is_error = |line: &str, body: &str, status: u16, name: &str| {
        let (found, answer) = server.rest(line, body);
        let error = &answer["error"];
        assert_eq!((found, &error["status"]), (status, &json!(name)), "{line}");
        assert_eq!(error["code"], status, "{line}");
        assert_ne!(error["message"], "", "{line}");
    };
    for line in [
        "GET /",
        "GET /v1alpha1",
        "GET /v1alpha1/runs/",
        "GET /v1alpha1/runs/run-1/",
        "GET /v1alpha1/runs/run-1/nodes/x",
        "GET /v1alpha1/runs/run-2",
        "GET /v1alpha1/runs/run-2/events",
        "POST /v1alpha1/runs/run-1:stop",
        "POST /v1alpha1/runs/:play",
    ] {
        is_error(line, "", 404, "NOT_FOUND");
    }
    for line in [
        "PUT /v1alpha1/runs",
        "GET /v1alpha1/runs/run-1:play",
        "OPTIONS /v1alpha1/runs",
    ] {
        is_error(line, "", 405, "UNIMPLEMENTED");
    }
    for query in [
        "nodes?size=1",
        "nodes?page_size=1&page_size=2",
        "nodes?page_size=-1",
        "nodes?page_size.x=5",
        "nodes?run=run-2",
        "events?filter=x",
        "events?filter.kinds.x=x",
        "events?filter.kinds=x",
        "events?stop_at_newest=yes",
        "nodes?names=%zz",
        "nodes?names=%4z",
        "nodes?names=%z4",
        "nodes?names=%4",
        "nodes?names=%",
        "nodes?names=%ff",
    ] {
        let line = format!("GET /v1alpha1/runs/run-1/{query}");
        is_error(&line, "", 400, "INVALID_ARGUMENT");
    }
    for line in ["GET /v1alpha1/runs/%ff", "GET /v1alpha1/runs/%zz"] {
        is_error(line, "", 400, "INVALID_ARGUMENT");
    }
    let line = "GET /v1alpha1/runs/run-1/events?after=1";
    is_error(line, "", 400, "OUT_OF_RANGE");
    let good = body(PING);
    let unknown = good.replacen('{', "{\"x\":1,", 1);
    for (line, body, problem) in [
        ("POST /v1alpha1/runs", "[]", "no JSON object"),
        ("POST /v1alpha1/runs", &unknown, "unrecognized field"),
        ("POST /v1alpha1/runs", "{\"scenario\":5}", "at scenario:"),
        (
            "GET /v1alpha1/runs/run-1/nodes?page_size=x",
            "",
            "at page_size:",
        ),
        ("POST /v1alpha1/runs?scenario=x", &good, "not in the query"),
        (
            "POST /v1alpha1/runs/run-1:play",
            "{\"run\":\"run-2\"}",
            "not the same",
        ),
    ] {
        is_error(line, body, 400, "INVALID_ARGUMENT");
        let (_, answer) = server.rest(line, body);
        assert!(answer.to_string().contains(problem), "{answer}");
    }
    let long = body(&"x".repeat(4 << 20));
    is_error("POST /v1alpha1/runs", &long, 400, "OUT_OF_RANGE");
    let (_, answer) = server.rest("POST /v1alpha1/runs", &long);
    assert!(answer.to_string().contains("4194304 octets"), "{answer}");
    // Browsers send this to any website without asking it first, unlike JSON.
    let token = format!("Authorization: Bearer {TOKEN}");
    let headers = ["Host: localhost", &token, "Content-Type: text/plain"];
    let (status, _) = server.send("POST /v1alpha1/runs", &headers, &body(PING));
    assert_eq!(status, 400);
    // Many clients add the encoding.
    let content = "Content-Type: Application/JSON; charset=utf-8";
    let headers = ["Host: localhost", &token, content];
    let (status, _) = server.send("POST /v1alpha1/runs", &headers, &body(PING));
    assert_eq!(status, 200);
    let refused = server.exchange("DELETE /v1alpha1/runs", &headers, "");
    assert!(refused.contains("\r\nallow: POST, GET\r\n"), "{refused}");
}

#[test]
fn the_end_waits_a_little_for_clients() {
    let server = Running::start(None);
    // Its body never comes, so the server owes it an answer.
    let mut client = TcpStream::connect(server.address).unwrap();
    let head = format!(
        "POST /v1alpha1/runs HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {TOKEN}\r\n\
         Content-Type: application/json\r\nContent-Length: 100\r\n\r\n"
    );
    client.write_all(head.as_bytes()).unwrap();
    // The server has the first request before this one ends.
    assert_eq!(server.rest("GET /v1alpha1/hello", "").0, 200);
    let start = Instant::now();
    drop(server);
    let waited = start.elapsed().as_secs();
    assert!((2..10).contains(&waited), "it took {waited} s");
}

/// Goes through the definition, so that this also covers calls to come.
#[tokio::test]
async fn nobody_gets_anything_without_the_token() {
    let server = Running::start(None);
    let (_, run) = server.rest("POST /v1alpha1/runs", &body(PING));
    assert_eq!(run["run"], "run-1");
    let pool = DescriptorPool::decode(DEFINITION).unwrap();
    let option = pool.get_extension_by_name("google.api.http").unwrap();
    let service = pool.get_service_by_name(SERVICE).unwrap();
    let mut client = server.channel().await;
    let (wrong, longer) = (TOKEN.replace('a', "b"), format!("{TOKEN}x"));
    let tokens = [
        None,
        Some(""),
        Some(&*wrong),
        Some(&TOKEN[1..]),
        Some(&*longer),
    ];
    for method in service.methods() {
        let options = method.options();
        let rule = options.get_extension(&option);
        let rule = rule.as_message().unwrap();
        let line = ["get", "post", "delete"].into_iter().find_map(|verb| {
            let path = rule.get_field_by_name(verb)?;
            let path = path.as_str().filter(|path| !path.is_empty())?;
            let path = path.replace("{run}", "run-1");
            Some(format!("{} {path}", verb.to_uppercase()))
        });
        let line = line.unwrap();
        for token in tokens {
            let shown = token.map(|token| format!("Authorization: Bearer {token}"));
            let mut headers = vec!["Host: localhost", "Content-Type: application/json"];
            headers.extend(shown.as_deref());
            let (status, answer) = server.send(&line, &headers, "");
            assert_eq!(status, 401, "{line} {token:?}");
            assert!(!answer.contains("run-1") && !answer.contains(TOKEN));

            client.ready().await.unwrap();
            let path = format!("/{SERVICE}/{}", method.name()).parse().unwrap();
            let answer = client.unary(request(Vec::new(), token), path, Octets).await;
            let status = answer.unwrap_err();
            assert_eq!(status.code(), Code::Unauthenticated, "{line} {token:?}");
        }
    }
    // Neither what does not exist nor another place for the token helps.
    let in_query = format!("GET /v1alpha1/hello?access_token={TOKEN}");
    for line in ["GET /", &in_query] {
        assert_eq!(server.send(line, &["Host: localhost"], "").0, 401);
    }
    let right = format!("Authorization: Bearer {TOKEN}");
    let basic = format!("Authorization: Basic {TOKEN}");
    let digest = format!("Authorization: Digest {TOKEN}");
    for headers in [
        &["Host: localhost", &basic][..],
        &["Host: localhost", &digest],
        &["Host: localhost", &basic, &right],
        &["Host: localhost", &right, &basic],
    ] {
        assert_eq!(server.send("GET /v1alpha1/hello", headers, "").0, 401);
    }
    // And none of that has changed anything.
    let (_, runs) = server.rest("GET /v1alpha1/runs", "");
    assert_eq!(runs, json!({ "runs": [run] }));
}

#[test]
fn websites_cannot_call_even_with_the_token() {
    let server = Running::start(None);
    let token = format!("Authorization: Bearer {TOKEN}");
    let own = format!("Host: {}", server.address);
    let same = format!("Origin: http://{}", server.address);
    for (headers, status) in [
        (vec![&*own], 200),
        (vec![&*own, &*same], 200),
        (vec!["Host: core.example.org:80"], 200),
        (
            vec!["Host: CORE.example.org", "Origin: http://core.example.org"],
            200,
        ),
        (vec![], 403),
        (vec!["Host: evil.example"], 403),
        (vec!["Host: localhost.evil.example"], 403),
        (
            vec!["Host: evil.example", "Origin: http://evil.example"],
            403,
        ),
        (vec!["Host: localhost", "Host: localhost"], 403),
        (vec![&*own, "Origin: http://evil.example"], 403),
        (vec![&*own, "Origin: http://localhost"], 403),
        (vec![&*own, "Origin: null"], 403),
        (vec![&*own, &*same, "Origin: http://evil.example"], 403),
    ] {
        let all = [&*headers, &[&*token]].concat();
        let (found, _) = server.send("GET /v1alpha1/hello", &all, "");
        assert_eq!(found, status, "{headers:?}");
    }
    // A request can also name the core in its first line. HTTP/2 always does.
    for (name, host, status) in [
        ("localhost", "Host: localhost", 200),
        ("localhost", "Host: LocalHost", 200),
        ("localhost", "Host: evil.example", 403),
        ("evil.example", "Host: localhost", 403),
        ("evil.example", "Host: evil.example", 403),
    ] {
        let line = format!("GET http://{name}/v1alpha1/hello");
        let (found, _) = server.send(&line, &[host, &token], "");
        assert_eq!(found, status, "{name} {host}");
    }
}

#[tokio::test]
async fn grpc_plays_a_run_and_streams_its_events() {
    let server = Running::start(None);
    let mut client = server.channel().await;
    let hello: HelloResponse = call(&mut client, "Hello", &HelloRequest {}).await.unwrap();
    assert_ne!(hello.version, "");
    let create = CreateRunRequest {
        scenario: PING.to_owned(),
        ..CreateRunRequest::default()
    };
    let run: Run = call(&mut client, "CreateRun", &create).await.unwrap();

    // A stream waits while nothing happens, and others can call meanwhile on the same connection.
    let all = StreamEventsRequest {
        run: run.run.clone(),
        ..StreamEventsRequest::default()
    };
    let mut answers = stream(&mut client, &all).await.unwrap();
    let nothing = tokio::time::timeout(Duration::from_millis(100), answers.message()).await;
    assert!(nothing.is_err());
    let play = PlayRequest {
        run: run.run.clone(),
        ..PlayRequest::default()
    };
    let _: Run = call(&mut client, "Play", &play).await.unwrap();
    let mut events = 0;
    while let Some(answer) = answers.message().await.unwrap() {
        events += StreamEventsResponse::decode(answer).unwrap().events.len();
    }
    assert_ne!(events, 0);
    let run = server.wait_for_end(&run.run);
    assert_eq!(run["events"], events.to_string());

    let error = call::<Run>(&mut client, "CreateRun", &CreateRunRequest::default()).await;
    assert_eq!(error.unwrap_err().code(), Code::InvalidArgument);
    let long = CreateRunRequest {
        scenario: "x".repeat(4 << 20),
        ..CreateRunRequest::default()
    };
    let error = call::<Run>(&mut client, "CreateRun", &long).await;
    assert_eq!(error.unwrap_err().code(), Code::OutOfRange);
    let error = call::<Run>(&mut client, "Destroy", &play).await;
    assert_eq!(error.unwrap_err().code(), Code::Unimplemented);
    let wrong = StreamEventsRequest {
        filter: Some(EventFilter {
            kinds: vec!["nothing".to_owned()],
            ..EventFilter::default()
        }),
        ..all
    };
    let error = stream(&mut client, &wrong).await;
    assert_eq!(error.unwrap_err().code(), Code::InvalidArgument);
}

/// One reads nothing of a stream that is too long for all buffers, and one waits in vain.
#[test]
fn slow_clients_stop_nobody() {
    let server = Running::start(None);
    for run in ["run-1", "run-2"] {
        assert_eq!(
            server.rest("POST /v1alpha1/runs", &body(GROUPS)).1["run"],
            run
        );
    }
    let _silent = [server.stream("run-1"), server.stream("run-2")];
    let (_, run) = server.rest("POST /v1alpha1/runs/run-1:play", "");
    assert_eq!(run["state"], "RUN_STATE_PLAYING");
    let run = server.wait_for_end("run-1");
    assert_ne!(run["events"], "0");
}

#[test]
fn there_is_a_limit_of_streams_and_each_ends_with_its_client() {
    let server = Running::start(None);
    server.rest("POST /v1alpha1/runs", &body(PING));
    let mut streams: Vec<_> = (0..256).map(|_| server.stream("run-1")).collect();
    assert!(streams.iter().all(|(_, status)| status == "HTTP/1.1 200"));
    assert_eq!(server.stream("run-1").1, "HTTP/1.1 429");
    streams.pop();
    let start = Instant::now();
    while server.stream("run-1").1 != "HTTP/1.1 200" {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
async fn encrypted_connections_need_the_right_certificate() {
    let certified = rcgen::generate_simple_self_signed(["core.example.org".to_owned()]).unwrap();
    let certificate = certified.cert.pem();
    let key = certified.signing_key.serialize_pem();
    let tls = Tls::new(certificate.as_bytes(), key.as_bytes()).unwrap();
    // It does not show the key.
    assert_eq!(format!("{tls:?}"), "Tls(..)");
    let server = Running::start(Some(tls));

    let endpoint = |trusted: &str| {
        let tls = ClientTlsConfig::new()
            .ca_certificate(Certificate::from_pem(trusted))
            .domain_name("core.example.org");
        let endpoint = Endpoint::from_shared(format!("https://{}", server.address)).unwrap();
        endpoint.tls_config(tls).unwrap()
    };
    let mut client = Grpc::new(endpoint(&certificate).connect().await.unwrap());
    let hello: HelloResponse = call(&mut client, "Hello", &HelloRequest {}).await.unwrap();
    assert_ne!(hello.version, "");

    let other = rcgen::generate_simple_self_signed(["core.example.org".to_owned()]).unwrap();
    assert!(endpoint(&other.cert.pem()).connect().await.is_err());
    // Whoever forgets the encryption gets nothing.
    let mut plain = TcpStream::connect(server.address).unwrap();
    let head = b"GET /v1alpha1/hello HTTP/1.1\r\nHost: localhost\r\n\r\n";
    plain.write_all(head).unwrap();
    let mut answer = Vec::new();
    let read = plain.read_to_end(&mut answer);
    assert!(read.is_err() || !answer.starts_with(b"HTTP"));

    // The start of TLS 1.2, as a client sends it: a random number, no session, one cipher suite
    // (TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256) and no compression.
    let mut old = TcpStream::connect(server.address).unwrap();
    old.write_all(&[22, 3, 1, 0, 45, 1, 0, 0, 41, 3, 3])
        .unwrap();
    old.write_all(&[7; 32]).unwrap();
    old.write_all(&[0, 0, 2, 0xC0, 0x2B, 1, 0]).unwrap();
    let mut answer = Vec::new();
    old.read_to_end(&mut answer).unwrap();
    // A fatal alert, and nothing else.
    assert_eq!(
        (answer[0], answer[5], answer.len()),
        (21, 2, 7),
        "{answer:?}"
    );

    // A page without encryption is another origin, also on the same address.
    for (scheme, refused) in [("https", None), ("http", Some(Code::PermissionDenied))] {
        client.ready().await.unwrap();
        let mut request = request(Vec::new(), Some(TOKEN));
        let origin = format!("{scheme}://{}", server.address);
        request
            .metadata_mut()
            .insert("origin", origin.parse().unwrap());
        let path = format!("/{SERVICE}/Hello").parse().unwrap();
        let answer = client.unary(request, path, Octets).await;
        assert_eq!(
            answer.err().map(|status| status.code()),
            refused,
            "{scheme}"
        );
    }

    let wrong = |chain: &[u8], key: &[u8]| Tls::new(chain, key).unwrap_err();
    assert_eq!(wrong(b"", key.as_bytes()), TlsError::Certificate);
    let no_key = wrong(certificate.as_bytes(), b"");
    assert_eq!(no_key, TlsError::Key);
    assert!(no_key.to_string().contains("no private key"), "{no_key}");
    let foreign = other.signing_key.serialize_pem();
    assert!(Tls::new(certificate.as_bytes(), foreign.as_bytes()).is_err());
}

#[test]
fn other_machines_cannot_reach_it_without_encryption() {
    for listen in ["0.0.0.0:0", "[::]:0", "192.0.2.1:0"] {
        let refused = Server::open(Settings {
            listen: listen.parse().unwrap(),
            names: Vec::new(),
            token: Token::new(TOKEN.to_owned()).unwrap(),
            tls: None,
        });
        let error = refused.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{listen}");
    }
    let certified = rcgen::generate_simple_self_signed(["core.example.org".to_owned()]).unwrap();
    let (certificate, key) = (certified.cert.pem(), certified.signing_key.serialize_pem());
    let opened = Server::open(Settings {
        listen: "0.0.0.0:0".parse().unwrap(),
        names: Vec::new(),
        token: Token::new(TOKEN.to_owned()).unwrap(),
        tls: Some(Tls::new(certificate.as_bytes(), key.as_bytes()).unwrap()),
    });
    assert!(opened.is_ok());
    // This machine in another form. It may not have IPv6, which is another error.
    let opened = Server::open(Settings {
        listen: "[::ffff:127.0.0.1]:0".parse().unwrap(),
        names: Vec::new(),
        token: Token::new(TOKEN.to_owned()).unwrap(),
        tls: None,
    });
    let error = opened.err().map(|error| error.kind());
    assert_ne!(error, Some(std::io::ErrorKind::InvalidInput));
}

#[test]
fn it_ends_although_clients_wait_and_tells_them() {
    let server = Running::start(None);
    server.rest("POST /v1alpha1/runs", &body(PING));
    let mut waiting = [server.stream("run-1").0, server.stream("run-1").0];
    let start = Instant::now();
    drop(server);
    // It does not wait longer than it has to, which would be three seconds.
    assert!(start.elapsed() < Duration::from_secs(3));
    for stream in &mut waiting {
        let mut rest = String::new();
        stream.read_to_string(&mut rest).unwrap();
        assert!(rest.contains(r#""status":"UNAVAILABLE""#), "{rest}");
        // The last piece of an answer that is complete.
        assert!(rest.ends_with("0\r\n\r\n"), "{rest}");
    }
}

#[test]
fn the_client_trusts_only_the_certificates_that_it_got() {
    let certified = rcgen::generate_simple_self_signed(["core.example.org".to_owned()]).unwrap();
    let (certificate, key) = (certified.cert.pem(), certified.signing_key.serialize_pem());
    let tls = Tls::new(certificate.as_bytes(), key.as_bytes()).unwrap();
    let encrypted = Running::start(Some(tls));
    let open = Running::start(None);
    let ask = |address: String, trusted: Option<&str>| {
        let token = Token::new(TOKEN.to_owned()).unwrap();
        let client = Client::new(&address, token, trusted.map(str::as_bytes))?;
        let calls = calls();
        let hello = calls.iter().find(|call| call.name() == "Hello").unwrap();
        let mut answer = Value::Null;
        client.call(
            hello,
            &[],
            || false,
            |it| {
                answer = it;
                ControlFlow::Continue(())
            },
        )?;
        assert_eq!(answer["mode"], "MODE_SIM");
        Ok::<_, Failure>(())
    };
    let port = encrypted.address.port();
    // The certificate is not for this address.
    let wrong = ask(format!("https://127.0.0.1:{port}"), Some(&certificate)).unwrap_err();
    assert!(matches!(wrong, Failure::Connection(_)), "{wrong}");
    let certified = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let (certificate, key) = (certified.cert.pem(), certified.signing_key.serialize_pem());
    let tls = Tls::new(certificate.as_bytes(), key.as_bytes()).unwrap();
    let encrypted = Running::start(Some(tls));
    let address = format!("https://{}", encrypted.address);
    ask(address.clone(), Some(&certificate)).unwrap();
    let other = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let wrong = ask(address.clone(), Some(&other.cert.pem())).unwrap_err();
    assert!(matches!(wrong, Failure::Connection(_)), "{wrong}");
    for (address, trusted) in [
        (address.clone(), None),
        (format!("http://{}", open.address), Some(&*certificate)),
        (format!("http://{}/v1", open.address), None),
        (open.address.to_string(), None),
    ] {
        let wrong = ask(address, trusted).unwrap_err();
        assert!(matches!(wrong, Failure::Address(_)), "{wrong}");
    }
    let wrong = ask(address, Some("no certificate")).unwrap_err();
    assert!(matches!(wrong, Failure::Certificates), "{wrong}");
    ask(format!("http://{}/", open.address), None).unwrap();
}

/// Something else than a core, which answers one call with `text`, again and again if it is
/// `endless`. Returns its address.
fn pretend(text: &'static str, endless: bool) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        let mut head = BufReader::new(connection.try_clone().unwrap()).lines();
        while !head.next().unwrap().unwrap().is_empty() {}
        write!(connection, "HTTP/1.1 200 OK\r\n").unwrap();
        if endless {
            write!(connection, "\r\n").unwrap();
            // Until the client has enough.
            while connection.write_all(text.as_bytes()).is_ok() {}
        } else {
            let length = text.len();
            write!(connection, "Content-Length: {length}\r\n\r\n{text}").unwrap();
        }
    });
    (address, server)
}

#[test]
fn only_a_stream_ends_early() {
    for (name, expected) in [("GetRun", 1), ("StreamEvents", 0)] {
        let (address, server) = pretend("{\"result\": {}}\n", false);
        let token = Token::new(TOKEN.to_owned()).unwrap();
        let client = Client::new(&address, token, None).unwrap();
        let calls = calls();
        let call = calls.iter().find(|call| call.name() == name).unwrap();
        let run = ("run".to_owned(), "run-1".to_owned());
        let mut answers = 0;
        let each = |_| {
            answers += 1;
            ControlFlow::Continue(())
        };
        client.call(call, &[run], || true, each).unwrap();
        assert_eq!(answers, expected, "{name}");
        // It waits forever if nobody asks for the stream.
        drop(server);
    }
}

#[test]
fn the_client_does_not_read_without_end() {
    const SPACES: &str = match std::str::from_utf8(&[b' '; 1 << 20]) {
        Ok(spaces) => spaces,
        Err(_) => panic!(),
    };
    for name in ["ListRuns", "StreamEvents"] {
        let (address, server) = pretend(SPACES, true);
        let token = Token::new(TOKEN.to_owned()).unwrap();
        let client = Client::new(&address, token, None).unwrap();
        let calls = calls();
        let call = calls.iter().find(|call| call.name() == name).unwrap();
        let run = ("run".to_owned(), "run-1".to_owned());
        let fields = if call.is_stream() { vec![run] } else { vec![] };
        let failure = client.call(call, &fields, || false, |_| ControlFlow::Continue(()));
        drop(client);
        server.join().unwrap();
        let failure = failure.unwrap_err().to_string();
        assert!(failure.ends_with("it is too long"), "{name}: {failure}");
    }
}

#[test]
fn the_client_notices_a_stream_that_ends_in_the_middle_of_a_line() {
    let body = "{\"result\": {\"cursor\": \"1\"}}\n{\"result";
    let (address, server) = pretend(body, false);
    let token = Token::new(TOKEN.to_owned()).unwrap();
    let client = Client::new(&address, token, None).unwrap();
    let calls = calls();
    let stream = calls.iter().find(|call| call.name() == "StreamEvents");
    let mut answers = Vec::new();
    let failure = client.call(
        stream.unwrap(),
        &[("run".to_owned(), "run-1".to_owned())],
        || false,
        |answer| {
            answers.push(answer);
            ControlFlow::Continue(())
        },
    );
    server.join().unwrap();
    let failure = failure.unwrap_err();
    assert_eq!(answers, [json!({ "cursor": "1" })], "{failure}");
    assert!(
        matches!(&failure, Failure::Answer(it) if it.contains("middle")),
        "{failure}"
    );
}
