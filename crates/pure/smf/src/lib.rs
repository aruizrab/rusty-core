//! Session management function (SMF).
//!
//! [`Smf`] is the state machine. It opens and closes the data sessions of phones, for
//! which it controls user plane functions (UPFs).
//!
//! # Data sessions
//!
//! A phone opens one like this (TS 23.502 §4.3.2.2.1). The AMF passes on what phone and
//! gNB say, and what the SMF has for them.
//!
//! ```text
//! phone, gNB          AMF                 SMF            UDM            UPF
//!  │── request ───────>│── Create ───────>│               │              │
//!  │                   │                  │── may it? ───>│              │
//!  │                   │<─ created ───────│── Session Establishment ────>│
//!  │<─ accept, tunnel ─│<─ N1N2Transfer ──│<─────────────────── tunnel ──│
//!  │── tunnel ────────>│── Update ───────>│── Session Modification ─────>│
//!  │                   │                  │── Register ──>│              │
//! ```
//!
//! The network has to agree with the subscription and with the [`Config`]. Every session
//! is IPv4 with SSC mode 1, and keeps its address until its end. It has one flow for all packets, and
//! more if the PCF wants [some for certain packets](rusty_core_codec::sbi::npcf::FlowRule).
//!
//! The phone or the operator can end it at any time (TS 23.502 §4.3.4.2), the operator with
//! [`Command::ReleaseSession`]. The UPF deletes its part first. Then the phone and the gNB
//! have to confirm.
//!
//! ```text
//! phone, gNB          AMF                 SMF            UDM            UPF
//!  │── request ───────>│── Update ───────>│── Session Deletion ────────>│
//!  │<─ command ────────│<─ updated ───────│               │              │
//!  │   or, if the operator wants it:      │── Session Deletion ────────>│
//!  │<─ command ────────│<─ N1N2Transfer ──│               │              │
//!  │── confirmed ─────>│── Update ───────>│── Deregister >│              │
//!  │                   │<─ Notify ────────│               │              │
//! ```
//!
//! When a phone loses its connection, its sessions and their addresses stay, but no gNB has
//! a tunnel for them any more. The AMF says so, and the UPF then keeps some packets for the
//! phone (TS 23.502 §4.2.6). When the phone is back and wants to use a session, its
//! gNB gets a new tunnel (TS 23.502 §4.2.3.2).
//!
//! ```text
//! phone, gNB          AMF                 SMF            UDM            UPF
//!  │── gone ──────────>│── Update ───────>│── Session Modification ────>│
//!  │                   │<─ updated ───────│               │              │
//!  │── back ──────────>│── Update ───────>│               │              │
//!  │<─ tunnel ─────────│<─ updated ───────│               │              │
//!  │── tunnel ────────>│── Update ───────>│── Session Modification ────>│
//! ```
//!
//! When a phone moves to another gNB over N2, the SMF asks the new gNB for a tunnel first. The UPF
//! uses it once the phone is there (TS 23.502 §4.9.1.3). The AMF can cancel this at any time
//! before that. If the new gNB wants the packets that the old one still has, the SMF tells that one where
//! to send them. That is the new gNB if the old one reaches it, or else a tunnel of the UPF, which the SMF
//! removes after 30 seconds. If the
//! phone moved over Xn, the new gNB sends its tunnel afterwards and gets the outcome (§4.9.1.2.2). In both
//! cases the SMF asks the UPF to end the old tunnel with an end marker, if the UPF can do that (TS 23.501
//! §5.8.2.9.1).
//!
//! ```text
//! gNBs                AMF                 SMF            UDM            UPF
//!  │── required ──────>│── preparing ────>│               │              │ old gNB
//!  │<─ request ────────│<─ updated ───────│               │              │ new gNB
//!  │── tunnels ───────>│── prepared ─────>│── Session Modification ────>│ for forwarding
//!  │<─ command ────────│<─ updated ───────│               │              │ old gNB
//!  │── arrived ───────>│── completed ────>│── Session Modification ────>│ new gNB
//!  │                   │<─ updated ───────│               │              │
//! ```
//!
//! The UPF says when it keeps the first packet. The SMF then asks the AMF to
//! call the phone (TS 23.502 §4.2.3.3). If it does not answer, the UPF drops them.
//!
//! ```text
//! phone, gNB          AMF                 SMF            UDM            UPF
//!  │                   │                  │<── Session Report ──────────│ packets wait
//!  │<─ Paging ─────────│<─ N1N2Transfer ──│               │              │
//!  │── back, as above ─>
//! ```
//!
//! The SMF can also have the UPF say when nothing goes through a session. Then it takes the tunnel to the
//! gNB down, although the phone stays connected (TS 23.502 §4.3.7). It comes back in the same two ways.
//!
//! ```text
//! phone, gNB          AMF                 SMF            UDM            UPF
//!  │                   │                  │<── Session Report ──────────│ nothing came
//!  │                   │                  │── Session Modification ────>│
//!  │<─ release ────────│<─ N1N2Transfer ──│               │              │
//!  │── released ──────>│── Update ───────>│               │              │
//! ```
//!
//! With a PCF, the SMF asks it what a session may do before the UPF learns of the session (TS 23.502
//! §4.3.2.2.1, step 7b). If the PCF decides anew, the session changes (§4.3.3.2). A phone without a
//! connection is not called for that, but learns it when it uses the session again. Nothing changes while the session does something else, such as a
//! handover, and only the last decision counts then.
//!
//! ```text
//! phone, gNB          AMF                 SMF            PCF            UPF
//!  │                   │                  │<─ UpdateNotify│              │
//!  │<─ command ────────│<─ N1N2Transfer ──│               │              │
//!  │── confirmed ─────>│── Update ───────>│── Session Modification ─────>│
//! ```
//!
//! If a slice has room only for so many sessions, the SMF asks the NSACF first of all, and tells it when the
//! session is gone (TS 23.502 §4.2.11.4). Without an answer, the phone gets the session anyway.
//!
//! ```text
//! phone, gNB          AMF                 SMF           NSACF           UPF
//!  │── request ───────>│── Create ───────>│── Enter ─────>│              │
//!  │<─ refusal ────────│<─ created ───────│<──────── full │              │
//! ```
//!
//! The PCF can also ask how much a session uses, in both directions together (TS 29.512 §4.2.6.5.3).
//! The UPF counts that, over all handovers, also while the phone sleeps. The SMF passes on each report
//! at once and keeps no sums, so only what was used since the last one is lost with a UPF or an SMF that
//! restarts. What is left at the end of the session comes with the notice of that end
//! (`DeleteSmPolicy`).
//!
//! ```text
//!                                         SMF            PCF            UPF
//!                                          │<─ Session Report ───────────│ so much was used
//!                                          │─ UpdateSmPolicy ─>│         │
//!                                          │<─ next threshold ─│         │
//! ```
//!
//! If something fails halfway, the phone is told why if it can be, the AMF is told that the
//! session is gone, and the UPF deletes what it has. Only then somebody else can get the
//! address.
//!
//! # User plane functions
//!
//! The SMF controls them over N4 with PFCP (TS 29.244). [`Smf::establish`],
//! [`Smf::modify`] and [`Smf::delete`] are what data sessions use.
//!
//! A UPF that restarted has lost its sessions, so they end. A session that a phone asks for before
//! the next association waits for that one, or takes another UPF at once.
//!
//! ```text
//! SMF                               UPF
//!  │── Heartbeat ──────────────────>│   when did the UPF start?
//!  │── Association Setup ──────────>│   once, before any session
//!  │<────────────── Heartbeat ─────>│   regularly, from both sides
//!  │── Session Establishment ──────>│   the rules for the packets of a session
//!  │── Session Modification ───────>│   changes of the rules
//!  │── Session Deletion ───────────>│
//!  │── Association Release ────────>│   ends all its sessions
//! ```
//!
//! # When the two disagree
//!
//! A UPF that restarts has no sessions any more. A request without an answer may or may
//! not have been carried out. In both cases, and if the UPF says that it does not know
//! the SMF, the SMF gives up the association and every session in it, reports them as
//! lost, and sets up a new association. That makes the UPF delete whatever it still has
//! (TS 29.244 §6.2.6.2.2), so both start again with the same: nothing.
//!
//! A UPF with much to do can take longer for an answer than the SMF tries. While it answers other
//! requests, the SMF waits for up to a minute before it gives up
//! ([`BUSY_FOR`](pfcp::delivery::BUSY_FOR)).
//!
//! The UPF cannot tell that a request is outdated if it arrives after the new association. It
//! then creates a session that the SMF does not know, for example one of before a restart of the
//! SMF. The SMF deletes that as soon as the UPF answers. If the answer is lost, the UPF keeps it
//! until the next association. A late request to set up or release an association can also delete
//! sessions that the SMF still has (issue #164).
//!
//! An AMF that restarts has no sessions any more either. Its next request for one says when it
//! started, and the SMF then ends all that it asked for before (TS 23.527 §6.4.2). The SMF says
//! the same to AMFs, the UDM and the PCF, because they have to do so when the SMF restarts.

#![no_std]

extern crate alloc;

mod association;
mod congestion;
mod data_sessions;
mod flows;
mod interface;
mod policy;
mod pool;
mod rules;
mod sessions;
mod ways;

use alloc::vec::Vec;
use core::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    pfcp::{
        self, Body, Seid, Timestamp,
        delivery::{Arrival, Datagram, Delivery, Failure, ReplyTo},
    },
    sbi::{OwnOverload, PeerOverload, Peers, RecoveryTime},
};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use rusty_core_types::{
    Dnn, Snssai,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use association::Association;
pub use congestion::BACK_OFF;
use data_sessions::DataSessions;
pub use data_sessions::{InUpf, Known};
pub use interface::{
    ChangeFailure, Command, Event, Loss, Message, NewSession, NotForwarded, NotSent, Operation,
    OwnFlow, Timer,
};
pub use policy::{Anchor, DataNetwork, NoUpf, SharedAddresses, UpfChoice, UpfReason};
pub use pool::{AddressRange, InvalidRange};
use sessions::Session;
pub use ways::Waypoint;

/// What an operator decides about an SMF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Its name on N4. A name that stays the same after a restart lets a UPF clean up.
    pub name: pfcp::NodeId,
    /// Its address on N4.
    pub address: Ipv4Addr,
    /// The UPFs to work with.
    pub upfs: BTreeSet<NodeId>,
    /// The UPFs that pass packets to other UPFs, all of them among [`Config::upfs`]. Two that
    /// reach each other name each other.
    pub waypoints: Vec<Waypoint>,
    /// Knows what phones may do.
    pub udm: NodeId,
    /// Decides what sessions may do. Without one, that is what the subscription says.
    pub pcf: Option<NodeId>,
    /// Counts the sessions in some slices. Without one, no slice is ever full.
    pub nsacf: Option<NsacfChoice>,
    /// The data networks that phones can reach in each slice. The same name in two slices
    /// means the same network, so the two need different addresses.
    pub networks: BTreeMap<Snssai, BTreeMap<Dnn, DataNetwork>>,
    /// After how long without a packet a data session gives its radio back, although the phone is
    /// connected (TS 23.502 §4.3.7). UPFs count whole seconds. If absent, never.
    pub inactivity_timer: Option<Duration>,
    /// The most that phones wait before they ask for a data session again that the SMF refuses while it has
    /// [too much to do](Message::Overloaded). It chooses a time from half of this on for each, see [`BACK_OFF`].
    /// Phones can be told 2 seconds to 31 hours, and for anything else they are told no time. `None` if it refuses nobody
    /// for that.
    pub back_off: Option<Duration>,
    /// The date at the start of the run. Peers notice a restart if it happens at least a
    /// second after the last start.
    pub epoch: Timestamp,
}

/// The NSACF, and what it is asked about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NsacfChoice {
    /// The function.
    pub nsacf: NodeId,
    /// The slices that have room only for so many data sessions.
    pub slices: BTreeSet<Snssai>,
}

/// The state of an SMF.
///
/// After a restart it is a new one, with the same configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Smf {
    config: Config,
    /// When it started, which tells UPFs whether it restarted.
    started: Timestamp,
    /// The same for the other functions.
    recovery_time: RecoveryTime,
    /// When the AMFs started that ask for sessions.
    amfs: Peers,
    delivery: Delivery<Purpose>,
    associations: BTreeMap<NodeId, Association>,
    /// The UPFs that restarted and work again, but have no association yet. Sessions wait for it, so
    /// whatever ends the tries to set it up must call `end_waiting`.
    returning: BTreeSet<NodeId>,
    /// By the identifier that the SMF chose.
    sessions: BTreeMap<Seid, Session>,
    next_session: u64,
    data_sessions: DataSessions,
    /// It gets more messages than it can handle.
    is_overloaded: bool,
    /// What it tells the AMF about that.
    overload: OwnOverload,
    /// Which others do.
    peers: PeerOverload,
}

/// What a request to a UPF is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Purpose {
    Associate,
    Heartbeat,
    Release,
    Establish(Seid),
    Modify(Seid),
    /// Only the rules of its tunnel between two gNBs.
    ChangeRelay(Seid),
    Delete(Seid),
    /// A session that the SMF does not know, see [`Smf::answered_late`].
    DeleteUnknown,
}

impl Smf {
    /// Creates an SMF that sets up its associations when it starts.
    ///
    /// # Errors
    ///
    /// If phones in one data network could get the same address.
    pub fn new(config: Config) -> Result<Self, SharedAddresses> {
        policy::check_addresses(&config.networks)?;
        Ok(Self {
            started: config.epoch,
            recovery_time: RecoveryTime::ZERO,
            amfs: Peers::default(),
            config,
            delivery: Delivery::default(),
            associations: BTreeMap::new(),
            returning: BTreeSet::new(),
            sessions: BTreeMap::new(),
            next_session: 0,
            data_sessions: DataSessions::default(),
            is_overloaded: false,
            overload: OwnOverload::new(None),
            peers: PeerOverload::default(),
        })
    }

    /// What it adds to its answers while it gets more messages than it can handle (TS 29.500 §6.4.3). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// The sessions that the SMF has or is about to have in a UPF.
    pub fn sessions(&self) -> impl Iterator<Item = Seid> {
        self.sessions.keys().copied()
    }

    /// Takes note of when it started, before the first input. That can be a message, if one
    /// arrives at the instant of a restart.
    fn begin(&mut self, now: Time) {
        let since = now.since(Time::ZERO);
        self.started = self.config.epoch.after(since);
        self.recovery_time = RecoveryTime::at(now);
        // Identifiers from before a restart must not name new sessions, or a late
        // message would reach the wrong one. The fraction of the second tells two restarts
        // apart that follow each other quickly.
        let first = (u64::from(self.started.0) << 32) + u64::from(since.subsec_nanos()) + 1;
        self.next_session = first;
        self.data_sessions.start(first, since);
    }

    fn start(&mut self, ctx: &mut Ctx<'_, Self>) {
        self.delivery.start(ctx);
        for upf in self.config.upfs.clone() {
            self.associate(upf, ctx);
        }
    }

    fn receive(&mut self, from: NodeId, datagram: Datagram, ctx: &mut Ctx<'_, Self>) {
        match self.delivery.receive(from, datagram, ctx) {
            Arrival::Request(received, reply) => {
                self.learn_overload(from, &received.message.body, ctx);
                let session = received.message.header.session;
                self.requested(from, session, received.message.body, reply, ctx);
            }
            Arrival::BadRequest(error, reply) => {
                ctx.emit(|| Event::Unreadable(error));
                if let Some(answer) = error.answer(&self.config.name) {
                    let session = answer.header.session;
                    self.answer(reply, session, answer.body, ctx);
                }
            }
            Arrival::Response(purpose, result) => {
                if let Ok(body) = &result {
                    self.learn_overload(from, body, ctx);
                }
                self.answered(from, purpose, result, ctx);
            }
            Arrival::Repeated => {}
            Arrival::Unasked(response) => self.answered_late(from, response.message, ctx),
            Arrival::Discarded => ctx.emit(|| Event::Ignored),
        }
    }

    /// How much a UPF has to do (TS 29.244 §6.2.4).
    fn learn_overload(&mut self, upf: NodeId, body: &Body, ctx: &Ctx<'_, Self>) {
        self.peers.learn(upf, body.overload(), ctx.now());
    }

    fn requested(
        &mut self,
        upf: NodeId,
        session: Option<Seid>,
        body: Body,
        reply: ReplyTo,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match body {
            Body::HeartbeatRequest(request) => self.heartbeat_requested(upf, &request, reply, ctx),
            Body::AssociationUpdateRequest(request) => {
                self.update_requested(upf, &request, reply, ctx);
            }
            Body::AssociationSetupRequest(_) => self.setup_requested(reply, ctx),
            Body::NodeReportRequest(report) => self.node_reported(upf, report, reply, ctx),
            Body::SessionReportRequest(report) => {
                let session = session.unwrap_or_default();
                self.session_reported(upf, session, report, reply, ctx);
            }
            // Only an SMF sends the others (TS 29.244 §7.6.5).
            _ => ctx.emit(|| Event::Ignored),
        }
    }

    /// Goes on after a request ended.
    fn answered(
        &mut self,
        upf: NodeId,
        purpose: Purpose,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match purpose {
            Purpose::Associate => self.setup_answered(upf, result, ctx),
            Purpose::Heartbeat => self.heartbeat_answered(upf, result, ctx),
            Purpose::Release => self.released(upf, ctx),
            Purpose::Establish(session) => self.establishment_answered(upf, session, result, ctx),
            Purpose::Modify(session) => self.modification_answered(upf, session, result, ctx),
            Purpose::ChangeRelay(session) => self.relay_changed(upf, session, result, ctx),
            Purpose::Delete(session) => self.deletion_answered(upf, session, result, ctx),
            Purpose::DeleteUnknown => self.unknown_deleted(upf, &result, ctx),
        }
    }

    /// Sends a request that is not about a session. Returns whether it was sent, which
    /// only a wrong configuration can prevent, such as a name that is too long.
    fn request(
        &mut self,
        upf: NodeId,
        body: impl Into<Body>,
        purpose: Purpose,
        ctx: &mut Ctx<'_, Self>,
    ) -> bool {
        let result = self.delivery.request(upf, None, body, purpose, ctx);
        if let Err(error) = result {
            ctx.emit(|| Event::NotSent(error));
        }
        result.is_ok()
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

impl Node for Smf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        if self.next_session == 0 {
            self.begin(ctx.now());
        }
        match input {
            Input::Start => self.start(ctx),
            Input::Message { from, message } => match message {
                Message::Command(command) => self.commanded(command, ctx),
                Message::Overloaded(is_overloaded) => {
                    self.is_overloaded = is_overloaded;
                    self.overload.set(is_overloaded, ctx.now());
                }
                Message::N4(datagram) => self.receive(from, datagram, ctx),
                Message::Nsmf(message) => self.receive_nsmf(from, message, ctx),
                Message::Namf(message) => self.receive_namf(from, &message, ctx),
                Message::Npcf(message) => self.receive_npcf(from, message, ctx),
                Message::Nudm(message) => self.receive_nudm(from, message, ctx),
                Message::Nnsacf(message) => self.receive_nnsacf(from, message, ctx),
            },
            Input::Timer(timer) => match timer {
                Timer::Unanswered(timer) => {
                    if let Some((upf, purpose)) = self.delivery.expired(timer, ctx) {
                        self.answered(upf, purpose, Err(Failure::Silence), ctx);
                    }
                }
                Timer::Heartbeat(upf) => self.heartbeat_is_due(upf, ctx),
                Timer::Associate(upf) => self.associate(upf, ctx),
                Timer::DeleteAgain(id) => self.delete_again(id, ctx),
                Timer::LastReports(id) => self.last_reports_came(id, ctx),
                Timer::DataSession(id) => self.data_session_expired(id, ctx),
                Timer::Repeat(id) => self.repeat(id, ctx),
                Timer::Relay(id) => self.relay_expired(id, ctx),
            },
        }
    }
}
