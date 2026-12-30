//! One association, from its first packet to its last (RFC 9260 §4).

mod inbound;
mod outbound;
mod path;
mod window;

use alloc::vec::Vec;
use core::net::IpAddr;
use core::ops::ControlFlow::{self, Break, Continue};

use rusty_core_node::Time;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::cookie::Cookie;
use crate::endpoint::{Local, check_init};
use crate::event::{Action, AssociationId, CloseReason, Ctx, Datagram, Event, Message};
use crate::packet::cause::{self, Code, missing_cookie};
use crate::packet::{Builder, Chunk, Data, Init, Packet, Parameter, ParameterKind};

use inbound::{Inbound, Taken};
use outbound::Outbound;
use path::{Path, Paths};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Association {
    id: AssociationId,
    peer_port: u16,
    /// What the peer has to put in its packets.
    local_tag: u32,
    /// What we have to put in ours. Zero until the peer has told us.
    peer_tag: u32,
    /// Shows that a cookie was made while this association existed (RFC 9260 §5.2.2).
    tie_tag: u64,
    phase: Phase,
    paths: Paths,
    /// Times in a row that the peer did not answer (RFC 9260 §8.1).
    failures: u32,
    /// Has no use until the peer has told us its numbers, except that it knows ours.
    outbound: Outbound,
    /// Has no use until the peer has told us its numbers.
    inbound: Inbound,
    /// Where the last data came from.
    data_path: usize,
}

/// The states of RFC 9260 §4. An association that is closed does not exist.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Phase {
    /// INIT was sent.
    CookieWait { retry: Retry },
    /// COOKIE ECHO was sent.
    CookieEchoed { retry: Retry, cookie: Vec<u8> },
    /// Both sides can send.
    Established,
    /// We want to close once the peer has everything.
    ShutdownPending,
    /// SHUTDOWN was sent. The peer may still send what it has.
    ShutdownSent {
        retry: Retry,
        /// When to stop waiting for the peer to finish (T5-shutdown-guard).
        until: Time,
    },
    /// The peer wants to close. We still send what we have.
    ShutdownReceived,
    /// SHUTDOWN ACK was sent.
    ShutdownAckSent { retry: Retry },
}

/// When to repeat a chunk, and where it was sent.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Retry {
    sent: Time,
    at: Time,
    path: usize,
    /// Our address that it went out from.
    source: Option<IpAddr>,
    /// How often it was repeated.
    count: u32,
}

impl Retry {
    /// For a chunk that is about to be sent for the first time.
    fn new(path: usize, now: Time) -> Self {
        Self {
            sent: now,
            at: now,
            path,
            source: None,
            count: 0,
        }
    }
}

impl Phase {
    /// Whether the peer can still get messages from us (RFC 9260 §6).
    fn may_transmit(&self) -> bool {
        matches!(
            self,
            Self::Established | Self::ShutdownPending | Self::ShutdownReceived
        )
    }

    /// Whether the peer can still send us messages (RFC 9260 §6).
    fn may_receive(&self) -> bool {
        matches!(
            self,
            Self::Established | Self::ShutdownPending | Self::ShutdownSent { .. }
        )
    }

    fn retry_mut(&mut self) -> Option<&mut Retry> {
        match self {
            Self::CookieWait { retry }
            | Self::CookieEchoed { retry, .. }
            | Self::ShutdownSent { retry, .. }
            | Self::ShutdownAckSent { retry } => Some(retry),
            Self::Established | Self::ShutdownPending | Self::ShutdownReceived => None,
        }
    }
}

/// How the peer broke the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Violation {
    /// It sent DATA without data.
    NoUserData(u32),
    /// Its message is longer than we take.
    TooLong,
    /// Anything else, in words.
    Protocol(&'static str),
}

/// How many chunks of one packet get an answer of their own. Without a limit, a packet full
/// of tiny ones would cause thousands.
const MAX_ANSWERS: usize = 4;

impl Violation {
    fn causes(self) -> Vec<u8> {
        match self {
            Self::NoUserData(number) => cause::one(Code::NoUserData, &number.to_be_bytes()),
            Self::TooLong => cause::one(Code::OutOfResource, &[]),
            Self::Protocol(text) => cause::one(Code::ProtocolViolation, text.as_bytes()),
        }
    }
}

/// What all packets to a peer have in common.
pub(crate) struct Envelope<'a> {
    config: &'a Config,
    local_port: u16,
    peer_port: u16,
    tag: u32,
}

impl Envelope<'_> {
    fn packet(&self) -> Builder {
        Builder::new(self.local_port, self.peer_port, self.tag)
    }

    #[expect(
        clippy::unused_self,
        reason = "a packet goes out the way it was started"
    )]
    fn send(&self, packet: Builder, path: &Path, ctx: &mut Ctx<'_>) {
        ctx.actions.push(Action::Send(Datagram {
            source: path.source,
            destination: path.address,
            octets: packet.finish(),
        }));
    }
}

/// Whether the association goes on.
type Flow = ControlFlow<CloseReason>;

/// The type of the only parameter of HEARTBEAT (RFC 9260 §3.3.5).
const HEARTBEAT_INFO: [u8; 2] = [0, 1];

impl Association {
    /// Starts to open an association (RFC 9260 §5.1, step A).
    pub(crate) fn connect(
        id: AssociationId,
        peers: &[IpAddr],
        peer_port: u16,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Self {
        let config = &local.config;
        let mut new = Self {
            id,
            peer_port,
            local_tag: ctx.tag(),
            peer_tag: 0,
            tie_tag: tie_tag(ctx),
            phase: Phase::CookieWait {
                retry: Retry::new(0, ctx.now),
            },
            // The user knows the addresses, so they are confirmed (RFC 9260 §5.4).
            paths: Paths::new(peers, peers.len(), config, ctx.now),
            failures: 0,
            outbound: Outbound::new(ctx.rng.next_u32(), config.streams, 0),
            inbound: Inbound::new(0),
            data_path: 0,
        };
        new.send_step(local, ctx);
        new
    }

    /// Opens an association with what a peer has returned (RFC 9260 §5.1, step D).
    pub(crate) fn accept(
        id: AssociationId,
        cookie: &Cookie,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Self {
        Self {
            id,
            peer_port: cookie.peer_port,
            local_tag: cookie.local_tag,
            peer_tag: cookie.peer_tag,
            tie_tag: tie_tag(ctx),
            phase: Phase::Established,
            // The first address got the cookie, so it is confirmed (RFC 9260 §5.4).
            paths: Paths::new(&cookie.addresses, 1, &local.config, ctx.now),
            failures: 0,
            outbound: Outbound::new(
                cookie.local_first,
                cookie.outbound_streams,
                cookie.peer_window,
            ),
            inbound: Inbound::new(cookie.peer_first),
            data_path: 0,
        }
    }

    pub(crate) fn id(&self) -> AssociationId {
        self.id
    }

    pub(crate) fn peer_port(&self) -> u16 {
        self.peer_port
    }

    pub(crate) fn local_tag(&self) -> u32 {
        self.local_tag
    }

    pub(crate) fn peer_tag(&self) -> u32 {
        self.peer_tag
    }

    pub(crate) fn tie_tag(&self) -> u64 {
        self.tie_tag
    }

    pub(crate) fn outbound(&self) -> &Outbound {
        &self.outbound
    }

    pub(crate) fn addresses(&self) -> impl Iterator<Item = IpAddr> {
        self.paths.iter().map(|path| path.address)
    }

    /// Whether the address surely belongs to the peer.
    pub(crate) fn is_confirmed(&self, address: IpAddr) -> bool {
        self.paths
            .iter()
            .any(|path| path.address == address && path.confirmed)
    }

    /// Whether the two sides have not agreed yet.
    pub(crate) fn is_opening(&self) -> bool {
        matches!(
            self.phase,
            Phase::CookieWait { .. } | Phase::CookieEchoed { .. }
        )
    }

    pub(crate) fn is_waiting_for_cookie(&self) -> bool {
        matches!(self.phase, Phase::CookieWait { .. })
    }

    /// Whether the user can send.
    pub(crate) fn is_established(&self) -> bool {
        matches!(self.phase, Phase::Established)
    }

    pub(crate) fn is_acknowledging_shutdown(&self) -> bool {
        matches!(self.phase, Phase::ShutdownAckSent { .. })
    }

    fn envelope<'a>(&self, local: &'a Local) -> Envelope<'a> {
        Envelope {
            config: &local.config,
            local_port: local.port,
            peer_port: self.peer_port,
            tag: self.peer_tag,
        }
    }

    /// Sends one chunk by itself.
    fn send_chunk(&self, chunk: &Chunk<'_>, path: usize, local: &Local, ctx: &mut Ctx<'_>) {
        let envelope = self.envelope(local);
        let packet = envelope.packet().with(chunk);
        envelope.send(packet, &self.paths[path], ctx);
    }

    /// Takes a message to send. There must be room for it.
    pub(crate) fn send(&mut self, message: Message, local: &Local, ctx: &mut Ctx<'_>) {
        self.outbound.push(message, &local.config);
        self.flush(local, ctx);
    }

    /// Closes the association once everything has arrived (RFC 9260 §9.2).
    pub(crate) fn shut_down(&mut self, local: &Local, ctx: &mut Ctx<'_>) {
        if self.is_established() {
            self.phase = Phase::ShutdownPending;
            self.flush(local, ctx);
        }
    }

    /// Ends the association at once (RFC 9260 §9.1).
    pub(crate) fn abort(&self, causes: &[u8], local: &Local, ctx: &mut Ctx<'_>) {
        // Before that, the peer has nothing to forget.
        if !self.is_waiting_for_cookie() {
            let abort = Chunk::Abort {
                reflected: false,
                causes,
            };
            self.send_chunk(&abort, self.paths.current(), local, ctx);
        }
    }

    pub(crate) fn abort_for_user(&self, local: &Local, ctx: &mut Ctx<'_>) {
        self.abort(&cause::one(Code::UserAbort, &[]), local, ctx);
    }

    /// Whether the tag of a packet shows that it belongs here (RFC 9260 §8.5).
    pub(crate) fn accepts(&self, packet: &Packet<'_>) -> bool {
        let reflected = packet.chunks().any(|chunk| {
            matches!(
                chunk,
                Chunk::Abort {
                    reflected: true,
                    ..
                } | Chunk::ShutdownComplete { reflected: true }
            )
        });
        let expected = if reflected {
            self.peer_tag
        } else {
            self.local_tag
        };
        packet.verification_tag == expected
    }

    /// Takes a packet that this association [accepts](Self::accepts).
    pub(crate) fn receive(
        &mut self,
        from: IpAddr,
        to: IpAddr,
        packet: &Packet<'_>,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Flow {
        let Some(path) = self.paths.find(from) else {
            return Continue(());
        };
        self.paths[path].heard(to);
        let mut messages = Vec::new();
        let mut flow = Continue(());
        let before = ctx.actions.len();
        let mut has_sack = false;
        for chunk in packet.chunks() {
            // Each costs a walk over what was sent, and nobody has a reason to send two.
            if matches!(chunk, Chunk::Sack(_)) && core::mem::replace(&mut has_sack, true) {
                continue;
            }
            let answers = ctx.actions.len() < before + MAX_ANSWERS;
            flow = self.take(&chunk, path, answers, &mut messages, local, ctx);
            let stops = matches!(chunk, Chunk::Unknown { kind, .. } if kind & 0x80 == 0);
            if flow.is_break() || stops {
                break;
            }
        }
        for message in messages {
            ctx.report(Event::Received {
                association: self.id,
                message,
            });
        }
        flow?;

        let config = &local.config;
        let has_data = self.inbound.end_packet(config, ctx.now);
        if has_data {
            self.data_path = path;
        }
        if let Phase::ShutdownSent { retry, .. } = &mut self.phase {
            // The peer is still busy (RFC 9260 §9.2).
            self.failures = 0;
            retry.at = ctx.now.after(self.paths[retry.path].timeout());
            if has_data {
                self.send_step(local, ctx);
                if !self.inbound.has_more_to_say() {
                    self.inbound.acknowledged();
                }
            }
        }
        self.flush(local, ctx);
        Continue(())
    }

    fn take(
        &mut self,
        chunk: &Chunk<'_>,
        path: usize,
        answers: bool,
        messages: &mut Vec<Message>,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Flow {
        match chunk {
            Chunk::Data(data) => return self.take_data(data, path, answers, messages, local, ctx),
            Chunk::InitAck(init) => return self.take_init_ack(init, path, local, ctx),
            Chunk::Sack(sack) if self.phase.may_transmit() => {
                let now = ctx.now;
                let paths = &mut self.paths;
                let arrived =
                    self.outbound
                        .acknowledge_selectively(sack, paths, &local.config, now);
                return self.note_arrival(arrived, local, ctx);
            }
            Chunk::Shutdown { cumulative } => {
                return self.take_shutdown(*cumulative, path, answers, local, ctx);
            }
            Chunk::Heartbeat(info) => {
                // RFC 9260 §8.3.
                let is_ready = !matches!(
                    self.phase,
                    Phase::CookieWait { .. }
                        | Phase::ShutdownSent { .. }
                        | Phase::ShutdownAckSent { .. }
                );
                if answers && is_ready {
                    self.send_chunk(&Chunk::HeartbeatAck(info), path, local, ctx);
                }
            }
            Chunk::HeartbeatAck(info) => self.take_heartbeat_ack(info, local, ctx),
            Chunk::Abort { causes, .. } => {
                return Break(CloseReason::AbortedByPeer {
                    cause: cause::list(causes).next().map(|(code, _)| code),
                });
            }
            Chunk::ShutdownAck => {
                // While opening, it belongs to an earlier association. The endpoint
                // answers that (RFC 9260 §8.5.1, rule E).
                if matches!(
                    self.phase,
                    Phase::ShutdownSent { .. } | Phase::ShutdownAckSent { .. }
                ) {
                    let complete = Chunk::ShutdownComplete { reflected: false };
                    self.send_chunk(&complete, self.answer_path(path), local, ctx);
                    return Break(CloseReason::Finished);
                }
            }
            Chunk::ShutdownComplete { .. } => {
                if self.is_acknowledging_shutdown() {
                    return Break(CloseReason::Finished);
                }
            }
            Chunk::Error { causes } => {
                let is_stale = |(code, _)| code == Code::StaleCookie as u16;
                if let Phase::CookieEchoed { retry, .. } = self.phase
                    && cause::list(causes).any(is_stale)
                {
                    // Get a new cookie. It counts as another try (RFC 9260 §5.2.6).
                    self.peer_tag = 0;
                    self.phase = Phase::CookieWait { retry };
                    return self.repeat_step(local, ctx);
                }
            }
            Chunk::CookieAck => {
                if matches!(self.phase, Phase::CookieEchoed { .. }) {
                    self.open(ctx);
                }
            }
            Chunk::Unknown { kind, whole } if answers && kind & 0x40 != 0 => {
                // RFC 9260 §3.2.
                let room = usize::from(local.config.max_packet) / 2;
                let whole = whole.get(..room).unwrap_or(whole);
                let causes = cause::one(Code::UnrecognizedChunk, whole);
                let path = self.answer_path(path);
                self.send_chunk(&Chunk::Error { causes: &causes }, path, local, ctx);
            }
            // INIT and COOKIE ECHO are up to the endpoint. SACK can come too late.
            Chunk::Init(_) | Chunk::CookieEcho(_) | Chunk::Sack(_) | Chunk::Unknown { .. } => {}
        }
        Continue(())
    }

    fn take_data(
        &mut self,
        data: &Data<'_>,
        path: usize,
        answers: bool,
        messages: &mut Vec<Message>,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Flow {
        if !self.phase.may_receive() {
            return Continue(());
        }
        match self.inbound.receive(data, &local.config, messages) {
            Ok(Taken::WrongStream) if answers => {
                // RFC 9260 §6.5.
                let [high, low] = data.stream.to_be_bytes();
                let causes = cause::one(Code::InvalidStream, &[high, low, 0, 0]);
                let path = self.answer_path(path);
                self.send_chunk(&Chunk::Error { causes: &causes }, path, local, ctx);
            }
            Ok(Taken::Normally | Taken::WrongStream) => {}
            Err(violation) => return self.break_off(violation, local, ctx),
        }
        Continue(())
    }

    fn break_off(&self, violation: Violation, local: &Local, ctx: &mut Ctx<'_>) -> Flow {
        self.abort(&violation.causes(), local, ctx);
        Break(CloseReason::BrokenByPeer)
    }

    fn note_arrival(
        &mut self,
        arrived: Result<bool, Violation>,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Flow {
        match arrived {
            Ok(true) => self.failures = 0,
            Ok(false) => {}
            Err(violation) => return self.break_off(violation, local, ctx),
        }
        self.paths.report_changes(self.id, ctx);
        Continue(())
    }

    /// RFC 9260 §5.1, step C.
    fn take_init_ack(
        &mut self,
        init: &Init<'_>,
        path: usize,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Flow {
        if !self.is_waiting_for_cookie() {
            return Continue(());
        }
        let config = &local.config;
        // From here on, even a refusal needs the tag of the peer.
        self.peer_tag = init.tag;
        let parameters = || Parameter::list(init.parameters);
        let mut cookies = parameters().filter_map(|parameter| match parameter.kind {
            ParameterKind::Cookie(cookie) => Some(cookie),
            _ => None,
        });
        let cookie = check_init(init).and_then(|()| cookies.next().ok_or_else(missing_cookie));
        let cookie = match cookie {
            Ok(cookie) => cookie,
            Err(causes) => {
                // Without a tag of the peer, ours has to do (RFC 9260 §3.3.3).
                let reflected = init.tag == 0;
                if reflected {
                    self.peer_tag = self.local_tag;
                }
                let causes = &causes;
                let abort = Chunk::Abort { reflected, causes };
                self.send_chunk(&abort, path, local, ctx);
                return Break(CloseReason::BrokenByPeer);
            }
        };

        for address in local.peer_addresses(self.paths[path].address, init) {
            if self.paths.find(address).is_none() {
                self.paths.add(Path::new(address, false, config, ctx.now));
            }
        }
        self.outbound = Outbound::new(
            self.outbound.next(),
            config.streams.min(init.inbound_streams),
            init.window,
        );
        self.inbound = Inbound::new(init.first_number);
        if let Phase::CookieWait { retry } = self.phase {
            if retry.count == 0 {
                self.paths[path].measured(ctx.now.since(retry.sent), config);
            }
            self.phase = Phase::CookieEchoed {
                retry: Retry { path, ..retry },
                cookie: cookie.into(),
            };
        }
        self.paths[path].succeeded();

        // RFC 9260 §3.2.2.
        let mut unknown = Vec::new();
        let room = usize::from(local.config.max_packet) / 2;
        for parameter in parameters() {
            let is_reported = matches!(parameter.kind, ParameterKind::Unknown { report: true, .. });
            if is_reported && unknown.len() + parameter.whole.len() <= room {
                unknown.extend(parameter.whole);
                unknown.resize(unknown.len().next_multiple_of(4), 0);
            }
        }
        let causes = cause::one(Code::UnrecognizedParameters, &unknown);
        let error = (!unknown.is_empty()).then_some(Chunk::Error { causes: &causes });
        self.send_step_with(error.as_ref(), local, ctx);
        Continue(())
    }

    /// The peer has confirmed the association.
    fn open(&mut self, ctx: &mut Ctx<'_>) {
        self.phase = Phase::Established;
        self.failures = 0;
        ctx.report(Event::Opened {
            association: self.id,
            peer: self.paths[self.paths.current()].address,
            peer_port: self.peer_port,
            streams: self.outbound.streams(),
        });
    }

    /// Confirms a cookie of this association (RFC 9260 §5.2.4, actions B and D).
    pub(crate) fn take_cookie(&mut self, cookie: &Cookie, local: &Local, ctx: &mut Ctx<'_>) {
        if self.is_opening() {
            if self.peer_tag != cookie.peer_tag {
                self.outbound = Outbound::new(
                    cookie.local_first,
                    cookie.outbound_streams,
                    cookie.peer_window,
                );
                self.inbound = Inbound::new(cookie.peer_first);
            }
            for &address in &cookie.addresses {
                if self.paths.find(address).is_none() {
                    let path = Path::new(address, false, &local.config, ctx.now);
                    self.paths.add(path);
                }
            }
            self.peer_tag = cookie.peer_tag;
            self.open(ctx);
        }
        self.peer_tag = cookie.peer_tag;
    }

    /// The peer lost its state, and starts again with a new cookie (RFC 9260 §5.2.4,
    /// action A).
    pub(crate) fn restart(&mut self, cookie: &Cookie, local: &Local, ctx: &mut Ctx<'_>) {
        *self = Self::accept(self.id, cookie, local, ctx);
        ctx.report(Event::Restarted {
            association: self.id,
            streams: self.outbound.streams(),
        });
    }

    /// Answers COOKIE ECHO.
    /// It came from the address `peer` to our address `own`.
    pub(crate) fn acknowledge_cookie(
        &mut self,
        peer: IpAddr,
        own: IpAddr,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) {
        let path = self.paths.find(peer);
        let path = path.unwrap_or_else(|| self.paths.current());
        self.paths[path].heard(own);
        let envelope = self.envelope(local);
        let mut packet = envelope.packet().with(&Chunk::CookieAck);
        if !self.paths[path].confirmed {
            // RFC 9260 §5.4 allows it only together with a heartbeat.
            packet.push(&Chunk::Heartbeat(&heartbeat(&mut self.paths[path], ctx)));
        }
        envelope.send(packet, &self.paths[path], ctx);
    }

    /// The peer did not notice that the association ends, and starts again
    /// (RFC 9260 §5.2.4, action A, and §9.2).
    pub(crate) fn insist_on_shutdown(&self, causes: &[u8], local: &Local, ctx: &mut Ctx<'_>) {
        let envelope = self.envelope(local);
        let mut packet = envelope.packet().with(&Chunk::ShutdownAck);
        if !causes.is_empty() {
            packet.push(&Chunk::Error { causes });
        }
        envelope.send(packet, &self.paths[self.paths.current()], ctx);
    }

    fn take_heartbeat_ack(&mut self, info: &[u8], local: &Local, ctx: &mut Ctx<'_>) {
        let Some((header, nonce)) = info.split_first_chunk::<4>() else {
            return;
        };
        let (Ok(nonce), HEARTBEAT_INFO) = (nonce.try_into(), [header[0], header[1]]) else {
            return;
        };
        let nonce = u64::from_be_bytes(nonce);
        let answers = |path: &mut Path| path.finish_heartbeat(nonce, &local.config, ctx);
        if self.paths.iter_mut().any(answers) {
            self.failures = 0;
            self.paths.report_changes(self.id, ctx);
        }
    }

    /// RFC 9260 §9.2.
    fn take_shutdown(
        &mut self,
        cumulative: u32,
        path: usize,
        answers: bool,
        local: &Local,
        ctx: &mut Ctx<'_>,
    ) -> Flow {
        match self.phase {
            Phase::CookieWait { .. } | Phase::CookieEchoed { .. } => Continue(()),
            Phase::Established | Phase::ShutdownPending | Phase::ShutdownReceived => {
                self.phase = Phase::ShutdownReceived;
                let paths = &mut self.paths;
                let arrived = self
                    .outbound
                    .acknowledge(cumulative, paths, &local.config, ctx.now);
                self.note_arrival(arrived, local, ctx)
            }
            Phase::ShutdownSent { .. } => {
                self.acknowledge_shutdown(path, local, ctx);
                Continue(())
            }
            Phase::ShutdownAckSent { .. } => {
                // The timer goes on, because the number of repeats has a limit.
                if answers {
                    self.send_chunk(&Chunk::ShutdownAck, self.answer_path(path), local, ctx);
                }
                Continue(())
            }
        }
    }

    fn acknowledge_shutdown(&mut self, path: usize, local: &Local, ctx: &mut Ctx<'_>) {
        self.phase = Phase::ShutdownAckSent {
            retry: Retry::new(self.answer_path(path), ctx.now),
        };
        self.send_step(local, ctx);
    }

    /// Sends the chunk that this phase waits an answer for, and starts its timer.
    fn send_step(&mut self, local: &Local, ctx: &mut Ctx<'_>) {
        self.send_step_with(None, local, ctx);
    }

    /// The same, with another chunk after it if there is room.
    fn send_step_with(&mut self, other: Option<&Chunk<'_>>, local: &Local, ctx: &mut Ctx<'_>) {
        let envelope = self.envelope(local);
        let mut packet = envelope.packet();
        match &self.phase {
            Phase::CookieWait { .. } => packet.push(&Chunk::Init(Init {
                tag: self.local_tag,
                window: local.config.receive_window,
                outbound_streams: local.config.streams,
                inbound_streams: local.config.streams,
                first_number: self.outbound.next(),
                parameters: &local.address_parameters(),
            })),
            Phase::CookieEchoed { cookie, .. } => packet.push(&Chunk::CookieEcho(cookie)),
            Phase::ShutdownSent { .. } => packet.push(&Chunk::Shutdown {
                cumulative: self.inbound.cumulative(),
            }),
            Phase::ShutdownAckSent { .. } => packet.push(&Chunk::ShutdownAck),
            Phase::Established | Phase::ShutdownPending | Phase::ShutdownReceived => return,
        }
        if let Some(retry) = self.phase.retry_mut() {
            let path = &self.paths[retry.path];
            retry.sent = ctx.now;
            retry.source = path.source;
            retry.at = ctx.now.after(path.timeout());
            if let Some(other) = other {
                let both = packet.clone().with(other);
                if both.len() <= usize::from(local.config.max_packet) {
                    packet = both;
                }
            }
            envelope.send(packet, path, ctx);
        }
    }

    /// Repeats that chunk, on another path if there is one.
    fn repeat_step(&mut self, local: &Local, ctx: &mut Ctx<'_>) -> Flow {
        let is_opening = self.is_opening();
        let config = &local.config;
        let Some(retry) = self.phase.retry_mut() else {
            return Continue(());
        };
        retry.count += 1;
        self.paths[retry.path].failed(retry.source, &local.addresses, config);
        let has_failed = if is_opening {
            retry.count > config.max_setup_retries
        } else {
            self.failures += 1;
            self.failures > config.max_failures
        };
        if has_failed {
            return Break(CloseReason::Unreachable);
        }
        retry.path = self.paths.other_than(retry.path);
        self.send_step(local, ctx);
        Continue(())
    }

    /// Where to answer what came from a path. Nothing except heartbeats goes to an address
    /// that may belong to someone else (RFC 9260 §5.4).
    fn answer_path(&self, path: usize) -> usize {
        if self.paths[path].confirmed {
            path
        } else {
            self.paths.current()
        }
    }

    /// Sends whatever can go now, and takes the next step of closing.
    fn flush(&mut self, local: &Local, ctx: &mut Ctx<'_>) {
        if self.is_opening() {
            return;
        }
        let config = &local.config;
        let envelope = self.envelope(local);
        let current = self.paths.current();
        // The peer expects it where its data came from (RFC 9260 §6.4).
        let sack_path = self.answer_path(self.data_path);
        let mut sack = self.inbound.sack(config);
        let had_sack = sack.is_some();
        if self.phase.may_transmit() {
            let is_last = !matches!(self.phase, Phase::Established);
            let sack = (&mut sack, sack_path);
            self.outbound
                .transmit(&envelope, &mut self.paths, sack, is_last, ctx);
        }
        let is_due = self.inbound.due().is_some_and(|at| at <= ctx.now);
        if let Some(sack) = sack.take_if(|_| is_due) {
            self.send_chunk(&Chunk::Sack(sack), sack_path, local, ctx);
        }
        if had_sack && sack.is_none() {
            self.inbound.acknowledged();
        }

        if self.outbound.is_empty() {
            match self.phase {
                Phase::ShutdownPending => {
                    self.phase = Phase::ShutdownSent {
                        retry: Retry::new(current, ctx.now),
                        until: ctx.now.after(config.max_timeout * 5),
                    };
                    self.send_step(local, ctx);
                }
                Phase::ShutdownReceived => self.acknowledge_shutdown(current, local, ctx),
                _ => {}
            }
        }
    }

    /// When [`expire`](Self::expire) has something to do.
    pub(crate) fn next_timeout(&self) -> Time {
        let step = match self.phase {
            Phase::CookieWait { retry }
            | Phase::CookieEchoed { retry, .. }
            | Phase::ShutdownAckSent { retry } => return retry.at,
            Phase::ShutdownSent { retry, until } => return retry.at.min(until),
            Phase::Established | Phase::ShutdownPending | Phase::ShutdownReceived => {
                self.inbound.due()
            }
        };
        let paths = self.paths.iter();
        let paths = paths.flat_map(|path| [Some(path.heartbeat_due()), path.retransmit_at]);
        paths.chain([step]).flatten().min().unwrap_or(Time::MAX)
    }

    /// Does what is due.
    pub(crate) fn expire(&mut self, local: &Local, ctx: &mut Ctx<'_>) -> Flow {
        if let Phase::ShutdownSent { until, .. } = self.phase
            && until <= ctx.now
        {
            self.abort_for_user(local, ctx);
            return Break(CloseReason::ShutdownTimeout);
        }
        if let Some(retry) = self.phase.retry_mut() {
            if retry.at <= ctx.now {
                self.repeat_step(local, ctx)?;
            }
            self.paths.report_changes(self.id, ctx);
            return Continue(());
        }

        let config = &local.config;
        for path in 0..self.paths.len() {
            if self.paths[path]
                .retransmit_at
                .is_some_and(|at| at <= ctx.now)
            {
                if self.paths[path].window.refused {
                    self.paths[path].back_off(config);
                } else {
                    let source = self.outbound.earliest_source(path);
                    self.paths[path].failed(source, &local.addresses, config);
                    self.failures += 1;
                }
                let other = self.paths.other_than(path);
                let paths = &mut self.paths;
                self.outbound.time_out(path, other, paths, config);
            }
            let is_current = path == self.paths.current();
            if self.paths[path].expire_heartbeat(&local.addresses, config, ctx) && is_current {
                self.failures += 1; // RFC 9260 §8.1.
            }
            if self.paths[path].heartbeat_due() <= ctx.now {
                let info = heartbeat(&mut self.paths[path], ctx);
                self.send_chunk(&Chunk::Heartbeat(&info), path, local, ctx);
            }
        }
        self.paths.report_changes(self.id, ctx);
        if self.failures > config.max_failures {
            return Break(CloseReason::Unreachable);
        }
        self.flush(local, ctx);
        Continue(())
    }
}

/// The content of the next heartbeat of a path.
fn heartbeat(path: &mut Path, ctx: &mut Ctx<'_>) -> [u8; 12] {
    let mut info = [0; 12];
    let nonce = path.start_heartbeat(ctx);
    info[..2].copy_from_slice(&HEARTBEAT_INFO);
    info[3] = 12;
    info[4..].copy_from_slice(&nonce.to_be_bytes());
    info
}

fn tie_tag(ctx: &mut Ctx<'_>) -> u64 {
    // Zero would stand for none.
    ctx.rng.next_u64().max(1)
}
