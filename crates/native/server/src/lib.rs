//! The control API over gRPC and REST.
//!
//! One thread owns the [`Control`] and lets its runs go on. The threads of the network only turn
//! what clients send into the octets of its calls. Both gRPC and REST are made from the
//! definition of the API, so a new call needs no change here.

mod budget;
mod core;
mod grpc;
mod guard;
mod listen;
mod rest;
mod tls;

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

use rusty_core_control::Control;
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::watch;
use tokio::time::timeout;

pub use guard::{InvalidToken, Token};
pub use tls::{Tls, TlsError};

/// How long clients can take to read the last answers once the server ends.
const GOODBYE: std::time::Duration = std::time::Duration::from_secs(3);

/// Who may talk to the server, and how.
#[derive(Debug)]
pub struct Settings {
    /// The address and the port, or port 0 for any that is free.
    pub listen: SocketAddr,
    /// Names under which clients may reach it besides `localhost`, in lower case.
    pub names: Vec<String>,
    /// What every client has to show.
    pub token: Token,
    /// How connections are encrypted. If absent, they are not.
    pub tls: Option<Tls>,
}

/// A server that listens already.
#[derive(Debug)]
pub struct Server {
    runtime: Runtime,
    listener: TcpListener,
    settings: Settings,
}

impl Server {
    /// Starts to listen. Clients wait until [`Server::run`].
    ///
    /// # Errors
    ///
    /// If the address cannot be used. Also if other machines could reach it without encryption,
    /// because they could read the token.
    pub fn open(settings: Settings) -> io::Result<Self> {
        if settings.tls.is_none() && !settings.listen.ip().to_canonical().is_loopback() {
            let message = "other machines can reach it, so it needs TLS";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
        }
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("control-api")
            .enable_all()
            .build()?;
        let listener = runtime.block_on(TcpListener::bind(settings.listen))?;
        Ok(Self {
            runtime,
            listener,
            settings,
        })
    }

    /// Where it listens.
    ///
    /// # Errors
    ///
    /// If the operating system does not say.
    pub fn address(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Answers clients on this thread and others, until `end` is ready. It is polled inside the
    /// runtime of Tokio.
    pub fn run(self, control: Control, end: impl Future<Output = ()> + Send + 'static) {
        let Self {
            runtime,
            listener,
            settings,
        } = self;
        let (core, commands) = core::connect();
        let stop = core.clone();
        runtime.spawn(async move {
            end.await;
            stop.stop();
        });
        let (running, ended) = watch::channel(());
        let listening = runtime.spawn(listen::listen(
            listener,
            Arc::new(settings),
            listen::Limits::default(),
            core,
            ended,
        ));
        core::run(control, &commands);
        // Whoever still waits for the core learns that it ends.
        drop(commands);
        drop(running);
        #[expect(
            clippy::let_underscore_must_use,
            reason = "the server ends too if clients do not read"
        )]
        let _ = runtime.block_on(async { timeout(GOODBYE, listening).await });
        runtime.shutdown_background();
    }
}
