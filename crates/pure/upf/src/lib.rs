//! User plane function (UPF).
//!
//! [`Upf`] is the state machine. So far it has the control side: over N4 (TS 29.244) SMFs
//! tell it with rules what to do with the packets of each session. It keeps the rules
//! and chooses the tunnels that packets from the phones arrive in. It does not see
//! packets yet.
//!
//! # What it refuses
//!
//! A request with a rule that the UPF could not apply is refused as a whole and changes
//! nothing (TS 29.244 §5.2.9). That includes a rule of which it does not understand a
//! part, because without that part the rule would mean something else. It has no usage
//! reports, buffering, predefined rules, detection of applications or of inactivity, no
//! addresses for phones to choose from, and only IPv4 sessions.

#![no_std]

extern crate alloc;

mod association;
mod interface;
mod rules;
mod sessions;

use alloc::collections::{BTreeMap, BTreeSet};
use core::net::Ipv4Addr;

use rusty_core_codec::pfcp::{
    self, Body, Seid, Timestamp,
    delivery::{Arrival, Datagram, Delivery, Failure, ReplyTo},
};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use rusty_core_types::Teid;
use serde::{Deserialize, Serialize};

use association::Association;
pub use interface::{End, Event, Message, Timer};
pub use rules::Rules;
pub use sessions::Session;

/// What an operator decides about a UPF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Its name on N4.
    pub name: pfcp::NodeId,
    /// Its address on N4.
    pub n4_address: Ipv4Addr,
    /// Its address on N3, where tunnels from gNBs end.
    pub n3_address: Ipv4Addr,
    /// The SMFs to work with. The UPF refuses an association with any other, so that
    /// strangers can neither control it nor fill its memory.
    pub smfs: BTreeSet<NodeId>,
    /// The date at the start of the run. Peers notice a restart if it happens at least a
    /// second after the last start.
    pub epoch: Timestamp,
}

/// The state of a UPF.
///
/// After a restart it is a new one, with the same configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upf {
    config: Config,
    /// When it started, which tells peers whether it restarted.
    started: Timestamp,
    /// The UPF only asks for heartbeats, so there is nothing to say about a request.
    delivery: Delivery<()>,
    associations: BTreeMap<NodeId, Association>,
    /// By the identifier that the UPF chose.
    sessions: BTreeMap<Seid, Session>,
    /// The session that each tunnel belongs to.
    tunnels: BTreeMap<Teid, Seid>,
    next_session: u64,
}

impl Upf {
    /// Creates a UPF that waits for SMFs.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            started: config.epoch,
            config,
            delivery: Delivery::default(),
            associations: BTreeMap::new(),
            sessions: BTreeMap::new(),
            tunnels: BTreeMap::new(),
            next_session: 0,
        }
    }

    /// The sessions, by the identifier that the UPF chose.
    pub fn sessions(&self) -> impl Iterator<Item = (Seid, &Session)> {
        self.sessions.iter().map(|(&id, session)| (id, session))
    }

    /// The session whose packets arrive in this tunnel.
    #[must_use]
    pub fn session_of_tunnel(&self, tunnel: Teid) -> Option<Seid> {
        self.tunnels.get(&tunnel).copied()
    }

    fn start(&mut self, ctx: &mut Ctx<'_, Self>) {
        self.started = self.config.epoch.after(ctx.now().since(Time::ZERO));
        // Identifiers from before a restart must not name new sessions, or a late
        // request would change the wrong one.
        self.next_session = u64::from(self.started.0) << 32 | 1;
        self.delivery.start(ctx);
    }

    fn receive(&mut self, from: NodeId, datagram: Datagram, ctx: &mut Ctx<'_, Self>) {
        match self.delivery.receive(from, datagram, ctx) {
            Arrival::Request(received, reply) => {
                self.hear(from, ctx);
                self.requested(from, received, reply, ctx);
            }
            Arrival::BadRequest(error, reply) => {
                ctx.emit(|| Event::Unreadable(error));
                if let Some(answer) = error.answer(&self.config.name) {
                    let known = error.header().and_then(|header| header.session);
                    let known = known.and_then(|id| self.session_of(from, id));
                    // 0 if the name is not known (TS 29.244 §7.2.2.4.2).
                    let unknown = answer.header.session;
                    let session = unknown.map(|zero| known.map_or(zero, Session::remote));
                    self.answer(reply, session, answer.body, ctx);
                }
            }
            Arrival::Response((), result) => {
                if result.is_ok() {
                    self.hear(from, ctx);
                }
                self.heartbeat_answered(from, result, ctx);
            }
            Arrival::Repeated => self.hear(from, ctx),
            Arrival::Discarded => ctx.emit(|| Event::Ignored),
        }
    }

    fn requested(
        &mut self,
        smf: NodeId,
        received: pfcp::Received,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let whole = sessions::understood(&received.ignored);
        let session = received.message.header.session.unwrap_or_default();
        match received.message.body {
            Body::HeartbeatRequest(request) => self.heartbeat_requested(smf, &request, reply, ctx),
            Body::AssociationSetupRequest(request) => {
                self.setup_requested(smf, *request, reply, ctx);
            }
            Body::AssociationUpdateRequest(request) => {
                self.update_requested(smf, &request, reply, ctx);
            }
            Body::AssociationReleaseRequest(request) => {
                self.release_requested(smf, &request, reply, ctx);
            }
            Body::SessionEstablishmentRequest(request) => {
                self.establishment_requested(smf, *request, whole, reply, ctx);
            }
            Body::SessionModificationRequest(request) => {
                self.modification_requested(smf, session, *request, whole, reply, ctx);
            }
            Body::SessionDeletionRequest(_) => self.deletion_requested(smf, session, reply, ctx),
            // Only a UPF sends the others (TS 29.244 §7.6.5).
            _ => ctx.emit(|| Event::Ignored),
        }
    }

    fn answer(
        &mut self,
        to: ReplyTo,
        session: Option<Seid>,
        body: impl Into<Body>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        let result = if self.is_associated(to.peer()) {
            self.delivery.answer(to, session, body, ctx)
        } else {
            self.delivery.answer_stranger(&to, session, body, ctx)
        };
        if let Err(error) = result {
            ctx.emit(|| Event::NotSent(error));
        }
    }
}

impl Node for Upf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => self.start(ctx),
            Input::Message { from, message } => match message {
                Message::N4(datagram) => self.receive(from, datagram, ctx),
            },
            Input::Timer(timer) => match timer {
                Timer::Unanswered(timer) => {
                    if let Some((smf, ())) = self.delivery.expired(timer, ctx) {
                        self.heartbeat_answered(smf, Err(Failure::Silence), ctx);
                    }
                }
                Timer::Heartbeat(smf) => self.send_heartbeat(smf, ctx),
            },
        }
    }
}
