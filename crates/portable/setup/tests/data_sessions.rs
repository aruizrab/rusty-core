//! Data sessions between the real phone, gNB and core. No scenario has an SMF or a UPF
//! yet, so the tests add them. They also play the data network, and send in the name of
//! the gNB what it cannot send yet: the packets of the phone.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_amf::{self as amf, Amf, SmfChoice};
use rusty_core_codec::{
    gtpu::{self, PduSessionContainer, Uplink},
    nas::sm::{PduAddress, SmCause},
    ngap::{self, Cause, CauseRadioNetwork, TunnelAddress},
    pfcp::{self, NetworkInstance, Timestamp},
    sbi::nudm::{Allowed, DefaultQos, SessionData},
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, SessionType, SscMode},
    traffic::{IpPacket, TunnelDatagram},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, Simulation, Timer, subscribers};
use rusty_core_sim::Sim;
use rusty_core_smf::{self as smf, AddressRange, DataNetwork, Smf};
use rusty_core_types::{Dnn, PduSessionId, Qfi, Supi};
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
/// The gNB of the scenario is the first.
const GNB_ADDRESS: Ipv4Addr = Ipv4Addr::new(10, 128, 0, 1);
const EPOCH: Timestamp = Timestamp::from_unix(1_800_000_000);
const SERVER: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);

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

fn data_network(first: [u8; 4], last: [u8; 4]) -> DataNetwork {
    DataNetwork {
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

/// An ICMP echo request without content.
fn ping(from: Ipv4Addr, to: Ipv4Addr) -> Vec<u8> {
    let mut octets = vec![0x45, 0, 0, 28, 0, 0, 0, 0, 64, 1, 0, 0];
    octets.extend(from.octets());
    octets.extend(to.octets());
    octets.extend([8, 0, 0xF7, 0xFF, 0, 0, 0, 0]);
    octets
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
    /// Takes the nodes of a scenario, with an AMF and a UDM that know the SMF.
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

        let new_amf = Amf::new(amf::Config {
            name: "amf".try_into().unwrap(),
            guami: "999-70-010041".parse().unwrap(),
            slices: scenario.network.slices.clone(),
            ciphering: NasAlgorithm::Aes,
            ausf: node("ausf"),
            udm,
            smfs: BTreeMap::from([(
                slice,
                SmfChoice {
                    smf: SMF,
                    default_dnn: internet.clone(),
                },
            )]),
        });
        let mut known = subscribers(&scenario).unwrap();
        for subscriber in known.values_mut() {
            let networks = [&internet, &company].map(|dnn| (dnn.clone(), subscription()));
            subscriber.data_networks = [(slice, networks.into())].into();
        }
        let smf = Smf::new(smf::Config {
            name: pfcp::NodeId::Name("smf.example".into()),
            address: Ipv4Addr::new(192, 0, 2, 3),
            upfs: [UPF].into(),
            udm,
            networks: BTreeMap::from([(
                slice,
                BTreeMap::from([
                    (internet, data_network([10, 45, 0, 2], [10, 45, 0, 9])),
                    (company, data_network([10, 46, 0, 2], [10, 46, 0, 9])),
                ]),
            )]),
            epoch: EPOCH,
        });
        let upf = Upf::new(upf::Config {
            name: pfcp::NodeId::Name("upf.example".into()),
            n4_address: Ipv4Addr::new(192, 0, 2, 4),
            n3_address: Ipv4Addr::new(192, 0, 2, 5),
            smfs: [SMF].into(),
            gnbs: [(GNB_ADDRESS, gnb)].into(),
            data_networks: BTreeMap::from([
                (INTERNET, NetworkInstance(b"internet".into())),
                (COMPANY, NetworkInstance(b"company".into())),
            ]),
            silence_after_start: Duration::ZERO,
            epoch: EPOCH,
        });

        let mut sim = Sim::new(1);
        let mut replaced = BTreeMap::from([
            (amf, AnyNode::Amf(new_amf.unwrap())),
            (udm, AnyNode::Udm(Udm::new(known))),
        ]);
        for (id, node) in original.sim.nodes() {
            let node = replaced.remove(&id).unwrap_or_else(|| node.clone());
            sim.insert(id, node, Time::ZERO).unwrap();
        }
        for (id, node) in [
            (SMF, AnyNode::Smf(Box::new(smf))),
            (UPF, AnyNode::Upf(Box::new(upf))),
        ] {
            sim.insert(id, node, Time::ZERO).unwrap();
        }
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

    /// Checks that packets of a session go both ways, and only between the phone and the
    /// data network. The UPF must use the tunnel of the gNB, and the gNB knows that of
    /// the UPF.
    fn assert_carries_packets(&mut self, number: u8, data_network: NodeId) {
        let address = self.sessions_of_phone()[&session(number)];
        let sessions = self.sessions_of_gnb();
        let (uplink, downlink) = {
            let session = sessions[&session(number)];
            (session.uplink, session.downlink)
        };
        assert_eq!(
            uplink.address,
            TunnelAddress::V4(Ipv4Addr::new(192, 0, 2, 5))
        );

        let to_phone = ping(SERVER, address);
        let log = self.send(data_network, UPF, on_n6(&to_phone));
        let tunnelled = log
            .sent
            .iter()
            .filter_map(|(_, to, message)| match message {
                Message::N3(datagram) => {
                    Some((*to, gtpu::Packet::decode(&datagram.octets).unwrap()))
                }
                _ => None,
            });
        let tunnelled: Vec<_> = tunnelled.collect();
        let [(to, packet)] = tunnelled[..] else {
            panic!("{tunnelled:?}");
        };
        assert_eq!((to, packet.teid), (self.gnb, downlink));
        assert_eq!(packet.message, gtpu::Message::Data(&to_phone));

        let from_phone = ping(address, SERVER);
        let packet = gtpu::Packet {
            teid: uplink.teid,
            sequence: None,
            container: Some(PduSessionContainer::Uplink(Uplink::new(
                Qfi::new(1).unwrap(),
            ))),
            message: gtpu::Message::Data(&from_phone),
        };
        let packet = Message::N3(TunnelDatagram::new(packet.encode().unwrap()));
        let log = self.send(self.gnb, UPF, packet);
        let left = log
            .sent
            .iter()
            .filter(|(_, _, message)| matches!(message, Message::N6(_)));
        let left: Vec<_> = left.collect();
        assert_eq!(left, [&(UPF, data_network, on_n6(&from_phone))]);
    }
}

fn on_n6(packet: &[u8]) -> Message {
    Message::N6(IpPacket {
        octets: packet.into(),
        stands_for: None,
    })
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
