//! The SCTP of the Linux kernel. The [`lksctp`] crate wraps the system calls, and only this
//! file knows it.
//!
//! Peers connect to one socket, and each association is then taken off it, to a socket and a
//! thread of its own. If all shared one, a peer that takes nothing would fill the buffer
//! that everybody sends from. A socket for one association from the start (the "one-to-one
//! style" of RFC 6458) would do that too, but Linux lets it neither send ABORT nor tell why.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use lksctp::{
    AssocChange, AssocChangeState, AssocId, AssocInfo, EventType, Family, InitParams, Notification,
    PeerAddrChangeState, PeerAddrParams, PeerAddrState, Ppid, RcvInfo, RecvMsg, RtoInfo, SackInfo,
    SctpSocket, SendFlags, SendInfo, SppFlags, Style,
};
use rustix::io::Errno;
use rusty_core_sctp::{AssociationId, CloseReason, Config, Event, Message, SendError};
use rusty_core_types::collections::BTreeMap;

use crate::shared::{Backend, PATIENCE, Shared, State, spawn};
use crate::{Report, Settings};

/// How long sending may wait for room. The kernel cannot do without, and rounds it up to its
/// next tick, at most 10 ms.
const SEND_PATIENCE: Duration = Duration::from_millis(1);

/// Associations are counted from here, so that none has the name of one that our own SCTP
/// had before.
const FIRST: u64 = 1 << 32;

/// The socket that peers connect to (the "one-to-many style" of RFC 6458).
pub(crate) struct Listener(SctpSocket);

impl Listener {
    pub(crate) fn open(settings: &Settings) -> io::Result<Self> {
        let config = &settings.config;
        // A socket for IPv6 can have addresses for IPv4 too.
        let family = if settings.addresses.iter().all(IpAddr::is_ipv4) {
            Family::Ipv4
        } else {
            Family::Ipv6
        };
        let socket = SctpSocket::new(family, Style::OneToMany)?;
        socket.set_init_params(&InitParams {
            num_ostreams: config.streams,
            max_instreams: config.streams,
            max_attempts: number(config.max_setup_retries),
            max_init_timeo: 0, // As it is.
        })?;
        socket.set_rto_info(
            AssocId::FUTURE,
            &RtoInfo {
                initial: millis(config.initial_timeout),
                max: millis(config.max_timeout),
                min: millis(config.min_timeout),
            },
        )?;
        socket.set_assoc_info(
            AssocId::FUTURE,
            &AssocInfo {
                asocmaxrxt: number(config.max_failures),
                cookie_life: millis(config.cookie_lifetime),
                ..AssocInfo::default()
            },
        )?;
        socket.set_peer_addr_params(
            AssocId::FUTURE,
            None,
            &PeerAddrParams {
                hb_interval: millis(config.heartbeat_interval),
                path_max_rxt: number(config.max_path_failures),
                flags: SppFlags::HB_ENABLE,
                ..PeerAddrParams::default()
            },
        )?;
        socket.set_delayed_sack(
            AssocId::FUTURE,
            &SackInfo {
                delay_ms: millis(config.acknowledgement_delay),
                freq: 0, // As it is.
            },
        )?;
        socket.set_nodelay(true)?;
        // The kernel takes less if the system has a lower limit.
        socket.set_send_buffer_size(config.send_buffer)?;
        socket.set_recv_buffer_size(config.receive_window as usize)?;
        socket.subscribe_events(&[
            EventType::AssocChange,
            EventType::PeerAddrChange,
            EventType::PartialDelivery,
        ])?;
        socket.set_recv_timeout(Some(PATIENCE))?;
        socket.set_send_timeout(Some(SEND_PATIENCE))?;
        // After a crash, the kernel still says goodbye to the peers of the old program, which
        // can take minutes if one is out of reach. This lets a new program have the port
        // meanwhile. If another program still listens there, it is refused as before.
        socket.set_reuse_address(true)?;
        let addresses = settings.addresses.iter();
        let addresses = addresses.map(|&address| SocketAddr::new(address, settings.port));
        socket.bindx_add(&addresses.collect::<Vec<_>>())?;
        if config.accepts {
            socket.listen(128)?;
        }
        Ok(Self(socket))
    }
}

/// All associations.
#[derive(Default)]
pub(crate) struct Kernel {
    links: BTreeMap<AssociationId, Link>,
    /// How many there have been.
    count: u64,
}

/// The socket of an association.
#[derive(Clone)]
pub(crate) struct Link {
    socket: Arc<SctpSocket>,
    streams: u16,
}

impl Kernel {
    pub(crate) fn link(&self, association: AssociationId) -> Option<Link> {
        self.links.get(&association).cloned()
    }

    pub(crate) fn shut_down(&mut self, association: AssociationId) {
        if let Some(link) = self.links.get(&association) {
            // Sending fails from now on, and the thread hears when the peer has everything.
            end(&link.socket, AssocId::FUTURE, SendFlags::EOF);
        }
    }

    pub(crate) fn abort(&mut self, association: AssociationId) {
        if let Some(link) = self.links.remove(&association) {
            abort(&link.socket);
        }
    }

    /// Ends all associations and returns them.
    pub(crate) fn abort_all(&mut self) -> Vec<AssociationId> {
        let links = std::mem::take(&mut self.links);
        for link in links.values() {
            abort(&link.socket);
        }
        links.into_keys().collect()
    }
}

/// Ends the only association of a socket at once. The socket closes once its thread notices.
fn abort(socket: &SctpSocket) {
    end(socket, AssocId::FUTURE, SendFlags::ABORT);
}

/// Ends an association, with EOF once the peer has everything or with ABORT at once.
fn end(socket: &SctpSocket, assoc_id: AssocId, flags: SendFlags) {
    let info = SendInfo {
        flags,
        assoc_id,
        ..SendInfo::default()
    };
    drop(socket.send_msg(&[], &info)); // It can only fail if it is over already.
}

impl Link {
    pub(crate) fn send(&self, message: &Message, config: &Config) -> Result<(), SendError> {
        if message.stream >= self.streams {
            return Err(SendError::Stream);
        }
        if message.payload.is_empty() {
            return Err(SendError::Empty);
        }
        if message.payload.len() > config.max_message {
            return Err(SendError::TooLong);
        }
        let info = SendInfo {
            sid: message.stream,
            ppid: Ppid(message.protocol),
            flags: if message.unordered {
                SendFlags::UNORDERED
            } else {
                SendFlags::NONE
            },
            ..SendInfo::default()
        };
        loop {
            let result = self.socket.send_msg(&message.payload, &info);
            return match result {
                Ok(_) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(SendError::Full),
                // Longer than the buffer that the system allows.
                Err(error) if Errno::from_io_error(&error) == Some(Errno::MSGSIZE) => {
                    Err(SendError::TooLong)
                }
                Err(_) => Err(SendError::NotOpen),
            };
        }
    }
}

/// Waits for new associations, until it is not needed any more.
pub(crate) fn accept(shared: &Arc<Shared>, generation: u32, listener: &Listener) {
    // Only notifications matter here, and they do not go into the buffer.
    let mut buffer = [0; 1024];
    while let Some(state) = shared.lock_for_reading(generation) {
        drop(state);
        let new = match listener.0.recv_msg(&mut buffer) {
            Ok(RecvMsg::Notification(Notification::AssocChange(change)))
                if change.state == AssocChangeState::CommUp =>
            {
                change.assoc_id
            }
            // What is left of an association that ended before it could be taken off.
            Ok(_) => continue,
            Err(error) if is_harmless(&error) => continue,
            // Such as too little memory.
            Err(_) => {
                thread::sleep(PATIENCE);
                continue;
            }
        };
        // What has arrived for it moves with it.
        let Ok(socket) = listener.0.peeloff(new) else {
            // It is over already, or there are too many open files.
            end(&listener.0, new, SendFlags::ABORT);
            continue;
        };
        let mut state = shared.lock();
        if state.needs(generation) && add(shared, &mut state, generation, socket) {
            shared.wake(&state);
        }
    }
}

/// Puts an association into use. Returns whether the user has to hear of it.
fn add(shared: &Arc<Shared>, state: &mut State, generation: u32, socket: SctpSocket) -> bool {
    let Backend::Kernel(kernel) = &mut state.backend else {
        return false;
    };
    let status = socket.status(AssocId::FUTURE);
    let timeouts = socket.set_recv_timeout(Some(PATIENCE));
    let timeouts = timeouts.and_then(|()| socket.set_send_timeout(Some(SEND_PATIENCE)));
    let (Ok(status), Ok(())) = (status, timeouts) else {
        return false; // It is over already.
    };
    let Some(peer) = status.primary.address else {
        return false;
    };
    // The peer connected from an address that it has. But where `addip_enable` is on, it can make
    // the kernel prefer another one (RFC 5061 §4.2.4), which counts only once it has answered there.
    if status.primary.state == PeerAddrState::Unconfirmed {
        abort(&socket);
        state.report(Report::Unproven(peer.ip().to_canonical()));
        return true;
    }
    if kernel.links.len() >= shared.settings.config.max_associations {
        abort(&socket);
        return false;
    }
    let association = AssociationId::from_number(FIRST + kernel.count);
    let link = Link {
        socket: Arc::new(socket),
        streams: status.outstrms,
    };
    let mut reader = Reader {
        association,
        socket: Arc::clone(&link.socket),
        partial: Vec::new(),
        failed: Vec::new(),
    };
    let shared = Arc::clone(shared);
    // It waits until we unlock the state.
    let spawned = spawn("n2-kernel", move || reader.run(&shared, generation));
    if spawned.is_err() {
        abort(&link.socket);
        return false;
    }
    kernel.count += 1;
    kernel.links.insert(association, link);
    state.event(Event::Opened {
        association,
        peer: peer.ip().to_canonical(),
        peer_port: peer.port(),
        streams: status.outstrms,
    });
    true
}

/// Reads the socket of an association.
struct Reader {
    association: AssociationId,
    socket: Arc<SctpSocket>,
    /// The beginning of a message.
    partial: Vec<u8>,
    /// Addresses of the peer that do not answer.
    failed: Vec<IpAddr>,
}

impl Reader {
    fn run(&mut self, shared: &Shared, generation: u32) {
        let mut buffer = vec![0; 64 * 1024];
        while let Some(state) = shared.lock_for_reading(generation) {
            if !has(&state, self.association) {
                return; // The user has aborted it.
            }
            drop(state);
            let event = match self.socket.recv_msg(&mut buffer) {
                Ok(message) => self.take(message, &buffer, &shared.settings.config),
                Err(error) if is_harmless(&error) => None,
                Err(_) => Some(self.closed(CloseReason::Unreachable)),
            };
            let Some(event) = event else {
                continue;
            };
            let mut state = shared.lock();
            if !state.needs(generation) || !has(&state, self.association) {
                return;
            }
            if let Backend::Kernel(kernel) = &mut state.backend {
                match event {
                    Event::Closed { association, .. } => kernel.abort(association),
                    Event::Restarted { streams, .. } => {
                        if let Some(link) = kernel.links.get_mut(&self.association) {
                            link.streams = streams;
                        }
                    }
                    _ => {}
                }
            }
            state.event(event);
            shared.wake(&state);
        }
    }

    fn closed(&self, reason: CloseReason) -> Event {
        Event::Closed {
            association: self.association,
            reason,
        }
    }

    /// Turns what the kernel says into an event.
    fn take(&mut self, message: RecvMsg, buffer: &[u8], config: &Config) -> Option<Event> {
        let association = self.association;
        match message {
            RecvMsg::Data { len, info, eor } => {
                let Some(info) = info else {
                    return Some(self.closed(CloseReason::Finished));
                };
                self.partial.extend_from_slice(&buffer[..len]);
                if self.partial.len() > config.max_message {
                    return Some(self.closed(CloseReason::BrokenByPeer));
                }
                eor.then(|| Event::Received {
                    association,
                    message: message_of(&info, std::mem::take(&mut self.partial)),
                })
            }
            RecvMsg::Notification(Notification::AssocChange(change)) => match change.state {
                AssocChangeState::ShutdownComplete => Some(self.closed(CloseReason::Finished)),
                AssocChangeState::CommLost | AssocChangeState::CantStartAssoc => {
                    Some(self.closed(self.why(&change)))
                }
                AssocChangeState::Restart => {
                    self.partial.clear();
                    Some(Event::Restarted {
                        association,
                        streams: change.outbound_streams,
                    })
                }
                _ => None,
            },
            RecvMsg::Notification(Notification::PeerAddrChange(change)) => {
                let address = change.address?.ip().to_canonical();
                let was_reachable = !self.failed.contains(&address);
                let reachable = match change.state {
                    PeerAddrChangeState::Unreachable => false,
                    PeerAddrChangeState::Available | PeerAddrChangeState::Confirmed => true,
                    _ => return None,
                };
                if reachable == was_reachable {
                    return None;
                }
                if reachable {
                    self.failed.retain(|&failed| failed != address);
                } else {
                    self.failed.push(address);
                }
                Some(Event::PathChanged {
                    association,
                    address,
                    reachable,
                })
            }
            RecvMsg::Notification(Notification::PartialDelivery(_)) => {
                self.partial.clear(); // The rest will not come.
                None
            }
            RecvMsg::Notification(_) => None,
        }
    }

    /// Why an association was lost. Linux gives the cause that the peer sent, and tells in
    /// the error of the socket who ended it.
    fn why(&self, change: &AssocChange) -> CloseReason {
        let error = self.socket.take_error().ok().flatten();
        match error.map(|error| error.kind()) {
            Some(io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused) => {
                let cause = u16::from_be(change.error); // As it was in the packet.
                CloseReason::AbortedByPeer {
                    cause: (cause != 0).then_some(cause),
                }
            }
            Some(io::ErrorKind::ConnectionAborted) => CloseReason::BrokenByPeer,
            _ => CloseReason::Unreachable,
        }
    }
}

fn has(state: &State, association: AssociationId) -> bool {
    matches!(&state.backend, Backend::Kernel(kernel) if kernel.links.contains_key(&association))
}

fn message_of(info: &RcvInfo, payload: Vec<u8>) -> Message {
    Message {
        stream: info.sid,
        protocol: info.ppid.0,
        unordered: info.flags.unordered(),
        payload,
    }
}

fn is_harmless(error: &io::Error) -> bool {
    use io::ErrorKind::{Interrupted, WouldBlock};
    matches!(error.kind(), Interrupted | WouldBlock)
}

fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

fn number(count: u32) -> u16 {
    u16::try_from(count).unwrap_or(u16::MAX)
}
