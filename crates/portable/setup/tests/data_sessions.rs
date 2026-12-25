//! Data sessions between the real phone, gNB and core. The network of a scenario has one
//! data network, so the tests add a second one.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_codec::{
    nas::sm::{PduAddress, SmCause},
    ngap::{self, Cause, CauseRadioNetwork},
    pfcp::{self, NetworkInstance, Timestamp},
    sbi::nudm::{Allowed, DefaultQos, SessionData},
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, SessionType, SscMode},
};
use rusty_core_data_network::{self as data_network, DataNetwork};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, home_network_key, subscribers};
use rusty_core_sim::Sim;
use rusty_core_smf::{self as smf, AddressRange, Smf};
use rusty_core_types::{Dnn, PduSessionId, Supi};
use rusty_core_udm::Udm;
use rusty_core_ue::{self as ue, Command};
use rusty_core_upf::{self as upf, Upf};

const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const SMF: NodeId = NodeId::new(4, 0);
const UPF: NodeId = NodeId::new(5, 0);
const INTERNET: NodeId = NodeId::new(6, 0);
const COMPANY: NodeId = NodeId::new(7, 0);
/// Tells the phone what to do.
const OUTSIDE: NodeId = NodeId::new(8, 0);
/// The hosts that answer pings.
const HOST_ON_INTERNET: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const HOST_OF_COMPANY: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 2);
const EPOCH: Timestamp = Timestamp::from_unix(1_800_000_000);

/// What nodes reported and sent.
#[derive(Default)]
struct Log {
    reports: Vec<Event>,
    sent: Vec<(NodeId, NodeId, Message)>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        match event.kind {
            EventKind::Reported(report) => self.reports.push(report.clone()),
            EventKind::Sent { to, message } => {
                let message = message.with_keys().clone();
                self.sent.push((event.node, to, message));
            }
            _ => {}
        }
    }
}

fn session(number: u8) -> PduSessionId {
    PduSessionId::new(number).unwrap()
}

fn addresses_in(first: [u8; 4], last: [u8; 4]) -> smf::DataNetwork {
    smf::DataNetwork {
        upf: UPF,
        addresses: AddressRange::new(first.into(), last.into()).unwrap(),
        default_qos: DefaultQos {
            five_qi: FiveQi::new(9).unwrap(),
            arp: Arp {
                priority: ArpPriority::new(8).unwrap(),
                may_preempt: false,
                preemptable: true,
            },
        },
        ambr: Ambr {
            downlink: BitRate::new(100_000_000).unwrap(),
            uplink: BitRate::new(50_000_000).unwrap(),
        },
    }
}

/// A subscription that leaves everything to local policy.
fn subscription() -> SessionData {
    SessionData {
        types: Allowed {
            default: SessionType::Ipv4,
            other: vec![],
        },
        ssc_modes: Allowed {
            default: SscMode::Mode1,
            other: vec![],
        },
        default_qos: None,
        ambr: None,
    }
}

/// A network with one phone, which is registered.
struct Network {
    sim: Sim<AnyNode>,
    amf: NodeId,
    udm: NodeId,
    gnb: NodeId,
    phone: NodeId,
    supi: Supi,
}

impl Network {
    /// Takes the nodes of a scenario. The SMF, the UPF and the UDM also know the second
    /// data network.
    fn new() -> Self {
        let scenario = Scenario::parse(ONE_REGISTRATION).unwrap();
        let original = Simulation::new(&scenario).unwrap();
        let node = |name: &str| {
            let mut names = original.names.iter();
            *names.find(|(_, other)| *other == name).unwrap().0
        };
        let (amf, udm, gnb) = (node("amf"), node("udm"), node("gnb-1"));
        let slice = scenario.network.slices[0];
        let [internet, company]: [Dnn; 2] = ["internet", "company"].map(|dnn| dnn.parse().unwrap());

        let mut known = subscribers(&scenario).unwrap();
        for subscriber in known.values_mut() {
            let networks = [&internet, &company].map(|dnn| (dnn.clone(), subscription()));
            subscriber.data_networks = [(slice, networks.into())].into();
        }
        let smf = Smf::new(smf::Config {
            name: pfcp::NodeId::Name("smf.example".into()),
            address: original.addresses[&SMF],
            upfs: [UPF].into(),
            udm,
            networks: BTreeMap::from([(
                slice,
                BTreeMap::from([
                    (internet, addresses_in([10, 45, 0, 2], [10, 45, 0, 9])),
                    (company, addresses_in([10, 46, 0, 2], [10, 46, 0, 9])),
                ]),
            )]),
            epoch: EPOCH,
        })
        .unwrap();
        let upf = Upf::new(upf::Config {
            name: pfcp::NodeId::Name("upf.example".into()),
            n4_address: original.addresses[&UPF],
            n3_address: original.addresses[&UPF],
            smfs: [SMF].into(),
            gnbs: [(original.addresses[&gnb], gnb)].into(),
            data_networks: BTreeMap::from([
                (INTERNET, NetworkInstance(b"internet".into())),
                (COMPANY, NetworkInstance(b"company".into())),
            ]),
            silence_after_start: Duration::ZERO,
            epoch: EPOCH,
        });

        let mut sim = Sim::new(1);
        let mut replaced = BTreeMap::from([
            (
                udm,
                AnyNode::Udm(Udm::new(
                    known,
                    home_network_key(&scenario).into_iter().collect(),
                )),
            ),
            (SMF, AnyNode::Smf(Box::new(smf))),
            (UPF, AnyNode::Upf(Box::new(upf))),
        ]);
        for (id, node) in original.sim.nodes() {
            let node = replaced.remove(&id).unwrap_or_else(|| node.clone());
            sim.insert(id, node, Time::ZERO).unwrap();
        }
        let company = AnyNode::DataNetwork(DataNetwork::new(data_network::Config {
            upf: UPF,
            host: HOST_OF_COMPANY,
        }));
        sim.insert(COMPANY, company, Time::ZERO).unwrap();
        let mut network = Self {
            sim,
            amf,
            udm,
            gnb,
            phone: node("phone-1"),
            supi: *scenario
                .phones
                .values()
                .map(|phone| &phone.supi)
                .next()
                .unwrap(),
        };
        let log = network.run(Duration::from_secs(2));
        assert!(
            log.reports
                .iter()
                .any(|event| matches!(event, Event::Phone(ue::Event::Registered { .. })))
        );
        network
    }

    /// Lets time pass. The SMF and the UPF always have something to do, so the network
    /// never comes to rest.
    fn run(&mut self, time: Duration) -> Log {
        let mut log = Log::default();
        self.sim.run_until(self.sim.now().after(time), &mut log);
        log
    }

    /// Sends a message, and returns what follows within a second.
    fn send(&mut self, from: NodeId, to: NodeId, message: Message) -> Log {
        self.sim.send(from, to, message, &mut ());
        self.run(Duration::from_secs(1))
    }

    fn command(&mut self, command: Command) -> Log {
        self.send(OUTSIDE, self.phone, Message::Command(command))
    }

    fn open(&mut self, number: u8, dnn: Option<&str>) -> Log {
        self.command(Command::OpenSession {
            session: session(number),
            session_type: SessionType::Ipv4,
            dnn: dnn.map(|dnn| dnn.parse().unwrap()),
        })
    }

    fn sessions_of_gnb(&self) -> BTreeMap<PduSessionId, &gnb::DataSession> {
        let Some(AnyNode::Gnb(gnb)) = self.sim.node(self.gnb) else {
            panic!("no gNB");
        };
        gnb.data_sessions(self.phone).collect()
    }

    /// The address of the phone in each session that it has.
    fn sessions_of_phone(&self) -> BTreeMap<PduSessionId, Ipv4Addr> {
        let Some(AnyNode::Phone(phone)) = self.sim.node(self.phone) else {
            panic!("no phone");
        };
        let sessions = phone.data_sessions().map(|(id, session)| {
            let Some(PduAddress::V4(address)) = session.address else {
                panic!("no IPv4 address: {session:?}");
            };
            (id, address)
        });
        sessions.collect()
    }

    /// Checks that everybody has exactly these sessions.
    fn assert_sessions(&self, numbers: &[u8]) {
        let expected: Vec<_> = numbers.iter().copied().map(session).collect();
        assert_eq!(
            Vec::from_iter(self.sessions_of_phone().into_keys()),
            expected
        );
        assert_eq!(Vec::from_iter(self.sessions_of_gnb().into_keys()), expected);
        self.assert_sessions_of_core(numbers);
    }

    fn assert_sessions_of_core(&self, numbers: &[u8]) {
        let (Some(AnyNode::Smf(smf)), Some(AnyNode::Upf(upf)), Some(AnyNode::Udm(udm))) = (
            self.sim.node(SMF),
            self.sim.node(UPF),
            self.sim.node(self.udm),
        ) else {
            panic!("no core");
        };
        assert_eq!(smf.sessions().count(), numbers.len());
        assert_eq!(upf.sessions().count(), numbers.len());
        for number in 1..=15 {
            let has_smf = udm.serving_smf(self.supi, session(number)).is_some();
            assert_eq!(has_smf, numbers.contains(&number), "{number}");
        }
    }

    /// Checks that a ping in this session reaches this data network with the address of the
    /// phone, and that the phone gets the answer.
    fn assert_carries_packets(&mut self, number: u8, data_network: NodeId) {
        let from = self.sessions_of_phone()[&session(number)];
        let to = match data_network {
            INTERNET => HOST_ON_INTERNET,
            _ => HOST_OF_COMPANY,
        };
        let session = session(number);

        let log = self.command(Command::Ping { session, to });

        let mut packets = log.sent.iter().filter_map(|(from, to, message)| {
            matches!(message, Message::N6(_)).then_some((*from, *to))
        });
        assert_eq!(packets.next(), Some((UPF, data_network)));
        assert_eq!(packets.next(), Some((data_network, UPF)));
        assert_eq!(packets.next(), None);
        let answered = [
            Event::DataNetwork(data_network::Event::PingAnswered { from }),
            Event::Phone(ue::Event::PingAnswered {
                session,
                by: to,
                after: Duration::ZERO,
            }),
        ];
        assert_eq!(log.reports, answered);
    }
}

#[test]
fn a_session_carries_packets_until_the_phone_closes_it() {
    let mut network = Network::new();
    network.assert_sessions(&[]);

    let log = network.open(1, None);

    let address = Ipv4Addr::new(10, 45, 0, 2);
    let opened = Event::Smf(smf::Event::DataSessionOpened {
        supi: network.supi,
        session: session(1),
        address,
    });
    assert!(log.reports.contains(&opened), "{:?}", log.reports);
    assert_eq!(network.sessions_of_phone()[&session(1)], address);
    network.assert_sessions(&[1]);
    network.assert_carries_packets(1, INTERNET);

    let log = network.command(Command::CloseSession(session(1)));

    let closed = Event::Phone(ue::Event::SessionClosed {
        session: session(1),
        reason: ue::SessionEnd::Released(SmCause::RegularDeactivation),
    });
    assert!(log.reports.contains(&closed), "{:?}", log.reports);
    network.assert_sessions(&[]);
}

#[test]
fn sessions_of_a_phone_do_not_depend_on_each_other() {
    let mut network = Network::new();
    // Both requests are under way at the same time.
    for (number, dnn) in [(1, "internet"), (2, "company")] {
        let open = Command::OpenSession {
            session: session(number),
            session_type: SessionType::Ipv4,
            dnn: Some(dnn.parse().unwrap()),
        };
        let phone = network.phone;
        network
            .sim
            .send(OUTSIDE, phone, Message::Command(open), &mut ());
    }
    network.run(Duration::from_secs(1));
    network.assert_sessions(&[1, 2]);
    network.assert_carries_packets(1, INTERNET);
    network.assert_carries_packets(2, COMPANY);

    network.command(Command::CloseSession(session(1)));

    network.assert_sessions(&[2]);
    network.assert_carries_packets(2, COMPANY);
    network.open(1, None);
    network.assert_sessions(&[1, 2]);
    network.assert_carries_packets(1, INTERNET);
    network.assert_carries_packets(2, COMPANY);
}

/// The gNB still has an old session with the number, because it got its request again
/// after the session had ended. So it refuses a new one (TS 38.413 §8.2.1.4).
#[test]
fn a_session_that_the_gnb_refuses_is_undone() {
    let mut network = Network::new();
    network.open(2, Some("company"));
    let log = network.open(1, None);
    let request = log.sent.into_iter().find(|(from, _, message)| {
        let Message::N2(octets) = message else {
            return false;
        };
        let message = ngap::Message::decode(octets).unwrap().message;
        *from == network.amf && matches!(message, ngap::Message::PduSessionResourceSetupRequest(_))
    });
    network.command(Command::CloseSession(session(1)));
    let (amf, gnb, request) = request.unwrap();
    network.send(amf, gnb, request);
    network.assert_sessions_of_core(&[2]);

    let log = network.open(1, None);

    let refused = Event::Gnb(gnb::Event::SessionNotSetUp {
        phone: network.phone,
        session: session(1),
        cause: Cause::RadioNetwork(CauseRadioNetwork::MultiplePduSessionIdInstances),
    });
    assert!(log.reports.contains(&refused), "{:?}", log.reports);
    assert_eq!(
        Vec::from_iter(network.sessions_of_phone().into_keys()),
        [session(2)]
    );
    network.assert_sessions_of_core(&[2]);
    network.assert_carries_packets(2, COMPANY);
}

/// The core ends the sessions of a phone that registers from scratch (TS 23.502
/// §4.2.2.2.2), and the gNB drops them with the old connection.
#[test]
fn sessions_end_when_the_phone_registers_again() {
    let mut network = Network::new();
    network.open(1, None);
    network.open(2, Some("company"));
    network.assert_sessions(&[1, 2]);

    network.command(Command::Register);

    network.assert_sessions(&[]);
    network.open(1, None);
    network.assert_sessions(&[1]);
    network.assert_carries_packets(1, INTERNET);
}
