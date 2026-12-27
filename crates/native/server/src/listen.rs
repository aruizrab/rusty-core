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

use crate::core::Core;
use crate::rest::{self, Routes};
use crate::{Settings, grpc, guard};

/// The most octets of a request, which leaves room for a long scenario as JSON.
pub(crate) const MAX_REQUEST: usize = 4 << 20;
/// After this time without a packet, the system looks whether the other machine is still there.
const KEEPALIVE: Duration = Duration::from_secs(60);
/// The calls at the same time on one connection.
const MAX_CALLS: u32 = 100;

/// What clients may take up.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    connections: u16,
    /// How long a client can take to show the token on a new connection. Otherwise, strangers could
    /// hold all of them.
    time_to_prove: Duration,
    /// How long a client can take to send a request, and the core to begin its answer.
    time_to_answer: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 512,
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
        routes: Routes::new(),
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
    let service = service_fn(move |request| {
        let (server, is_trusted) = (Arc::clone(&server), Arc::clone(&is_trusted));
        async move { Ok::<_, Infallible>(answer(request, &server, &is_trusted).await) }
    });
    let mut http = auto::Builder::new(TokioExecutor::new());
    http.http1().timer(TokioTimer::new());
    http.http2()
        .timer(TokioTimer::new())
        .max_concurrent_streams(MAX_CALLS);
    let connection = pin!(http.serve_connection(TokioIo::new(connection), service));
    let Either::Right((_, mut connection)) = select(connection, pin!(ended.changed())).await else {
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

async fn answer(
    request: Request<Incoming>,
    server: &Server,
    is_trusted: &AtomicBool,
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
    let core = server.core.clone();
    let answer = async {
        if is_grpc {
            let request = Request::from_parts(parts, body);
            grpc::answer(request, server.routes.service(), core).await
        } else {
            rest::answer(&parts, body, &server.routes, core).await
        }
    };
    let answer = timeout(server.limits.time_to_answer, answer).await;
    answer.unwrap_or_else(|_| fail(Status::deadline_exceeded("this took too long")))
}

#[cfg(test)]
mod tests {
    use rusty_core_control::Control;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::Token;
    use crate::core::{connect, run};

    const TOKEN: &str = "a-token-of-32-characters-or-more";
    const LIMITS: Limits = Limits {
        connections: 2,
        time_to_prove: Duration::from_millis(300),
        time_to_answer: Duration::from_millis(300),
    };
    /// Much longer than the limits, so that a slow machine does not matter.
    const LONG: Duration = Duration::from_secs(20);

    /// Runs as long as the test, whose runtime ends the tasks.
    async fn start() -> std::net::SocketAddr {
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
                &commands,
            );
        });
        // Nothing is sent, and it is never dropped, so the server goes on.
        let (running, ended) = watch::channel(());
        std::mem::forget(running);
        let server = listen(listener, Arc::new(settings), LIMITS, core, ended);
        let _: JoinHandle<()> = tokio::spawn(server);
        address
    }

    fn head(line: &str, length: usize, token: &str) -> String {
        format!(
            "{line} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\n\
             Content-Type: application/json\r\nAuthorization: Bearer {token}\r\n\r\n"
        )
    }

    /// Returns the status of the next answer, or nothing if the server hangs up.
    async fn status(client: &mut TcpStream) -> Option<String> {
        let mut start = [0; 12];
        let read = timeout(LONG, client.read_exact(&mut start)).await.unwrap();
        read.ok()
            .map(|_| String::from_utf8(start.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn strangers_cannot_hold_the_connections() {
        let address = start().await;
        let mut silent = TcpStream::connect(address).await.unwrap();
        let mut wrong = TcpStream::connect(address).await.unwrap();
        let hello = head("GET /v1alpha1/hello", 0, "wrong");
        wrong.write_all(hello.as_bytes()).await.unwrap();
        assert_eq!(status(&mut wrong).await.unwrap(), "HTTP/1.1 401");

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
        let address = start().await;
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
        let address = start().await;
        let mut client = TcpStream::connect(address).await.unwrap();
        let head = head("POST /v1alpha1/runs", 100, TOKEN);
        client.write_all(head.as_bytes()).await.unwrap();
        assert_eq!(status(&mut client).await.unwrap(), "HTTP/1.1 504");
    }
}
