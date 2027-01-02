//! An SMF and a UPF, and a network between them that can lose, repeat and delay what
//! they send each other. What the SMF sends others is kept for the test.

use std::{net::Ipv4Addr, time::Duration};

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_codec::pfcp::{
    self, Addresses, ApplyAction, CreateFar, CreatePdr, CreateQer, DestinationInterface, Direction,
    Family, FarId, ForwardingParameters, GateStatus, LocalTunnel, NetworkInstance,
    OuterHeaderCreation, OuterHeaderRemoval, Pdi, PdnType, PdrId, PhoneAddress, PhoneTraffic,
    QerId, Seid, SourceInterface, Timestamp, Tunnel, UpdateFar, UpdateForwardingParameters,
    delivery::Datagram,
};
use rusty_core_node::{Ctx, Effect, EventId, Input, Node, NodeId, Time};
use rusty_core_smf::{self as smf, NewSession, NotSent, Smf};
use rusty_core_types::{Qfi, Teid, collections::BTreeMap};
use rusty_core_upf::{self as upf, DataNetwork, Gnbs, Upf};

pub(crate) const SMF: NodeId = NodeId::new(1, 0);
pub(crate) const UPF: NodeId = NodeId::new(2, 0);
pub(crate) const GNB: NodeId = NodeId::new(3, 0);
pub(crate) const INTERNET: NodeId = NodeId::new(4, 0);
pub(crate) const UDM: NodeId = NodeId::new(5, 0);

/// Types of PFCP messages, the second octet (TS 29.244 §7.3).
pub(crate) const HEARTBEAT: u8 = 1;
pub(crate) const SETUP: u8 = 5;
pub(crate) const RELEASE: u8 = 9;
pub(crate) const ESTABLISHMENT: u8 = 50;
pub(crate) const MODIFICATION: u8 = 52;
pub(crate) const DELETION: u8 = 54;

const EPOCH: Timestamp = Timestamp::from_unix(1_800_000_000);
pub(crate) const PHONE: Ipv4Addr = Ipv4Addr::new(10, 45, 0, 2);
const GNB_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

enum Due {
    Datagram {
        from: NodeId,
        to: NodeId,
        datagram: Datagram,
    },
    /// A timer dies with the node that set it, so it knows how often that restarted.
    SmfTimer(u32, smf::Timer),
    UpfTimer(u32, upf::Timer),
}

/// Decides what happens to a datagram of a node: one delay for each copy that arrives.
pub(crate) type Fate = Box<dyn FnMut(NodeId, &[u8]) -> Vec<Duration>>;

pub(crate) struct Network {
    pub(crate) now: Time,
    pub(crate) smf: Smf,
    pub(crate) upf: Upf,
    pub(crate) smf_events: Vec<smf::Event>,
    pub(crate) upf_events: Vec<upf::Event>,
    /// Types of the messages that were sent, also of those that got lost.
    pub(crate) sent: Vec<u8>,
    /// What the UPF sent to gNBs and data networks.
    pub(crate) user_traffic: Vec<(NodeId, upf::Message)>,
    pub(crate) fate: Fate,
    /// What the SMF sent to others than the UPF.
    pub(crate) outbox: Vec<(NodeId, smf::Message)>,
    queue: BTreeMap<(Time, EventId), Due>,
    next_id: EventId,
    random: [ChaCha8Rng; 2],
    restarts: [u32; 2],
    is_down: [bool; 2],
}

pub(crate) fn smf_config() -> smf::Config {
    smf::Config {
        name: pfcp::NodeId::Name("smf.example".into()),
        address: Ipv4Addr::new(192, 0, 2, 3),
        upfs: [UPF].into(),
        waypoints: Vec::new(),
        udm: UDM,
        pcf: None,
        nsacf: None,
        networks: BTreeMap::new(),
        inactivity_timer: None,
        back_off: None,
        epoch: EPOCH,
    }
}

pub(crate) fn upf_config() -> upf::Config {
    upf::Config {
        name: pfcp::NodeId::Name("upf.example".into()),
        n4_address: Ipv4Addr::new(192, 0, 2, 4),
        n3_address: Ipv4Addr::new(192, 0, 2, 5),
        smfs: [SMF].into(),
        gnbs: Gnbs::Listed(BTreeMap::from([
            (GNB_ADDRESS, GNB),
            (Ipv4Addr::new(192, 0, 2, 2), NodeId::new(3, 1)),
        ])),
        upfs: BTreeMap::new(),
        checks_senders: false,
        enforces_rates: false,
        data_networks: [(
            INTERNET,
            DataNetwork::whole(NetworkInstance(b"internet".into())),
        )]
        .into(),
        silence_after_start: Duration::ZERO,
        epoch: EPOCH,
    }
}

/// The clock of the UPF is an hour behind.
pub(crate) fn earlier_upf_config() -> upf::Config {
    let mut config = upf_config();
    config.epoch.0 -= 3600;
    config
}

/// Arrives at once.
pub(crate) fn deliver(_: NodeId, _: &[u8]) -> Vec<Duration> {
    vec![Duration::ZERO]
}

/// Loses the first `count` messages of a type.
pub(crate) fn lose_first(kind: u8, mut count: usize) -> Fate {
    Box::new(move |_, octets| {
        if octets[1] == kind && count > 0 {
            count -= 1;
            return Vec::new();
        }
        vec![Duration::ZERO]
    })
}

/// Saves a state machine and restores it, which must change nothing.
fn saved<N: Node>(node: &N) -> N {
    serde_json::from_str(&serde_json::to_string(node).unwrap()).unwrap()
}

impl Network {
    pub(crate) fn new() -> Self {
        Self::with(Box::new(deliver))
    }

    /// Both start at once, so the network must know from the start what it does.
    pub(crate) fn with(fate: Fate) -> Self {
        let config = smf_config();
        let mut network = Self {
            now: Time::ZERO,
            smf: Smf::new(config).unwrap(),
            upf: Upf::new(upf_config()),
            smf_events: Vec::new(),
            upf_events: Vec::new(),
            sent: Vec::new(),
            user_traffic: Vec::new(),
            fate,
            outbox: Vec::new(),
            queue: BTreeMap::new(),
            next_id: EventId::default(),
            random: [1, 2].map(ChaCha8Rng::seed_from_u64),
            restarts: [0; 2],
            is_down: [false; 2],
        };
        network.upf_does(|upf, ctx| upf.handle(Input::Start, ctx));
        network.smf_does(|smf, ctx| smf.handle(Input::Start, ctx));
        network
    }

    /// A node stops, and its state and timers are gone. What it sent last still arrives.
    fn stop(&mut self, node: usize, downtime: Duration) {
        self.restarts[node] += 1;
        self.is_down[node] = true;
        self.run(downtime);
        self.is_down[node] = false;
    }

    /// The SMF stops and starts anew, with a configuration.
    pub(crate) fn restart_smf(&mut self, config: smf::Config, downtime: Duration) {
        self.stop(0, downtime);
        self.smf = Smf::new(config).unwrap();
        self.smf_does(|smf, ctx| smf.handle(Input::Start, ctx));
    }

    pub(crate) fn restart_upf(&mut self, downtime: Duration) {
        self.restart_upf_with(upf_config(), downtime);
    }

    pub(crate) fn restart_upf_with(&mut self, config: upf::Config, downtime: Duration) {
        self.stop(1, downtime);
        self.upf = Upf::new(config);
        self.upf_does(|upf, ctx| upf.handle(Input::Start, ctx));
    }

    fn send(&mut self, id: EventId, from: NodeId, to: NodeId, datagram: &Datagram) {
        self.sent.push(datagram.0[1]);
        for delay in (self.fate)(from, &datagram.0) {
            // Copies need numbers of their own.
            let id = if delay.is_zero() {
                id
            } else {
                self.next_id.take_next()
            };
            let datagram = datagram.clone();
            let due = Due::Datagram { from, to, datagram };
            self.queue.insert((self.now.after(delay), id), due);
        }
    }

    pub(crate) fn smf_does<R>(&mut self, act: impl FnOnce(&mut Smf, &mut Ctx<'_, Smf>) -> R) -> R {
        let mut effects = Vec::new();
        let (random, next_id) = (&mut self.random[0], &mut self.next_id);
        let mut ctx = Ctx::new(self.now, SMF, random, next_id, &mut effects, true);
        let result = act(&mut self.smf, &mut ctx);
        assert_eq!(saved(&self.smf), self.smf);
        for effect in effects {
            match effect {
                Effect::Send { id, to, message } => {
                    if let smf::Message::N4(datagram) = message {
                        self.send(id, SMF, to, &datagram);
                    } else {
                        self.outbox.push((to, message));
                    }
                }
                Effect::SetTimer { id, timer, .. } => {
                    let due = Due::SmfTimer(self.restarts[0], timer);
                    self.queue.insert((id.at(), id.event()), due);
                }
                Effect::CancelTimer { timer, .. } => {
                    self.queue.remove(&(timer.at(), timer.event()));
                }
                Effect::Emit { event, .. } => self.smf_events.push(event),
            }
        }
        result
    }

    pub(crate) fn upf_does<R>(&mut self, act: impl FnOnce(&mut Upf, &mut Ctx<'_, Upf>) -> R) -> R {
        let mut effects = Vec::new();
        let (random, next_id) = (&mut self.random[1], &mut self.next_id);
        let mut ctx = Ctx::new(self.now, UPF, random, next_id, &mut effects, true);
        let result = act(&mut self.upf, &mut ctx);
        assert_eq!(saved(&self.upf), self.upf);
        for effect in effects {
            match effect {
                Effect::Send { id, to, message } => match message {
                    upf::Message::N4(datagram) => self.send(id, UPF, to, &datagram),
                    message => self.user_traffic.push((to, message)),
                },
                Effect::SetTimer { id, timer, .. } => {
                    let due = Due::UpfTimer(self.restarts[1], timer);
                    self.queue.insert((id.at(), id.event()), due);
                }
                Effect::CancelTimer { timer, .. } => {
                    self.queue.remove(&(timer.at(), timer.event()));
                }
                Effect::Emit { event, .. } => self.upf_events.push(event),
            }
        }
        result
    }

    /// Lets time pass, with everything that happens in it.
    pub(crate) fn run(&mut self, time: Duration) {
        let end = self.now.after(time);
        while let Some(entry) = self.queue.first_entry() {
            if entry.key().0 > end {
                break;
            }
            let ((at, _), due) = entry.remove_entry();
            self.now = at;
            match due {
                Due::Datagram { from, to, datagram } => {
                    if self.is_down[usize::from(to == UPF)] {
                        continue;
                    }
                    if to == SMF {
                        self.arrive_at_smf(from, datagram);
                    } else if to == UPF {
                        self.arrive_at_upf(from, upf::Message::N4(datagram));
                    }
                }
                Due::SmfTimer(restarts, timer) if restarts == self.restarts[0] => {
                    self.smf_does(|smf, ctx| smf.handle(Input::Timer(timer), ctx));
                }
                Due::UpfTimer(restarts, timer) if restarts == self.restarts[1] => {
                    self.upf_does(|upf, ctx| upf.handle(Input::Timer(timer), ctx));
                }
                Due::SmfTimer(..) | Due::UpfTimer(..) => {}
            }
        }
        self.now = end;
    }

    /// Something arrives at the UPF.
    pub(crate) fn arrive_at_upf(&mut self, from: NodeId, message: upf::Message) {
        let input = Input::Message { from, message };
        self.upf_does(|upf, ctx| upf.handle(input, ctx));
    }

    /// Something arrives at the SMF.
    pub(crate) fn arrive_at_smf(&mut self, from: NodeId, message: impl Into<smf::Message>) {
        let message = message.into();
        let input = Input::Message { from, message };
        self.smf_does(|smf, ctx| smf.handle(input, ctx));
    }

    /// Lets everything happen that is due now, and returns what was reported.
    pub(crate) fn settle(&mut self) -> (Vec<smf::Event>, Vec<upf::Event>) {
        self.after(Duration::ZERO)
    }

    /// The same after some time.
    pub(crate) fn after(&mut self, time: Duration) -> (Vec<smf::Event>, Vec<upf::Event>) {
        self.run(time);
        let events = &mut self.smf_events;
        (std::mem::take(events), std::mem::take(&mut self.upf_events))
    }

    pub(crate) fn establish(&mut self, session: NewSession) -> Result<Seid, NotSent> {
        self.smf_does(|smf, ctx| smf.establish(UPF, session, ctx))
    }

    pub(crate) fn delete(&mut self, session: Seid) -> Result<(), NotSent> {
        self.smf_does(|smf, ctx| smf.delete(session, ctx))
    }

    /// What the UPF has, by the name that the SMF gave it.
    pub(crate) fn sessions_of_upf(&self) -> Vec<Seid> {
        let mut sessions: Vec<_> = self.upf.sessions().map(|(_, s)| s.remote()).collect();
        sessions.sort();
        sessions
    }

    pub(crate) fn sessions_of_smf(&self) -> Vec<Seid> {
        self.smf.sessions().collect()
    }
}

/// An IPv4 session as an SMF would create it: from the phone to the data network, and
/// back only once the tunnel of the gNB is known.
pub(crate) fn new_session() -> NewSession {
    let phone = |direction| PhoneTraffic {
        direction,
        address: PhoneAddress::Given(Addresses::V4(PHONE)),
    };
    let detection = |source, tunnel, direction| Pdi {
        source,
        tunnel,
        network: None,
        phone: vec![phone(direction)],
        filters: Vec::new(),
        application: None,
        flows: Vec::new(),
    };
    let pdr = |id, detection, outer_header_removal, far| CreatePdr {
        id: PdrId(id),
        precedence: 255,
        detection,
        outer_header_removal,
        far: Some(FarId(far)),
        urrs: Vec::new(),
        qers: vec![QerId(1)],
        predefined_rules: Vec::new(),
    };
    let tunnel = LocalTunnel::Choose {
        family: Family::V4,
        same_as: None,
    };
    NewSession {
        pdn_type: PdnType::Ipv4,
        pdrs: vec![
            pdr(
                1,
                detection(SourceInterface::Access, Some(tunnel), Direction::Source),
                Some(OuterHeaderRemoval::GtpUdpIpv4),
                1,
            ),
            pdr(
                2,
                detection(SourceInterface::Core, None, Direction::Destination),
                None,
                2,
            ),
        ],
        fars: vec![
            CreateFar {
                id: FarId(1),
                action: ApplyAction::FORW,
                forwarding: Some(ForwardingParameters {
                    destination: DestinationInterface::Core,
                    network: None,
                    outer_header: None,
                    transport_level_marking: None,
                }),
                bar: None,
            },
            CreateFar {
                id: FarId(2),
                action: ApplyAction::DROP,
                forwarding: None,
                bar: None,
            },
        ],
        qers: vec![CreateQer {
            id: QerId(1),
            correlation: None,
            gate: GateStatus {
                uplink_open: true,
                downlink_open: true,
            },
            maximum: None,
            guaranteed: None,
            qfi: Some(Qfi::new(9).unwrap()),
            reflective: None,
            paging_policy: None,
            averaging_window: None,
        }],
        urrs: Vec::new(),
        is_watched: true,
    }
}

/// Changes nothing.
pub(crate) fn no_change() -> pfcp::SessionModificationRequest {
    pfcp::SessionModificationRequest {
        cp_seid: None,
        remove_pdrs: Vec::new(),
        remove_fars: Vec::new(),
        remove_urrs: Vec::new(),
        remove_qers: Vec::new(),
        remove_bar: None,
        create_pdrs: Vec::new(),
        create_fars: Vec::new(),
        create_urrs: Vec::new(),
        create_qers: Vec::new(),
        create_bar: None,
        update_pdrs: Vec::new(),
        update_fars: Vec::new(),
        update_urrs: Vec::new(),
        update_qers: Vec::new(),
        update_bar: None,
        flags: pfcp::ModificationFlags::default(),
        query_urrs: Vec::new(),
        inactivity_timer: None,
        query: None,
    }
}

/// Sends the packets for the phone to a tunnel of the gNB.
pub(crate) fn towards(teid: u32) -> pfcp::SessionModificationRequest {
    let tunnel = Tunnel {
        teid: Teid(teid),
        addresses: Addresses::V4(GNB_ADDRESS),
    };
    pfcp::SessionModificationRequest {
        update_fars: vec![UpdateFar {
            id: FarId(2),
            action: Some(ApplyAction::FORW),
            forwarding: Some(UpdateForwardingParameters {
                destination: Some(DestinationInterface::Access),
                network: None,
                outer_header: Some(OuterHeaderCreation(tunnel)),
                transport_level_marking: None,
                flags: pfcp::ModificationFlags::default(),
            }),
            bar: None,
        }],
        ..no_change()
    }
}
