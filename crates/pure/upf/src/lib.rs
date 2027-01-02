//! User plane function (UPF).
//!
//! [`Upf`] is the state machine. Over N4 (TS 29.244), SMFs tell it with rules what to do
//! with the packets of each session. Between gNBs (N3), other UPFs (N9) and data networks (N6) it
//! forwards the packets.
//!
//! # How a packet is forwarded
//!
//! A packet from a gNB is in a tunnel, which belongs to a session. A packet from a data
//! network goes to the address of a phone, by which the UPF finds the session. In the
//! session, the first detection rule that matches decides (TS 29.244 §5.2.1). A packet
//! that no rule matches is dropped, for example one with a forged sender, as long as the
//! SMF put the address of the phone in the rule.
//!
//! Several UPFs can be on the way of a session. For the one at the data network, its anchor, another
//! UPF is the same as a gNB. Those in between have two tunnels for the session, one for each
//! direction, and pass on what the packets say about their flow.
//!
//! Different sessions must not have rules for the same packets (TS 29.244 §5.2.1), which
//! is up to the SMF. If they do, the newest session gets the packets.
//!
//! A message can be an example that stands for many packets, see
//! [`traffic`](rusty_core_codec::traffic). The UPF does the same with it as with one
//! packet, but counts all of them.
//!
//! # Rates
//!
//! If [`Config::enforces_rates`] says so, packets above the maximum rate of a rule for quality of service are
//! dropped (TS 29.244 §5.4.4), in each direction for itself. Several detection rules can share the rate of
//! one rule, and a packet has to keep to the rates of all rules that its detection rule names. The module
//! [`rate`](rusty_core_codec::rate) says how rates are measured. If only some packets fit of those that a
//! message stands for, it goes on for these, and the others are dropped.
//!
//! # When it buffers
//!
//! If a rule says so, packets for a phone wait until the rule changes, up to 32 messages for
//! each session and 64 MiB for all of them together. The first of each flow is reported to the SMF, if the rule asks for that. A
//! buffering action rule (BAR) can only be empty, because the UPF announces none of the
//! features that its parameters need.
//!
//! # What it measures
//!
//! Usage reporting rules count the traffic that passes, or the time from the first packet on (TS 29.244
//! §5.2.2). The UPF reports that regularly, at a threshold, when a quota is used up, when the SMF asks,
//! and at the end. After a quota, nothing passes until the SMF gives more. A threshold of 0 counts as
//! none, because it would be reached all the time. A message that goes beyond a limit still passes as a
//! whole and is counted in full.
//!
//! If the SMF says how long a session may be without packets, the UPF reports once when that time is
//! over (TS 29.244 §5.11.2), and again only after another packet or when the SMF sets a new time.
//!
//! # When a phone moved
//!
//! If the SMF asks for it with the new tunnel, the UPF tells the old gNB with an end marker that
//! nothing more comes there (TS 23.501 §5.8.2.9.1).
//!
//! If the UPF checks who sends, packets from a gNB that the SMF has not named yet wait up to a
//! second for that, at most 32 messages for each session and 1024 in total. A new gNB sends
//! before the SMF hears of the handover, but a stranger could, too.
//!
//! # What it refuses
//!
//! A request with a rule that the UPF could not apply is refused as a whole and changes
//! nothing (TS 29.244 §5.2.9). That includes a rule of which it does not understand a
//! part, because without that part the rule would mean something else. It has no
//! predefined rules, no detection of applications, no usage reports about events, with monitoring
//! times, for linked rules, or that stop when nothing comes, no
//! addresses for phones to choose from, no rules that buffer
//! packets from phones, no marking of packets to data networks, no rules for packets that
//! belong to no session, and only IPv4 sessions.
//!
//! # What it ignores
//!
//! - The guaranteed bit rates of rules for quality of service, because the UPF itself never gets full.
//! - The number that joins such rules of several sessions. Each session has the whole rate for itself.
//! - The network instance of packets in tunnels, because all gNBs and UPFs are in one network.
//! - That a gNB or another UPF lost a tunnel. It reports an event, but does not tell the SMF
//!   (#169).

#![no_std]

extern crate alloc;

mod association;
mod buffering;
mod early;
mod filter;
mod forwarding;
mod interface;
mod paths;
mod rates;
mod rules;
mod sessions;
mod usage;

use alloc::{boxed::Box, vec::Vec};
use core::{net::Ipv4Addr, time::Duration};

use rusty_core_codec::{
    pfcp::{
        self, Body, NetworkInstance, Seid, Timestamp,
        delivery::{Arrival, Datagram, Delivery, Failure, ReplyTo},
    },
    sbi::OwnOverload,
};
use rusty_core_node::{Ctx, Input, Node, NodeId, Time};
use rusty_core_types::{
    Teid,
    collections::{BTreeMap, BTreeSet},
};
use serde::{Deserialize, Serialize};

use association::Association;
use buffering::DownlinkData;
use early::Early;
pub use interface::{DropReason, End, Event, Message, Role, Timer};
use paths::Path;
pub use rules::Rules;
pub use sessions::{Session, Traffic};

/// What an operator decides about a UPF.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Its name on N4.
    pub name: pfcp::NodeId,
    /// Its address on N4.
    pub n4_address: Ipv4Addr,
    /// Its address on N3, where tunnels from gNBs end, and on N9.
    pub n3_address: Ipv4Addr,
    /// The SMFs to work with. The UPF refuses an association with any other, so that
    /// strangers can neither control it nor fill its memory.
    pub smfs: BTreeSet<NodeId>,
    /// The gNBs that it can send to.
    pub gnbs: Gnbs,
    /// The other UPFs that it can send to, by their address on N9. None has the address of a gNB.
    pub upfs: BTreeMap<Ipv4Addr, NodeId>,
    /// Whether to drop what does not come from the gNB to which the packets for that phone go.
    /// This keeps strangers out, and only a gNB with a session is told that a tunnel does not
    /// exist, so that others cannot find out which ones do. What a phone sends before the UPF knows
    /// its gNB waits up to a second, but only a few packets, so this is only for where strangers can
    /// be.
    pub checks_senders: bool,
    /// Whether to drop what is above the maximum rates of the rules for quality of service.
    pub enforces_rates: bool,
    /// What it reaches on N6. A rule that names no data network means the only one, and sends
    /// nothing if there are several.
    pub data_networks: BTreeMap<NodeId, DataNetwork>,
    /// How long after its start it does not tell gNBs that they use a tunnel that does
    /// not exist. This gives SMFs time to set up sessions again after a restart
    /// (TS 23.527 §4.3.2).
    pub silence_after_start: Duration,
    /// The date at the start of the run. Peers notice a restart if it happens at least a
    /// second after the last start.
    pub epoch: Timestamp,
}

/// A data network that the UPF is connected to, or a part of it with hosts of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataNetwork {
    /// The name that rules use. The parts of one network have the same.
    pub name: NetworkInstance,
    /// The hosts that are there. If absent, all that are in no other part.
    pub hosts: Option<BTreeSet<Ipv4Addr>>,
}

impl DataNetwork {
    /// All of the network with this name.
    #[must_use]
    pub const fn whole(name: NetworkInstance) -> Self {
        Self { name, hosts: None }
    }
}

/// How the UPF finds the gNB at an address on N3.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gnbs {
    /// There are only these.
    Listed(BTreeMap<Ipv4Addr, NodeId>),
    /// There can be one at every address of another machine. It is the node of this group whose
    /// number is the address.
    Anywhere {
        /// The group.
        group: u32,
    },
}

impl Gnbs {
    /// The gNB at this address, for the UPF at `own`. An SMF passes on the address that a gNB
    /// gave, which can be anything.
    fn at(&self, address: Ipv4Addr, own: Ipv4Addr) -> Option<NodeId> {
        match self {
            Self::Listed(gnbs) => gnbs.get(&address).copied(),
            Self::Anywhere { group } => {
                let is_other_machine = address != own
                    && !address.is_unspecified()
                    && !address.is_multicast()
                    && !address.is_broadcast()
                    // The machine of the UPF, unless all of N3 is there.
                    && (own.is_loopback() || !address.is_loopback());
                is_other_machine.then(|| NodeId::new(*group, address.to_bits()))
            }
        }
    }
}

/// What the UPF asks an SMF for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Purpose {
    /// Whether it still works.
    Heartbeat,
    /// To know that packets wait for the phone of a session. With the number of the report.
    Report(Seid, DownlinkData, u64),
    /// To know how much a session used, or that nothing happens there.
    Usage(Seid),
}

impl Purpose {
    /// The session that a report is about.
    const fn session(&self) -> Option<Seid> {
        match self {
            Self::Heartbeat => None,
            Self::Report(session, ..) | Self::Usage(session) => Some(*session),
        }
    }
}

/// The state of a UPF.
///
/// After a restart it is a new one, with the same configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upf {
    config: Config,
    /// When it started, which tells peers whether it restarted.
    started: Timestamp,
    /// Until when it does not report unknown tunnels to gNBs.
    silent_until: Time,
    delivery: Delivery<Purpose>,
    associations: BTreeMap<NodeId, Association>,
    /// By the identifier that the UPF chose.
    sessions: BTreeMap<Seid, Box<Session>>,
    /// The session that each tunnel belongs to.
    tunnels: BTreeMap<Teid, Seid>,
    /// The sessions that packets to each address of a phone may belong to.
    phones: BTreeSet<(Ipv4Addr, Seid)>,
    /// The sessions with a tunnel to each gNB and other UPF.
    served: BTreeSet<(NodeId, Seid)>,
    /// The paths to other UPFs that sessions use, or used in the last minute.
    paths: Vec<Path>,
    next_session: u64,
    /// How many octets of memory the packets take that wait for phones.
    waiting: u64,
    /// The number of the last report about them.
    last_report: u64,
    /// What came from gNBs that the SMF has not named yet.
    early: BTreeMap<Seid, Early>,
    /// What it tells SMFs about how much it has to do.
    overload: OwnOverload,
}

impl Upf {
    /// Creates a UPF that waits for SMFs.
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            started: config.epoch,
            // It has not started yet.
            silent_until: Time::MAX,
            config,
            delivery: Delivery::default(),
            associations: BTreeMap::new(),
            sessions: BTreeMap::new(),
            tunnels: BTreeMap::new(),
            phones: BTreeSet::new(),
            served: BTreeSet::new(),
            paths: Vec::new(),
            next_session: 0,
            waiting: 0,
            last_report: 0,
            early: BTreeMap::new(),
            overload: OwnOverload::default(),
        }
    }

    /// The sessions, by the identifier that the UPF chose.
    pub fn sessions(&self) -> impl Iterator<Item = (Seid, &Session)> {
        self.sessions.iter().map(|(&id, session)| (id, &**session))
    }

    /// The session whose packets arrive in this tunnel.
    #[must_use]
    pub fn session_of_tunnel(&self, tunnel: Teid) -> Option<Seid> {
        self.tunnels.get(&tunnel).copied()
    }

    fn start(&mut self, ctx: &mut Ctx<'_, Self>) {
        let since = ctx.now().since(Time::ZERO);
        self.started = self.config.epoch.after(since);
        // Identifiers from before a restart must not name new sessions, or a late
        // message would change the wrong one. The fraction of the second tells two restarts
        // apart that follow each other quickly.
        self.next_session = (u64::from(self.started.0) << 32) + u64::from(since.subsec_nanos()) + 1;
        self.silent_until = ctx.now().after(self.config.silence_after_start);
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
            Arrival::Response(purpose, result) => {
                if result.is_ok() {
                    self.hear(from, ctx);
                }
                self.answered(from, purpose, result, ctx);
            }
            Arrival::Repeated => self.hear(from, ctx),
            Arrival::Unasked(_) | Arrival::Discarded => ctx.emit(|| Event::Ignored),
        }
    }

    fn answered(
        &mut self,
        smf: NodeId,
        purpose: Purpose,
        result: Result<Body, Failure>,
        ctx: &mut Ctx<'_, Self>,
    ) {
        match purpose {
            Purpose::Heartbeat => self.heartbeat_answered(smf, result, ctx),
            Purpose::Report(session, data, number) => {
                self.report_answered(session, (data, number), result, ctx);
            }
            Purpose::Usage(session) => {
                let is_accepted = matches!(result, Ok(Body::SessionReportResponse(response)) if response.cause.is_accepted());
                if !is_accepted {
                    ctx.emit(|| Event::NotReported(session));
                }
            }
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
        let body = self.telling(to.peer(), body, ctx.now());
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

impl Upf {
    /// What it adds to its messages while it gets more signaling than it can handle (TS 29.244 §6.2.4). Whoever runs it
    /// says whether it does, because it cannot know that by itself. Usually it says nothing.
    #[must_use]
    pub const fn overload(&mut self) -> &mut OwnOverload {
        &mut self.overload
    }

    /// Adds how much it has to do, if that SMF uses it.
    fn telling(&self, smf: NodeId, body: impl Into<Body>, now: Time) -> Body {
        let association = self.associations.get(&smf);
        let is_used = association.is_some_and(Association::uses_overload);
        let overload = is_used.then(|| self.overload.tell(now)).flatten();
        body.into().telling(overload)
    }
}

impl Node for Upf {
    type Message = Message;
    type Timer = Timer;
    type Event = Event;

    /// Its configuration can have changed since the state for a restart was made.
    fn restart_after(&mut self, before: &Self) {
        self.config.enforces_rates |= before.config.enforces_rates;
    }

    fn handle(&mut self, input: Input<Message, Timer>, ctx: &mut Ctx<'_, Self>) {
        match input {
            Input::Start => self.start(ctx),
            Input::Message { from, message } => match message {
                Message::N4(datagram) => self.receive(from, datagram, ctx),
                Message::N3(datagram) | Message::N9(datagram) => {
                    self.receive_from_tunnel(from, &datagram, ctx);
                }
                Message::N6(packet) => self.receive_from_network(from, &packet, ctx),
            },
            Input::Timer(timer) => match timer {
                Timer::Unanswered(timer) => {
                    if let Some((smf, purpose)) = self.delivery.expired(timer, ctx) {
                        self.answered(smf, purpose, Err(Failure::Silence), ctx);
                    }
                }
                Timer::Heartbeat(smf) => self.send_heartbeat(smf, ctx),
                Timer::Early(session) => self.give_up_early(session, ctx),
                Timer::Period(session, urr) => self.period_is_over(session, urr, ctx),
                Timer::UsageTime(session, urr) => self.usage_time_is_up(session, urr, ctx),
                Timer::Silence(session) => self.may_be_silent(session, ctx),
                Timer::Path(upf) => self.measure_path(upf, ctx),
            },
        }
    }
}
