//! Connections, and what they may take up.

use std::convert::Infallible;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::future::{Either, select};
use http::{Request, Response};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{sleep, timeout};
use tonic::Status;
use tonic::body::Body;

use crate::budget::{Budget, Connection, Counted, Kept};
use crate::core::Core;
use crate::rest::{self, Routes};
use crate::{Settings, grpc, guard};

/// The most octets of a request, which leaves room for a long scenario as JSON.
pub(crate) const MAX_REQUEST: usize = 4 << 20;
/// After this time without a packet, the system looks whether the other machine is still there.
const KEEPALIVE: Duration = Duration::from_secs(60);
/// The calls at the same time on one connection.
const MAX_CALLS: u32 = 100;
/// The most octets of HTTP/1.1 that wait to be read, so also of the headers of a request.
const MAX_WAITING: usize = 64 << 10;

/// What clients may take up.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    connections: u16,
    /// The octets that all calls together can hold, roughly: requests until they are answered, and
    /// answers until the clients have them. Streams count until they start, and have a limit of
    /// their own.
    octets: usize,
    /// How many long messages of calls are translated to or from JSON at the same time.
    long_calls: usize,
    /// The same for streams, so that nobody has to wait for those who read whole runs.
    long_streams: usize,
    /// How long a client can take to show the token on a new connection. Otherwise, strangers could
    /// hold all of them.
    time_to_prove: Duration,
    /// How long a client can take to send a request, and the core to begin its answer. Also how
    /// long the client can then take to read it, or else it would hold the memory for all others.
    time_to_answer: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 512,
            octets: 64 << 20,
            long_calls: 2,
            long_streams: 2,
            time_to_prove: Duration::from_secs(10),
            time_to_answer: Duration::from_secs(60),
        }
    }
}

struct Server {
    settings: Arc<Settings>,
    limits: Limits,
    core: Core,
    routes: Routes,
    budget: Arc<Budget>,
}

/// Accepts clients until the sender of `ended` is gone. Then it returns once each client has got
/// the end of its answers.
pub(crate) async fn listen(
    listener: TcpListener,
    settings: Arc<Settings>,
    limits: Limits,
    core: Core,
    mut ended: watch::Receiver<()>,
) {
    let tls = settings.tls.as_ref().map(crate::Tls::acceptor);
    let server = Arc::new(Server {
        settings,
        limits,
        core,
        routes: Routes::new(limits.long_calls, limits.long_streams),
        budget: Budget::new(limits.octets),
    });
    let connections = Arc::new(Semaphore::new(limits.connections.into()));
    loop {
        let next = {
            let next = pin!(accept(&listener, &connections));
            match select(next, pin!(ended.changed())).await {
                Either::Left((next, _)) => next,
                Either::Right(_) => None,
            }
        };
        let Some((connection, permit)) = next else {
            break;
        };
        let (server, tls, ended) = (Arc::clone(&server), tls.clone(), ended.clone());
        tokio::spawn(async move {
            let is_trusted = Arc::new(AtomicBool::new(false));
            let serving = {
                let is_trusted = Arc::clone(&is_trusted);
                async move {
                    prepare(&connection);
                    if let Some(tls) = tls {
                        if let Ok(connection) = tls.accept(connection).await {
                            serve(connection, server, is_trusted, ended).await;
                        }
                    } else {
                        serve(connection, server, is_trusted, ended).await;
                    }
                }
            };
            tokio::pin!(serving);
            if timeout(limits.time_to_prove, &mut serving).await.is_err()
                && is_trusted.load(Ordering::Relaxed)
            {
                serving.await;
            }
            drop(permit);
        });
    }
    drop(listener);
    #[expect(
        clippy::let_underscore_must_use,
        reason = "it only fails if the semaphore is closed, which nobody does"
    )]
    let _ = connections.acquire_many(limits.connections.into()).await;
}

/// Waits for the next client, once there is room for one.
async fn accept(
    listener: &TcpListener,
    connections: &Arc<Semaphore>,
) -> Option<(TcpStream, OwnedSemaphorePermit)> {
    let permit = Arc::clone(connections).acquire_owned().await.ok()?;
    loop {
        if let Ok((connection, _)) = listener.accept().await {
            return Some((connection, permit));
        }
        // One that is gone already, or the system has no room for more at the moment.
        sleep(Duration::from_millis(100)).await;
    }
}

fn prepare(connection: &TcpStream) {
    // Both only make things better, so the connection works without them too.
    let keepalive = TcpKeepalive::new().with_time(KEEPALIVE);
    #[expect(clippy::let_underscore_must_use, reason = "see above")]
    let _ = SockRef::from(connection).set_tcp_keepalive(&keepalive);
    #[expect(clippy::let_underscore_must_use, reason = "see above")]
    let _ = connection.set_nodelay(true);
}

async fn serve(
    connection: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    server: Arc<Server>,
    is_trusted: Arc<AtomicBool>,
    mut ended: watch::Receiver<()>,
) {
    let limit = server.limits.time_to_answer;
    let calls = Arc::new(Connection::default());
    let of_client = Arc::clone(&calls);
    let service = service_fn(move |request| {
        let (server, is_trusted) = (Arc::clone(&server), Arc::clone(&is_trusted));
        let calls = Arc::clone(&of_client);
        async move { Ok::<_, Infallible>(answer(request, &server, &is_trusted, &calls).await) }
    });
    let stalled = async {
        while !calls.has_waited(limit) {
            sleep(limit / 4).await;
        }
    };
    let mut http = auto::Builder::new(TokioExecutor::new());
    http.http1()
        .timer(TokioTimer::new())
        .max_buf_size(MAX_WAITING);
    http.http2()
        .timer(TokioTimer::new())
        .max_concurrent_streams(MAX_CALLS);
    let connection = pin!(http.serve_connection(TokioIo::new(connection), service));
    let (stalled, ended) = (pin!(stalled), pin!(ended.changed()));
    let stop = select(stalled, ended);
    let Either::Right((Either::Right(_), mut connection)) = select(connection, stop).await else {
        // It is over, or its client does not read.
        return;
    };
    // It finishes the answers that it has begun.
    connection.as_mut().graceful_shutdown();
    #[expect(
        clippy::let_underscore_must_use,
        reason = "clients that break off or send nonsense are not our problem"
    )]
    let _ = connection.await;
}

/// How long the path, the query and the headers of a request are.
fn octets_of(request: &http::request::Parts) -> usize {
    let headers = request.headers.iter();
    let headers = headers.map(|(name, value)| name.as_str().len() + value.len());
    let path = request.uri.path_and_query();
    headers.sum::<usize>() + path.map_or(0, |path| path.as_str().len())
}

async fn answer(
    request: Request<Incoming>,
    server: &Server,
    is_trusted: &AtomicBool,
    calls: &Arc<Connection>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let is_grpc = grpc::is_grpc(&parts);
    let fail = |status: Status| {
        if is_grpc {
            status.into_http()
        } else {
            rest::failure(&status)
        }
    };
    if let Err(status) = guard::check(&parts, &server.settings) {
        return fail(status);
    }
    is_trusted.store(true, Ordering::Relaxed);
    let held = match server.budget.start(calls, octets_of(&parts)) {
        Ok(held) => held,
        Err(status) => return fail(status),
    };
    let body = Counted {
        body,
        held: Arc::clone(&held),
    };
    let core = server.core.clone();
    let answer = async {
        if is_grpc {
            grpc::answer(parts, body, server.routes.service(), core).await
        } else {
            rest::answer(&parts, body, &server.routes, core).await
        }
    };
    let answer = timeout(server.limits.time_to_answer, answer).await;
    let answer = answer.unwrap_or_else(|_| fail(Status::deadline_exceeded("this took too long")));
    calls.answered(&held);
    answer.map(|body| Body::new(Kept::new(body, held)))
}

#[cfg(test)]
mod tests {
    use rusty_core_control::Control;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::Token;
    use crate::budget::CALL;
    use crate::core::{connect, run};

    const TOKEN: &str = "a-token-of-32-characters-or-more";
    const LIMITS: Limits = Limits {
        connections: 2,
        octets: 100_000,
        long_calls: 2,
        long_streams: 2,
        time_to_prove: Duration::from_millis(300),
        time_to_answer: Duration::from_millis(300),
    };
    const JSON: &str = "application/json";
    /// Much longer than the limits, so that a slow machine does not matter.
    const LONG: Duration = Duration::from_secs(20);

    /// Runs as long as the test, whose runtime ends the tasks.
    async fn start(limits: Limits) -> std::net::SocketAddr {
        let (address, running, _) = start_until(limits).await;
        // It is never dropped, so the server goes on.
        std::mem::forget(running);
        address
    }

    /// Runs until somebody drops the sender.
    async fn start_until(
        limits: Limits,
    ) -> (std::net::SocketAddr, watch::Sender<()>, JoinHandle<()>) {
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            names: Vec::new(),
            token: Token::new(TOKEN.to_owned()).unwrap(),
            tls: None,
        };
        let listener = TcpListener::bind(settings.listen).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (core, commands) = connect();
        std::thread::spawn(move || {
            run(
                Control::new(rusty_core_control::Limits::default()),
                commands,
            );
        });
        let (running, ended) = watch::channel(());
        let server = listen(listener, Arc::new(settings), limits, core, ended);
        (address, running, tokio::spawn(server))
    }

    #[test]
    fn the_whole_head_of_a_request_counts() {
        let request = Request::get("http://localhost/a?b=c").header("x-long", "1234");
        let (parts, ()) = request.body(()).unwrap().into_parts();
        assert_eq!(octets_of(&parts), "/a?b=c".len() + "x-long".len() + 4);
    }

    #[tokio::test]
    async fn long_headers_use_up_what_calls_share() {
        let limits = Limits {
            octets: 40 << 10,
            ..LIMITS
        };
        let address = start(limits).await;
        for (length, expected) in [(1, "HTTP/1.1 400"), (60 << 10, "HTTP/1.1 429")] {
            let mut client = TcpStream::connect(address).await.unwrap();
            let long = format!("\r\nX-Long: {}\r\n\r\n{{}}", "x".repeat(length));
            let create = head("POST /v1alpha1/runs", 2, TOKEN).replace("\r\n\r\n", &long);
            client.write_all(create.as_bytes()).await.unwrap();
            assert_eq!(status(&mut client).await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn the_end_waits_for_answers_that_have_begun() {
        let limits = Limits {
            time_to_answer: LONG,
            ..LIMITS
        };
        let (address, running, mut server) = start_until(limits).await;
        let hello = head("GET /v1alpha1/hello", 0, TOKEN);
        let mut client = TcpStream::connect(address).await.unwrap();
        // The second request is still on its way.
        client.write_all(hello.as_bytes()).await.unwrap();
        assert_eq!(status(&mut client).await.unwrap(), "HTTP/1.1 200");
        let half = head("POST /v1alpha1/runs", 100, TOKEN);
        client.write_all(half.as_bytes()).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        drop(running);
        let early = timeout(Duration::from_millis(200), &mut server).await;
        assert!(early.is_err(), "somebody still waits");
        drop(client);
        timeout(LONG, server).await.unwrap().unwrap();
    }

    fn head(line: &str, length: usize, token: &str) -> String {
        format!(
            "{line} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\n\
             Content-Type: application/json\r\nAuthorization: Bearer {token}\r\n\r\n"
        )
    }

    /// Returns the whole answer to a request.
    async fn ask(address: std::net::SocketAddr, line: &str, body: &str) -> String {
        let mut client = TcpStream::connect(address).await.unwrap();
        let close = "\r\nConnection: close\r\n\r\n";
        let head = head(line, body.len(), TOKEN).replace("\r\n\r\n", close);
        client.write_all((head + body).as_bytes()).await.unwrap();
        let mut answer = String::new();
        let read = timeout(LONG, client.read_to_string(&mut answer)).await;
        read.unwrap().unwrap();
        answer
    }

    /// Returns the status of the next answer, or nothing if the server hangs up.
    async fn status(client: &mut TcpStream) -> Option<String> {
        let mut start = [0; 12];
        let read = timeout(LONG, client.read_exact(&mut start)).await.unwrap();
        read.ok()
            .map(|_| String::from_utf8(start.to_vec()).unwrap())
    }

    /// Neither shows in what clients get: one ends connections whose client is gone without a
    /// word, the other sends small answers without a delay.
    #[tokio::test]
    async fn connections_are_prepared() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap()).await;
        let (connection, _) = listener.accept().await.unwrap();
        prepare(&connection);
        assert!(connection.nodelay().unwrap());
        assert!(SockRef::from(&connection).keepalive().unwrap());
    }

    #[tokio::test]
    async fn strangers_cannot_hold_the_connections() {
        let address = start(LIMITS).await;
        let mut silent = TcpStream::connect(address).await.unwrap();
        let mut wrong = TcpStream::connect(address).await.unwrap();
        let hello = head("GET /v1alpha1/hello", 0, "wrong");
        wrong.write_all(hello.as_bytes()).await.unwrap();
        let mut answer = vec![0; 1024];
        let read = wrong.read(&mut answer).await.unwrap();
        let answer = String::from_utf8_lossy(&answer[..read]);
        assert!(answer.starts_with("HTTP/1.1 401"), "{answer}");
        assert!(answer.contains("www-authenticate: Bearer"), "{answer}");

        // It waits until one of the others is cut off.
        let mut client = TcpStream::connect(address).await.unwrap();
        let hello = head("GET /v1alpha1/hello", 0, TOKEN);
        client.write_all(hello.as_bytes()).await.unwrap();
        assert_eq!(status(&mut client).await.unwrap(), "HTTP/1.1 200");
        assert_eq!(status(&mut silent).await, None);
        let mut rest = Vec::new();
        let read = timeout(LONG, wrong.read_to_end(&mut rest)).await;
        assert!(read.is_ok(), "it still has a connection");

        // Who has shown the token may be silent for longer.
        sleep(LIMITS.time_to_prove * 2).await;
        let last = hello.replace("\r\n\r\n", "\r\nConnection: close\r\n\r\n");
        client.write_all(last.as_bytes()).await.unwrap();
        let mut answers = Vec::new();
        client.read_to_end(&mut answers).await.unwrap();
        let answers = String::from_utf8(answers).unwrap();
        assert!(answers.contains("HTTP/1.1 200"), "{answers}");
    }

    #[tokio::test]
    async fn there_is_a_limit_of_connections() {
        let address = start(LIMITS).await;
        let hello = head("GET /v1alpha1/hello", 0, TOKEN);
        let mut clients = Vec::new();
        for _ in 0..LIMITS.connections {
            let mut client = TcpStream::connect(address).await.unwrap();
            client.write_all(hello.as_bytes()).await.unwrap();
            assert_eq!(status(&mut client).await.unwrap(), "HTTP/1.1 200");
            clients.push(client);
        }
        let mut next = TcpStream::connect(address).await.unwrap();
        next.write_all(hello.as_bytes()).await.unwrap();
        let answer = timeout(LIMITS.time_to_prove * 2, next.readable()).await;
        assert!(answer.is_err(), "it got an answer");
        clients.pop();
        assert_eq!(status(&mut next).await.unwrap(), "HTTP/1.1 200");
    }

    #[tokio::test]
    async fn a_request_does_not_take_forever() {
        let address = start(LIMITS).await;
        let mut client = TcpStream::connect(address).await.unwrap();
        let head = head("POST /v1alpha1/runs", 100, TOKEN);
        client.write_all(head.as_bytes()).await.unwrap();
        assert_eq!(status(&mut client).await.unwrap(), "HTTP/1.1 504");
    }
    #[tokio::test]
    async fn all_calls_together_have_a_limit() {
        let limits = Limits {
            connections: 10,
            octets: 50_000,
            time_to_answer: LONG,
            ..LIMITS
        };
        let address = start(limits).await;
        let mut waiting = Vec::new();
        for _ in 0..4 {
            let mut client = TcpStream::connect(address).await.unwrap();
            let head = head("POST /v1alpha1/runs", 100, TOKEN);
            client.write_all(head.as_bytes()).await.unwrap();
            waiting.push(client);
        }
        let until = async |wanted: &str| {
            let hello = head("GET /v1alpha1/hello", 0, TOKEN);
            let mut found = String::new();
            while found != wanted {
                let mut client = TcpStream::connect(address).await.unwrap();
                client.write_all(hello.as_bytes()).await.unwrap();
                found = status(&mut client).await.unwrap();
            }
        };
        let refused = timeout(LONG, until("HTTP/1.1 429")).await;
        refused.expect("there is a limit");
        drop(waiting);
        let answered = timeout(LONG, until("HTTP/1.1 200")).await;
        answered.expect("it goes on");
    }

    #[tokio::test]
    async fn long_messages_have_threads_of_their_own() {
        const HELLO: &str = "GET /v1alpha1/hello";
        const CREATE: &str = "POST /v1alpha1/runs";
        const NODES: &str = "GET /v1alpha1/runs/run-1/nodes?page_size=1000";
        const EVENTS: &str = "GET /v1alpha1/runs/run-1/events?stop_at_newest=true";
        let scenario = include_str!("../../../../scenarios/two-groups.yaml")
            .replace("count: 30", "count: 600")
            .replace("gap: 100ms", "gap: 10ms");
        let short = serde_json::json!({ "scenario": scenario }).to_string();
        let padded = format!("{scenario}\n# {}", "x".repeat(20_000));
        let long = serde_json::json!({ "scenario": padded }).to_string();
        // Not longer than needed for what never comes.
        let wait = |threads| {
            if threads == 0 {
                Duration::from_secs(2)
            } else {
                LONG
            }
        };
        for (long_calls, long_streams) in [(0, 1), (1, 0)] {
            let limits = Limits {
                connections: 9,
                octets: 1 << 20,
                long_calls,
                long_streams,
                time_to_answer: wait(long_calls),
                ..LIMITS
            };
            let address = start(limits).await;
            let answer = ask(address, CREATE, &short).await;
            assert!(answer.contains("run-1"), "{answer}");
            let play = "POST /v1alpha1/runs/run-1:play";
            ask(address, play, "{\"until_ns\":\"3000000000\"}").await;
            while !ask(address, "GET /v1alpha1/runs/run-1", "")
                .await
                .contains("PAUSED")
            {}

            // Without a thread, long messages wait until their time is up.
            let status = if long_calls == 0 {
                "HTTP/1.1 504"
            } else {
                "HTTP/1.1 200"
            };
            for (line, body) in [(CREATE, &*long), (NODES, "")] {
                let answer = ask(address, line, body).await;
                assert!(answer.starts_with(status), "{line} {}", answer.len());
            }
            let events = timeout(wait(long_streams), ask(address, EVENTS, "")).await;
            let has_ended = matches!(&events, Ok(events) if events.contains("\"result\""));
            assert_eq!(has_ended, long_streams > 0);
            let answer = ask(address, HELLO, "").await;
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        }
    }

    /// Goes through the sizes around the limit, where the answer is what goes beyond it.
    #[tokio::test]
    async fn a_call_that_did_something_is_never_refused() {
        // One after the other, so that nobody else holds anything.
        let address = start(Limits {
            connections: 1,
            time_to_answer: LONG,
            ..LIMITS
        })
        .await;
        let scenario = include_str!("../../../../scenarios/one-gnb.yaml");
        let create = serde_json::json!({ "scenario": scenario }).to_string();
        let limit = LIMITS.octets / 4 * 5 - crate::budget::CALL;
        let mut statuses = rusty_core_types::collections::BTreeSet::new();
        for length in (limit - 1500..=limit).step_by(100) {
            let padded = create.clone() + &" ".repeat(length - create.len());
            let answer = ask(address, "POST /v1alpha1/runs", &padded).await;
            let status = &answer[..12];
            let runs = ask(address, "GET /v1alpha1/runs", "").await;
            let exists = runs.contains("\"run-");
            assert_eq!(status == "HTTP/1.1 200", exists, "{length} {answer} {runs}");
            if let Some((_, run)) = runs.split_once("\"run\":\"") {
                let run = run.split('"').next().unwrap();
                let delete = format!("DELETE /v1alpha1/runs/{run}");
                let deleted = ask(address, &delete, "").await;
                assert!(deleted.starts_with("HTTP/1.1 200"), "{deleted}");
            }
            statuses.insert(status.to_owned());
        }
        assert!(statuses.iter().eq(["HTTP/1.1 200", "HTTP/1.1 429"]));
    }

    #[tokio::test]
    async fn requests_count_while_they_arrive() {
        let address = start(LIMITS).await;
        let grpc = "POST /rusty_core.control.v1alpha1.ControlService/CreateRun";
        for (line, content, refused) in [
            ("POST /v1alpha1/runs", "application/json", "HTTP/1.1 429"),
            (grpc, "application/grpc", "grpc-status: 8"),
        ] {
            let mut client = TcpStream::connect(address).await.unwrap();
            let head = head(line, 1 << 20, TOKEN).replace("application/json", content);
            client.write_all(head.as_bytes()).await.unwrap();
            // The start of a message of gRPC. It is no JSON either way.
            client.write_all(&[0, 0, 15, 0, 0]).await.unwrap();
            client.write_all(&vec![0; 109_000]).await.unwrap();
            // Alone, so that the server leaves nothing unread, which would reset the connection.
            sleep(Duration::from_millis(50)).await;
            client.write_all(&[0]).await.unwrap();
            let mut answer = vec![0; 1024];
            let read = timeout(LONG, client.read(&mut answer)).await.unwrap();
            let answer = String::from_utf8_lossy(&answer[..read.unwrap()]);
            assert!(answer.contains(refused), "{answer}");
        }
    }

    #[tokio::test]
    async fn headers_have_a_limit() {
        let mut client = TcpStream::connect(start(LIMITS).await).await.unwrap();
        let long = format!("\r\nX-Long: {}\r\n\r\n", "x".repeat(128 << 10));
        let hello = head("GET /v1alpha1/hello", 0, TOKEN).replace("\r\n\r\n", &long);
        client.write_all(hello.as_bytes()).await.unwrap();
        assert_eq!(status(&mut client).await.unwrap(), "HTTP/1.1 431");
    }

    #[tokio::test]
    async fn grpc_is_only_for_its_service_and_its_encoding() {
        let address = start(Limits {
            connections: 9,
            ..LIMITS
        })
        .await;
        let service = "rusty_core.control.v1alpha1.ControlService";
        for (content, service, is_right) in [
            ("application/grpc", service, true),
            ("application/grpc+proto", service, true),
            ("application/grpc+json", service, false),
            ("application/grpc-web", service, false),
            ("application/grpc", "any.thing", false),
        ] {
            let line = format!("POST /{service}/Hello");
            let mut client = TcpStream::connect(address).await.unwrap();
            // An empty message, after its length.
            let request = head(&line, 5, TOKEN)
                .replace("application/json", content)
                .replace("\r\n\r\n", "\r\nConnection: close\r\n\r\n\0\0\0\0\0");
            client.write_all(request.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            let read = timeout(LONG, client.read_to_end(&mut answer)).await;
            read.unwrap().unwrap();
            let answer = String::from_utf8_lossy(&answer);
            // It is UNIMPLEMENTED.
            assert_eq!(
                !answer.contains("grpc-status: 12"),
                is_right,
                "{content} {answer}"
            );
        }
    }

    /// The server says so at the start, and hyper refuses what goes beyond it.
    #[tokio::test]
    async fn a_connection_has_a_limit_of_calls() {
        let mut client = TcpStream::connect(start(LIMITS).await).await.unwrap();
        let settings = [0, 0, 0, 4, 0, 0, 0, 0, 0];
        let hello = [&b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"[..], &settings].concat();
        client.write_all(&hello).await.unwrap();
        // The length of three octets, the type, flags, and the stream of four octets.
        let mut frame = [0; 9];
        client.read_exact(&mut frame).await.unwrap();
        assert_eq!(frame[3], 4, "it starts with its settings");
        let length = u32::from_be_bytes([0, frame[0], frame[1], frame[2]]);
        let mut settings = vec![0; length as usize];
        client.read_exact(&mut settings).await.unwrap();
        // SETTINGS_MAX_CONCURRENT_STREAMS (IETF RFC 9113 §6.5.2).
        let mut limits = settings.chunks(6).filter(|it| it[..2] == [0, 3]);
        assert_eq!(limits.next().unwrap()[2..], 100_u32.to_be_bytes());
    }

    /// The start of a connection of HTTP/2, on which the server may send this many octets of each
    /// answer.
    fn start_of_http2(window: u32) -> Vec<u8> {
        // SETTINGS_INITIAL_WINDOW_SIZE. The connection has a window of its own.
        let settings = [0, 0, 6, 4, 0, 0, 0, 0, 0, 0, 4];
        let window = window.to_be_bytes();
        [&b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"[..], &settings, &window].concat()
    }

    /// Asks for the first answer of the API.
    fn hello_of_http2(stream: u32, token: &str, content: &str) -> Vec<u8> {
        // GET and http, from the static table of HPACK, and then fields as text.
        let mut fields = vec![0x82, 0x86];
        for (name, value) in [
            (":path", "/v1alpha1/hello"),
            (":authority", "localhost"),
            ("authorization", &format!("Bearer {token}")),
            ("content-type", content),
        ] {
            fields.push(0);
            for text in [name, value] {
                fields.push(u8::try_from(text.len()).unwrap());
                fields.extend(text.as_bytes());
            }
        }
        // HEADERS, which end the request.
        let mut frame = vec![0, 0, u8::try_from(fields.len()).unwrap(), 1, 5];
        frame.extend(stream.to_be_bytes());
        frame.extend(fields);
        frame
    }

    /// A server for one client, between which hardly anything fits.
    fn serve_one(octets: usize) -> (tokio::io::DuplexStream, Arc<Server>, watch::Sender<()>) {
        let (core, commands) = connect();
        std::thread::spawn(move || {
            run(
                Control::new(rusty_core_control::Limits::default()),
                commands,
            );
        });
        let settings = Settings {
            listen: "127.0.0.1:0".parse().unwrap(),
            names: Vec::new(),
            token: Token::new(TOKEN.to_owned()).unwrap(),
            tls: None,
        };
        let limits = Limits {
            octets,
            time_to_answer: LONG,
            ..LIMITS
        };
        let server = Arc::new(Server {
            settings: Arc::new(settings),
            limits,
            core,
            routes: Routes::new(limits.long_calls, limits.long_streams),
            budget: Budget::new(limits.octets),
        });
        let (client, connection) = tokio::io::duplex(64);
        let (running, ended) = watch::channel(());
        let serving = serve(connection, Arc::clone(&server), Arc::default(), ended);
        let _: JoinHandle<()> = tokio::spawn(serving);
        (client, server, running)
    }

    #[tokio::test]
    async fn answers_over_http2_count_until_they_are_sent() {
        // There is room for more, because a refusal would be so short that the connection takes it.
        let (mut client, server, _running) = serve_one(1 << 20);
        client.write_all(&start_of_http2(60_000)).await.unwrap();
        for stream in [1, 3] {
            let hello = hello_of_http2(stream, TOKEN, JSON);
            client.write_all(&hello).await.unwrap();
        }
        let hold_both = || server.budget.held() >= 2 * CALL;
        let begun = timeout(LONG, async {
            while !hold_both() {
                sleep(Duration::from_millis(1)).await;
            }
        });
        begun.await.expect("both are answered");
        // There is a window for all answers, so the connection has taken them long ago.
        sleep(Duration::from_millis(200)).await;
        assert!(hold_both(), "nobody has read them");
        drop(client);
        let emptied = timeout(LONG, async {
            while server.budget.held() > 0 {
                sleep(Duration::from_millis(1)).await;
            }
        });
        emptied.await.expect("nobody waits for them any more");
    }

    /// Not even those that count nowhere, because their client has not shown the token.
    #[tokio::test]
    async fn refusals_do_not_pile_up() {
        // An answer over gRPC is only headers.
        for content in [JSON, "application/grpc"] {
            let (mut client, _server, _running) = serve_one(1 << 20);
            client.write_all(&start_of_http2(60_000)).await.unwrap();
            let mut sent = 0;
            let sending = async {
                for number in 0..5000 {
                    let hello = hello_of_http2(2 * number + 1, "wrong", content);
                    if client.write_all(&hello).await.is_err() {
                        break;
                    }
                    sent += 1;
                }
            };
            // The server stops to read, or hangs up.
            let ended = timeout(Duration::from_secs(2), sending).await;
            assert!((100..2000).contains(&sent), "{content}: {sent}, {ended:?}");
        }
    }

    #[tokio::test]
    async fn an_answer_does_not_wait_forever_for_its_client() {
        let limits = Limits {
            time_to_answer: Duration::from_secs(3),
            ..LIMITS
        };
        let mut client = TcpStream::connect(start(limits).await).await.unwrap();
        // The server may not send a body.
        let hello = [start_of_http2(0), hello_of_http2(1, TOKEN, JSON)].concat();
        client.write_all(&hello).await.unwrap();
        let mut frames = Vec::new();
        // The server looks more often than the time is long.
        let read = timeout(limits.time_to_answer * 3, client.read_to_end(&mut frames)).await;
        read.expect("it hangs up").unwrap();
        let headers = frames.windows(9).any(|it| it[3..] == [1, 4, 0, 0, 0, 1]);
        assert!(headers, "{frames:?}");
    }
}
