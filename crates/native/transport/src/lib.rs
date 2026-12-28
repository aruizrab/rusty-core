//! The sockets of the core. So far those of N2, which carries NGAP over SCTP
//! (TS 38.412 §7).
//!
//! A [`Transport`] is SCTP on one port of this machine, either [our own](rusty_core_sctp)
//! over raw sockets or that of the Linux kernel. Where the kernel has its SCTP module
//! loaded, it ends every association that is not its own, so there ours cannot work. ADR 7
//! has the reasons, and what each kind of cluster needs. [`Choice::Auto`] finds out what
//! works, and goes over to the kernel if the module appears later.
//!
//! Both kinds have the same events and messages. The peers open the associations, because
//! that is the task of the gNB (TS 38.412 §7), so there is no way to open one from here.
//!
//! ```no_run
//! use rusty_core_sctp::{Config, Event};
//! use rusty_core_transport::{Choice, Report, Settings, Transport};
//!
//! let transport = Transport::open(Settings {
//!     choice: Choice::Auto,
//!     addresses: vec!["192.0.2.1".parse()?],
//!     port: 38412,
//!     config: Config::default(),
//! })?;
//! loop {
//!     match transport.next(None) {
//!         Some(Report::Status(status)) => println!("{status}"),
//!         Some(Report::Event(Event::Received { association, message })) => {
//!             transport.send(association, message)?;
//!         }
//!         _ => {}
//!     }
//! }
//! # #[expect(unreachable_code, reason = "gives the question marks their type")]
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![cfg(target_os = "linux")]

mod choice;
mod kernel;
mod shared;
mod user_space;

use std::fmt;
use std::io;
use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use rusty_core_sctp::{AssociationId, Config, Event, InvalidConfig, Message, SendError};

pub use choice::{Choice, Kind, Reason, Unavailable};
use shared::Shared;

/// What to open.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Which SCTP to use.
    pub choice: Choice,
    /// All addresses of this machine that peers may use. "Any address" is not possible,
    /// because SCTP tells each peer which ones there are.
    pub addresses: Vec<IpAddr>,
    /// The port. 38412 for NGAP (TS 38.412 §7).
    pub port: u16,
    /// How SCTP behaves. The kernel has no setting for `max_packet` and `max_burst`, and
    /// may give less room than `send_buffer` and `receive_window` ask for.
    pub config: Config,
}

/// Something that happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    /// To an association.
    Event(Event),
    /// A peer was refused, because it asked to be reached at this address but has not shown that
    /// it has it. Only with the SCTP of the kernel, where `net.sctp.addip_enable` is on.
    Unproven(IpAddr),
    /// To the transport itself. The text is for the log.
    Status(Status),
}

/// What the transport does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// It works, from now on over this kind of SCTP.
    Uses(Kind, Reason),
    /// The module of the kernel has appeared, but the settings ask for our own SCTP.
    Disturbed,
    /// Nothing works any more. It tries again every second, and reports only a change.
    Unavailable(Unavailable),
}

/// Why a transport cannot be opened.
#[derive(Debug)]
pub enum OpenError {
    /// The settings make no sense.
    Config(InvalidConfig),
    /// This machine does not have the address.
    Address(IpAddr, io::Error),
    /// Neither kind of SCTP works, or not the one that was asked for.
    Unavailable(Unavailable),
    /// The system does not allow another thread.
    Thread(io::Error),
}

/// SCTP on one port. Dropping it ends all associations, and the port is free a moment later.
pub struct Transport {
    shared: Arc<Shared>,
}

impl Transport {
    /// Chooses a kind of SCTP and opens it. The first [`Report`] says which, and why.
    ///
    /// # Errors
    ///
    /// If the settings are wrong or nothing works. The text says what to do.
    pub fn open(settings: Settings) -> Result<Self, OpenError> {
        for &address in &settings.addresses {
            // Any program may open this, so the only possible problem is the address.
            UdpSocket::bind((address, 0)).map_err(|error| OpenError::Address(address, error))?;
        }
        let shared = Shared::open(settings)?;
        Ok(Self { shared })
    }

    /// Waits for what happens next, or until the time is over. Without a time it waits
    /// for as long as it takes.
    ///
    /// Call it again soon: when too much waits here, nothing more is read from the network,
    /// and peers may take us for dead.
    #[must_use]
    pub fn next(&self, timeout: Option<Duration>) -> Option<Report> {
        self.shared.next(timeout)
    }

    /// Sends a message.
    ///
    /// # Errors
    ///
    /// If the association cannot take it.
    pub fn send(&self, association: AssociationId, message: Message) -> Result<(), SendError> {
        self.shared.send(association, message)
    }

    /// Closes an association once both sides have everything that was sent.
    /// [`Event::Closed`] says when.
    pub fn shut_down(&self, association: AssociationId) {
        self.shared.shut_down(association);
    }

    /// Ends an association at once, without an event. Messages on their way may be lost.
    pub fn abort(&self, association: AssociationId) {
        self.shared.abort(association);
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.shared.end();
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uses(kind, reason) => write!(f, "using {kind}, because {reason}"),
            Self::Disturbed => f.write_str(
                "the SCTP module of the kernel was loaded and ends the associations of our own \
                 SCTP, which the settings ask for. Let the core choose, or ask for that of the \
                 kernel",
            ),
            Self::Unavailable(problem) => problem.fmt(f),
        }
    }
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(problem) => problem.fmt(f),
            Self::Address(address, error) => {
                write!(
                    f,
                    "cannot use the address {address} of this machine: {error}"
                )
            }
            Self::Unavailable(problem) => problem.fmt(f),
            Self::Thread(error) => write!(f, "cannot start a thread: {error}"),
        }
    }
}

impl std::error::Error for OpenError {}
