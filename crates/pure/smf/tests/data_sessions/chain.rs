use std::collections::{BTreeSet, VecDeque};

use rand_chacha::ChaCha8Rng;
use rand_core::SeedableRng;
use rusty_core_codec::sbi::npcf::{
    self, Counting, CreateSmPolicy, Dnai, Monitoring, SmPolicy, SmPolicyRef, SteeringRule,
    UpdateNotify, Used,
};
use rusty_core_node::{Ctx, Effect, EventId, Input, Node, Time};
use rusty_core_smf::Waypoint;
use rusty_core_upf::Upf;

use super::{
    common::{MODIFICATION, SMF, upf_config},
    policy::{PCF, rule},
    usage::{SERVER, echo},
    *,
};

/// From the one at the data network to the one at the gNB.
pub(super) const UPFS: [NodeId; 3] = [NodeId::new(2, 0), NodeId::new(2, 1), NodeId::new(2, 2)];
/// What the PCF calls the places of these UPFs, by their number.
const PLACES: [(&str, usize); 3] = [("end", 0), ("middle", 1), ("near", 2)];
const POLICY: u64 = 5;

const ADDRESSES: [Ipv4Addr; 3] = [
    Ipv4Addr::new(192, 0, 2, 100),
    Ipv4Addr::new(192, 0, 2, 101),
    Ipv4Addr::new(192, 0, 2, 102),
];

/// An SMF and three UPFs in a row. Messages between them take no time, and no timer ever ends.
pub(super) struct Chain {
    pub(super) smf: Smf,
    pub(super) upfs: [Upf; 3],
    /// What the SMF sent to others than UPFs.
    sent: Vec<Message>,
    /// What it reported.
    pub(super) events: Vec<Event>,
    pub(super) due: VecDeque<(NodeId, NodeId, Datagram)>,
    /// Changes of the second UPF wait here, if the test wants that.
    pub(super) held: Option<Vec<Datagram>>,
    /// How many answers of the phone and the gNB the AMF has passed on.
    pub(super) answers: u64,
    /// How often the PCF decided how to count.
    decisions: u64,
    random: ChaCha8Rng,
    next_id: EventId,
}

impl Chain {
    pub(super) fn new() -> Self {
        let waypoint = |upf, gnbs, upfs: &[NodeId]| Waypoint {
            upf: UPFS[upf],
            gnbs,
            slices: None,
            upfs: upfs.iter().copied().collect(),
        };
        let mut network = internet();
        network.anchors[0].gnbs = Some(BTreeSet::new());
        let networks = BTreeMap::from([("internet".parse().unwrap(), network)]);
        let config = smf::Config {
            upfs: UPFS.into(),
            waypoints: vec![
                waypoint(0, Some(BTreeSet::new()), &[]),
                waypoint(1, Some(BTreeSet::new()), &UPFS[..1]),
                waypoint(2, None, &UPFS[1..2]),
            ],
            places: PLACES
                .into_iter()
                .map(|(name, upf)| (Dnai(name.to_owned()), UPFS[upf]))
                .collect(),
            pcf: Some(PCF),
            networks: BTreeMap::from([("1".parse().unwrap(), networks)]),
            ..smf_config()
        };
        let upfs = [0, 1, 2].map(|n| {
            Upf::new(upf::Config {
                name: pfcp::NodeId::Name(format!("upf-{n}.example")),
                n4_address: ADDRESSES[n],
                n3_address: ADDRESSES[n],
                upfs: [0, 1, 2]
                    .into_iter()
                    .filter(|other| *other != n)
                    .map(|other| (ADDRESSES[other], UPFS[other]))
                    .collect(),
                ..upf_config()
            })
        });
        let mut chain = Self {
            smf: Smf::new(config).unwrap(),
            upfs,
            sent: Vec::new(),
            events: Vec::new(),
            due: VecDeque::new(),
            held: None,
            answers: 0,
            decisions: 1,
            random: ChaCha8Rng::seed_from_u64(1),
            next_id: EventId::default(),
        };
        for upf in 0..3 {
            chain.upf_gets(upf, Input::Start);
        }
        chain.smf_gets(Input::Start);
        chain
    }

    fn smf_gets(&mut self, input: Input<Message, smf::Timer>) {
        let mut effects = Vec::new();
        let (random, ids) = (&mut self.random, &mut self.next_id);
        let mut ctx = Ctx::new(Time::ZERO, SMF, random, ids, &mut effects, true);
        self.smf.handle(input, &mut ctx);
        for effect in effects {
            match effect {
                Effect::Send { to, message, .. } => match message {
                    Message::N4(datagram) => self.due.push_back((SMF, to, datagram)),
                    other => self.sent.push(other),
                },
                Effect::Emit { event, .. } => self.events.push(event),
                Effect::SetTimer { .. } | Effect::CancelTimer { .. } => {}
            }
        }
    }

    pub(super) fn upf_gets(&mut self, upf: usize, input: Input<upf::Message, upf::Timer>) {
        let mut effects = Vec::new();
        let (random, ids) = (&mut self.random, &mut self.next_id);
        let mut ctx = Ctx::new(Time::ZERO, UPFS[upf], random, ids, &mut effects, true);
        self.upfs[upf].handle(input, &mut ctx);
        for effect in effects {
            if let Effect::Send { to, message, .. } = effect {
                match message {
                    upf::Message::N4(datagram) => self.due.push_back((UPFS[upf], to, datagram)),
                    // The way between them.
                    message => {
                        if let Some(next) = UPFS.iter().position(|it| *it == to) {
                            let from = UPFS[upf];
                            self.upf_gets(next, Input::Message { from, message });
                        }
                    }
                }
            }
        }
    }

    /// Something arrives at the SMF, and all that follows. Returns what the SMF sent to others.
    pub(super) fn tell(&mut self, from: NodeId, message: impl Into<Message>) -> Vec<Message> {
        let message = message.into();
        self.smf_gets(Input::Message { from, message });
        self.go_on()
    }

    pub(super) fn go_on(&mut self) -> Vec<Message> {
        while let Some((from, to, datagram)) = self.due.pop_front() {
            if to == SMF {
                let message = Message::N4(datagram);
                self.smf_gets(Input::Message { from, message });
            } else if let Some(held) = &mut self.held
                && (to, datagram.0[1]) == (UPFS[1], MODIFICATION)
            {
                held.push(datagram);
            } else {
                let upf = UPFS.iter().position(|it| *it == to).unwrap();
                let message = upf::Message::N4(datagram);
                self.upf_gets(upf, Input::Message { from, message });
            }
        }
        std::mem::take(&mut self.sent)
    }

    /// The UDM and the PCF allow a session. Returns how the SMF names it, and what it sent after that.
    fn open(&mut self, threshold: Option<u64>) -> (SmContextRef, Vec<Message>) {
        let question = self.ask();
        let context = question.operation.notify;
        (context, self.decide(&question, threshold, None))
    }

    /// The UDM allows a session. Returns what the SMF asks the PCF.
    pub(super) fn ask(&mut self) -> Request<CreateSmPolicy> {
        self.go_on();
        let operation = CreateSmContext {
            supi: supi(1),
            guami: "999-70-010041".parse().unwrap(),
            session: number(),
            slice: "1".parse().unwrap(),
            dnn: "internet".parse().unwrap(),
            nas: wants(SessionType::Ipv4),
            gnb: Some("000001/24".parse().unwrap()),
            recovery_time: RecoveryTime::ZERO,
        };
        let id = RequestId(1);
        let sent = self.tell(
            AMF,
            nsmf::Message::CreateSmContext(Request { id, operation }),
        );
        let [Message::Nudm(nudm::Message::GetSessionData(question))] = &sent[..] else {
            panic!("{sent:?}");
        };
        let answer = question.respond(Ok(subscription()));
        let sent = self.tell(UDM, nudm::Message::GetSessionDataResponse(answer));
        let [Message::Npcf(npcf::Message::CreateSmPolicy(question))] = &sent[..] else {
            panic!("{sent:?}");
        };
        question.clone()
    }

    pub(super) fn decide(
        &mut self,
        question: &Request<CreateSmPolicy>,
        threshold: Option<u64>,
        steering: Option<Box<SteeringRule>>,
    ) -> Vec<Message> {
        let answer = question.respond(Ok(SmPolicy {
            reference: policy(),
            decision: rule(100, 9),
            is_stopped: false,
            monitoring: until(threshold),
            steering,
        }));
        self.tell(PCF, npcf::Message::CreateSmPolicyResponse(answer))
    }

    /// The PCF decides this after all else.
    pub(super) fn latest(&mut self, monitoring: Option<Monitoring>) -> Option<Monitoring> {
        self.decisions += 1;
        monitoring.map(|monitoring| Monitoring {
            number: self.decisions,
            ..monitoring
        })
    }

    /// The phone sends a packet of this size to a server.
    pub(super) fn uplink(&mut self, length: usize, server: Ipv4Addr) {
        let (_, session) = self.upfs[2].sessions().next().unwrap();
        let tunnel = session.rules().pdrs[&PdrId(1)].detection.tunnel;
        let Some(LocalTunnel::Given(tunnel)) = tunnel else {
            panic!("no tunnel");
        };
        let flow = gtpu::Uplink::new(Qfi::new(1).unwrap());
        let packet = gtpu::Packet {
            teid: tunnel.teid,
            sequence: None,
            container: Some(gtpu::PduSessionContainer::Uplink(flow)),
            message: gtpu::Message::Data(&echo(length, FIRST, server)),
        };
        let message = upf::Message::N3(TunnelDatagram::new(packet.encode().unwrap()));
        let from = common::GNB;
        self.upf_gets(2, Input::Message { from, message });
    }

    /// Something for the phone arrives at a UPF from the data network.
    pub(super) fn downlink(&mut self, upf: usize, length: usize, server: Ipv4Addr) {
        let message = upf::Message::N6(IpPacket {
            octets: echo(length, server, FIRST),
            stands_for: None,
        });
        let from = INTERNET;
        self.upf_gets(upf, Input::Message { from, message });
    }

    /// Which UPFs count.
    fn counting(&self) -> [bool; 3] {
        [0, 1, 2].map(|upf| {
            let (_, session) = self.upfs[upf].sessions().next().unwrap();
            let mut pdrs = session.rules().pdrs.values();
            pdrs.any(|pdr| !pdr.urrs.is_empty())
        })
    }
}

/// Reports each time that so much was used, always under the same key. This is the first decision about it.
pub(super) fn until(threshold: Option<u64>) -> Option<Monitoring> {
    threshold.map(|threshold| Monitoring {
        key: 1,
        threshold,
        number: 1,
    })
}

pub(super) fn policy() -> SmPolicyRef {
    SmPolicyRef {
        supi: supi(1),
        session: number(),
        number: POLICY,
    }
}

pub(super) fn is_offer(message: &Message) -> bool {
    matches!(
        message,
        Message::Namf(namf::Message::N1N2MessageTransfer(_))
    )
}

/// Each packet passes three UPFs and counts once.
#[test]
fn only_the_upf_at_the_data_network_counts() {
    let mut chain = Chain::new();
    let (_, sent) = chain.open(Some(1000));
    assert!(sent.iter().any(is_offer), "{sent:?}");
    assert_eq!(chain.counting(), [true, false, false]);

    chain.uplink(1200, SERVER);
    let sent = chain.go_on();
    let [Message::Npcf(npcf::Message::UpdateSmPolicy(report))] = &sent[..] else {
        panic!("{sent:?}");
    };
    let used = Used {
        key: 1,
        uplink: 1200,
        downlink: 0,
    };
    assert_eq!(report.operation.used, [used]);
}

/// The gNB hears of the session only when each UPF knows the next one. If the PCF wants something
/// counted meanwhile, the answer of the UPF that counts does not look like the one of another UPF.
#[test]
fn counting_does_not_hide_that_a_upf_is_not_ready() {
    let mut chain = Chain::new();
    chain.held = Some(Vec::new());
    let (context, sent) = chain.open(None);
    assert!(!sent.iter().any(is_offer), "{sent:?}");
    let operation = UpdateNotify {
        policy: policy(),
        context,
        decision: rule(100, 9),
        is_stopped: false,
        counting: Some(Counting {
            monitoring: until(Some(1000)),
        }),
        steering: None,
    };
    let id = RequestId(2);
    let sent = chain.tell(PCF, npcf::Message::UpdateNotify(Request { id, operation }));
    assert!(!sent.iter().any(is_offer), "{sent:?}");

    let held = chain.held.take().unwrap();
    assert_eq!(held.len(), 1);
    let held = held.into_iter().map(|datagram| (SMF, UPFS[1], datagram));
    chain.due.extend(held);
    let sent = chain.go_on();
    assert!(sent.iter().any(is_offer), "{sent:?}");
    assert_eq!(chain.counting(), [true, false, false]);
}
