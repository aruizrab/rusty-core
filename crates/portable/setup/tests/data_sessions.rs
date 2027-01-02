//! Data sessions between the real phone, gNB and core. The network of a scenario has one
//! data network, so the tests add a second one.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_codec::{
    nas::sm::{PduAddress, SmCause},
    ngap::{self, Cause, CauseRadioNetwork},
    pfcp::{self, NetworkInstance, Timestamp},
    sbi::nudm::{Allowed, DefaultQos, SessionData},
    session::{Ambr, Arp, ArpPriority, BitRate, FiveQi, SessionType, SscMode, TrafficProtection},
};
use rusty_core_data_network::{self as data_network, DataNetwork};
use rusty_core_gnb as gnb;
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, Event, Message, Simulation, Timer, home_network_key, subscribers,
};
use rusty_core_sim::Sim;
use rusty_core_smf::{self as smf, AddressRange, Smf};
use rusty_core_types::{Dnn, PduSessionId, Supi, collections::BTreeMap};
use rusty_core_udm::Udm;
use rusty_core_ue::{self as ue, Command};
use rusty_core_upf::{self as upf, Gnbs, Upf};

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
            // They come every second, whatever happens.
            EventKind::Reported(Event::Measured(_)) => {}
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
        protection: TrafficProtection::default(),
        anchors: vec![smf::Anchor {
            upf: UPF,
            gnbs: None,
            weight: 1,
            addresses: AddressRange::new(first.into(), last.into()).unwrap(),
        }],
        choice: smf::UpfChoice::Nearest,
        default_qos: DefaultQos {
            priority: None,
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
    sim: Sim<AnyNode, Between>,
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
        Self::with_steps("")
    }

    /// The same with what goes wrong on purpose, as in a scenario.
    fn with_steps(steps: &str) -> Self {
        Self::of(&ONE_REGISTRATION.replacen("timeline:", &format!("timeline:{steps}"), 1))
    }

    /// The network of such a scenario, for as long as a test needs.
    fn of(yaml: &str) -> Self {
        let scenario = Scenario::parse(&yaml.replace("at: 2s", "at: 1000s")).unwrap();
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
            waypoints: Vec::new(),
            udm,
            pcf: None,
            nsacf: None,
            networks: BTreeMap::from([(
                slice,
                BTreeMap::from([
                    (internet, addresses_in([10, 45, 0, 2], [10, 45, 0, 9])),
                    (company, addresses_in([10, 46, 0, 2], [10, 46, 0, 9])),
                ]),
            )]),
            inactivity_timer: None,
            back_off: None,
            epoch: EPOCH,
        })
        .unwrap();
        let whole = |name: &[u8]| upf::DataNetwork::whole(NetworkInstance(name.into()));
        let upf = Upf::new(upf::Config {
            name: pfcp::NodeId::Name("upf.example".into()),
            n4_address: original.addresses[&UPF],
            n3_address: original.addresses[&UPF],
            smfs: [SMF].into(),
            gnbs: Gnbs::Listed([(original.addresses[&gnb], gnb)].into()),
            upfs: BTreeMap::new(),
            checks_senders: false,
            enforces_rates: false,
            data_networks: BTreeMap::from([
                (INTERNET, whole(b"internet")),
                (COMPANY, whole(b"company")),
            ]),
            silence_after_start: Duration::ZERO,
            epoch: EPOCH,
        });

        let mut sim = Sim::with_hook(1, original.sim.hook().clone());
        let mut replaced = BTreeMap::from([
            (
                udm,
                AnyNode::Udm(Box::new(Udm::new(
                    known,
                    home_network_key(&scenario).into_iter().collect(),
                ))),
            ),
            (SMF, AnyNode::Smf(Box::new(smf))),
            (UPF, AnyNode::Upf(Box::new(upf))),
        ]);
        for (id, node) in original.sim.nodes() {
            let node = replaced.remove(&id).unwrap_or_else(|| node.clone());
            sim.insert(id, node, Time::ZERO).unwrap();
        }
        let company = DataNetwork::new(data_network::Config {
            upfs: [UPF].into(),
            host: HOST_OF_COMPANY,
            takes_orders: false,
        });
        let company = AnyNode::DataNetwork(Box::new(company));
        sim.insert(COMPANY, company, Time::ZERO).unwrap();
        let mut network = Self {
            sim,
            amf,
            udm,
            gnb,
            phone: node("phone-1"),
            supi: scenario.every_phone().into_values().next().unwrap().supi,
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

    /// Both ends of the radio connection notice that it is gone.
    fn lose_connection(&mut self) {
        let (gnb, phone) = (self.gnb, self.phone);
        let lost = Message::Downlink(gnb::Downlink::Release);
        self.sim.send(gnb, phone, lost, &mut ());
        self.send(phone, gnb, Message::Uplink(gnb::Uplink::Release));
    }

    fn open(&mut self, number: u8, dnn: Option<&str>) -> Log {
        self.command(Command::OpenSession {
            session: session(number),
            session_type: SessionType::Ipv4,
            dnn: dnn.map(|dnn| dnn.parse().unwrap()),
        })
    }

    /// The operator ends a session.
    fn release(&self, number: u8) -> (NodeId, Message) {
        let command = smf::Command::ReleaseSession {
            supi: self.supi,
            session: session(number),
            cause: SmCause::RegularDeactivation,
        };
        (SMF, command.into())
    }

    /// The phone ends a session.
    fn close(&self, number: u8) -> (NodeId, Message) {
        let command = Command::CloseSession(session(number));
        (self.phone, command.into())
    }

    /// Sends these at the same time, and returns what follows within a second.
    fn send_all(&mut self, messages: Vec<(NodeId, Message)>) -> Log {
        for (to, message) in messages {
            self.sim.send(OUTSIDE, to, message, &mut ());
        }
        self.run(Duration::from_secs(1))
    }

    /// The state of every node, without what only counts up or is random.
    fn state(&self) -> String {
        let nodes = Vec::from_iter(self.sim.nodes());
        let mut state = serde_json::to_string(&nodes).unwrap();
        state.retain(|character| !character.is_ascii_hexdigit());
        state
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
        flows: vec![],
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

/// TS 23.502 §4.3.4.2, step 1e.
#[test]
fn the_network_ends_one_session_of_a_phone() {
    let mut network = Network::new();
    network.open(1, None);
    network.open(2, Some("company"));

    let release = network.release(1);
    let log = network.send_all(vec![release]);

    let closed = Event::Phone(ue::Event::SessionClosed {
        session: session(1),
        reason: ue::SessionEnd::Released(SmCause::RegularDeactivation),
    });
    assert!(log.reports.contains(&closed), "{:?}", log.reports);
    network.assert_sessions(&[2]);
    network.assert_carries_packets(2, COMPANY);
    // The phone may open it again right away.
    network.open(1, None);
    network.assert_sessions(&[1, 2]);
    network.assert_carries_packets(1, INTERNET);
}

/// There are eight addresses, so any that is lost is missed soon.
#[test]
fn opening_and_closing_over_and_over_leaves_nothing_behind() {
    const ROUNDS: usize = 20;
    type Close = fn(&Network) -> Vec<(NodeId, Message)>;
    let ways: [Close; 6] = [
        |network| vec![network.close(1), network.close(2)],
        |network| vec![network.release(1), network.release(2)],
        // Both at once (TS 24.501 §6.3.3.5 c).
        |network| {
            vec![
                network.close(1),
                network.release(1),
                network.release(2),
                network.close(2),
            ]
        },
        |network| vec![network.release(1), network.release(1), network.close(2)],
        // The phone starts from scratch, or leaves and comes back.
        |network| vec![(network.phone, Command::Register.into())],
        |network| {
            let commands = [Command::Deregister, Command::Register];
            commands
                .map(|command| (network.phone, command.into()))
                .into()
        },
    ];
    let mut network = Network::new();
    let mut states = ways.map(|_| Vec::new());
    for _ in 0..ROUNDS {
        for (way, states) in ways.iter().zip(&mut states) {
            network.open(1, None);
            network.open(2, Some("company"));
            network.assert_sessions(&[1, 2]);
            network.assert_carries_packets(1, INTERNET);
            network.assert_carries_packets(2, COMPANY);

            let messages = way(&network);
            network.send_all(messages);

            network.assert_sessions(&[]);
            // Long enough for everything that is still remembered for a while: a UPF keeps an answer for 75 seconds, and
            // forgets it with the next heartbeat.
            network.run(Duration::from_secs(140));
            states.push(network.state());
        }
    }
    for (way, states) in states.iter_mut().enumerate() {
        // In the first round, not everything has happened once.
        states.remove(0);
        states.dedup();
        assert_eq!(states.len(), 1, "way {way}");
    }
}

/// While the session is still being set up, or is ending already.
#[test]
fn a_session_can_end_at_any_moment() {
    type Act = fn(&Network) -> Vec<(NodeId, Message)>;
    /// Why the phone may have a session in the end.
    type Excuse = fn(&Event) -> bool;
    let release: Act = |network| vec![network.release(1)];
    let close: Act = |network| vec![network.close(1)];
    let open: Act = |network| {
        let command = Command::OpenSession {
            session: session(1),
            session_type: SessionType::Ipv4,
            dnn: None,
        };
        vec![(network.phone, command.into())]
    };
    let none: Excuse = |_| false;
    // Before the session is there, the SMF can only refuse it, and then the phone asks again.
    let too_early: Excuse = |event| match event {
        Event::Smf(smf::Event::NothingToRelease { .. }) => true,
        Event::Phone(ue::Event::SessionNotOpened { reason, .. }) => {
            *reason == ue::SessionFailure::Rejected(SmCause::RequestRejectedUnspecified)
        }
        _ => false,
    };
    let not_open_yet: Excuse =
        |event| matches!(event, Event::Phone(ue::Event::SessionNotClosed { .. }));
    let opened_again: Excuse =
        |event| matches!(event, Event::Phone(ue::Event::SessionOpened { .. }));
    for (is_open, first, second, excuse) in [
        (false, open, release, too_early),
        (false, open, close, not_open_yet),
        (true, close, release, none),
        (true, release, close, none),
        (true, release, open, opened_again),
        (true, release, release, none),
    ] {
        let mut network = Network::new();
        if is_open {
            network.open(1, None);
        }
        let start = network.sim.now();
        for (to, message) in first(&network) {
            network.sim.send(OUTSIDE, to, message, &mut ());
        }
        // One step of the simulation later each time, until nothing more happens then.
        let before = network.sim.clone();
        for wait in 0.. {
            network.sim = before.clone();
            for _ in 0..wait {
                network.sim.step(&mut ());
            }
            let is_over = network.sim.now() > start;
            let messages = second(&network);
            let log = network.send_all(messages);
            network.run(Duration::from_secs(120));

            let sessions = network.sessions_of_phone();
            let numbers = if sessions.is_empty() { &[][..] } else { &[1] };
            network.assert_sessions(numbers);
            assert!(
                sessions.is_empty() || log.reports.iter().any(excuse),
                "after {wait} steps"
            );
            // Whatever happened, the next one works.
            if sessions.is_empty() {
                network.open(1, None);
            }
            network.assert_sessions(&[1]);
            network.assert_carries_packets(1, INTERNET);
            if is_over {
                assert!(wait > 1);
                break;
            }
        }
    }
}

/// Bursts that fall into the time without a connection are only late.
#[test]
fn traffic_goes_on_after_the_connection_ended() {
    let (before, after) = ONE_REGISTRATION.split_once("phones:").unwrap();
    let (_, after) = after.split_once("timeline:").unwrap();
    let group = "phones: {}
groups:
  phone:
    count: 1
    first_supi: imsi-999700000000001
    gnbs: [gnb-1]
    traffic: {app: {every: 1s, uplink: {packets: 2, octets: 100}, downlink: {packets: 2, octets: 100}}}
timeline:
  late: {at: 900s, who: phone-1, do: open_session}";
    let mut network = Network::of(&format!("{before}{group}{after}"));
    network.open(1, None);
    network.run(Duration::from_millis(2500));
    network.lose_connection();
    let log = network.run(Duration::from_secs(5));
    let opened = |event: &Event| matches!(event, Event::Phone(ue::Event::SessionOpened { .. }));
    assert!(!log.reports.iter().any(opened));
    let Some(AnyNode::Phone(phone)) = network.sim.node(network.phone) else {
        panic!("no phone");
    };
    let counts = phone.traffic();
    // One burst each second, also in those before.
    assert_eq!((counts.sent.packets, counts.bursts_not_sent), (18, 0));
    assert_eq!(counts.received, counts.sent);
}

/// TS 23.502 §4.2.6: the session stays, but no packet goes into the old tunnel. A service
/// request (§4.2.3.2) brings up a new one.
#[test]
fn a_session_goes_on_after_the_connection_ended() {
    let mut network = Network::new();
    network.open(1, None);
    let ping = Command::Ping {
        session: session(1),
        to: HOST_ON_INTERNET,
    };
    let log = network.command(ping.clone());
    let answer = |(from, _, message): &(NodeId, NodeId, Message)| {
        (*from == INTERNET && matches!(message, Message::N6(_))).then(|| message.clone())
    };
    let packet = log.sent.iter().find_map(answer).unwrap();
    let address = network.sessions_of_phone();

    network.lose_connection();
    assert_eq!(network.sessions_of_gnb().len(), 0);
    network.assert_sessions_of_core(&[1]);
    assert_eq!(network.sessions_of_phone(), address);
    let to_gnb = |log: &Log| {
        let is_tunneled =
            |(from, _, message): &&_| *from == UPF && matches!(message, Message::N3(_));
        log.sent.iter().filter(is_tunneled).count()
    };
    let is_report = |event: &&Event| matches!(event, Event::Smf(smf::Event::SessionReport { .. }));
    // The first packet makes the core call the phone, and the second waits like it (TS 23.502
    // §4.2.3.3).
    network.sim.send(INTERNET, UPF, packet.clone(), &mut ());
    let log = network.send(INTERNET, UPF, packet);
    assert_eq!(log.reports.iter().filter(is_report).count(), 1);
    assert!(log.reports.contains(&Event::Phone(ue::Event::Paged)));
    assert_eq!(to_gnb(&log), 2, "{:?}", log.sent);
    network.assert_sessions(&[1]);

    // The phone can also ask for a tunnel itself when it has something to send.
    network.lose_connection();
    let answered = |log: &Log| {
        let is_answer = |event: &Event| matches!(event, Event::Phone(ue::Event::PingAnswered { session: open, .. }) if *open == session(1));
        log.reports.iter().any(is_answer)
    };
    let log = network.command(ping.clone());
    assert!(answered(&log));
    assert!(!log.reports.contains(&Event::Phone(ue::Event::Paged)));
    assert_eq!(to_gnb(&log), 1, "{:?}", log.sent);
    network.assert_sessions(&[1]);
    assert!(answered(&network.command(ping)));

    // It opens another one, closes the first, and gets its number again.
    network.open(2, None);
    network.assert_carries_packets(2, INTERNET);
    network.command(Command::CloseSession(session(1)));
    network.assert_sessions(&[2]);
    network.open(1, None);
    network.assert_sessions(&[1, 2]);
    network.assert_carries_packets(1, INTERNET);
}

/// TS 24.501 §6.4.1.6 h and §6.4.3.5 f: the phone repeats a request that crossed the end of its connection.
#[test]
fn a_request_survives_the_end_of_the_connection_at_any_moment() {
    let open = Command::OpenSession {
        session: session(1),
        session_type: SessionType::Ipv4,
        dnn: None,
    };
    let close = Command::CloseSession(session(1));
    for (is_open, command, left) in [(false, open, &[1][..]), (true, close, &[])] {
        let mut network = Network::new();
        if is_open {
            network.open(1, None);
        }
        let start = network.sim.now();
        let command = Message::Command(command);
        network.sim.send(OUTSIDE, network.phone, command, &mut ());
        // One step of the simulation later each time, until nothing more happens then.
        let before = network.sim.clone();
        for wait in 0.. {
            network.sim = before.clone();
            for _ in 0..wait {
                network.sim.step(&mut ());
            }
            let is_over = network.sim.now() > start;
            network.lose_connection();
            if is_open {
                // The SMF may wait for a phone that did not get its command, until T3592 expires.
                network.run(Duration::from_secs(16));
            }
            network.assert_sessions_of_core(left);
            let sessions = network.sessions_of_phone().into_keys();
            let expected: Vec<_> = left.iter().copied().map(session).collect();
            assert_eq!(sessions.collect::<Vec<_>>(), expected, "after {wait} steps");
            if is_over {
                assert!(wait > 1);
                break;
            }
        }
    }
}

/// The gNB asks the AMF to let the phone go just when the phone asks for a session, and again
/// when it sends the first ping.
#[test]
fn a_quiet_phone_can_ask_when_it_is_let_go() {
    const ONE_PING: &str = include_str!("../../../../scenarios/one-ping.yaml");
    let area = "    tracking_area: \"000001\"\n";
    let quiet = ONE_PING.replace(area, &format!("{area}    inactivity_timer: 1s\n"));
    let scenario = Scenario::parse(&quiet).unwrap();
    let mut simulation = Simulation::new(&scenario).unwrap();
    let mut log = Log::default();
    let end = Time::ZERO.after(scenario.stop.at);
    simulation.sim.run_until(end, &mut log);
    let count = |is_it: fn(&Event) -> bool| log.reports.iter().filter(|it| is_it(it)).count();
    let answered = count(|it| matches!(it, Event::Phone(ue::Event::PingAnswered { .. })));
    let released = count(|it| matches!(it, Event::Gnb(gnb::Event::PhoneReleased { .. })));
    assert_eq!((answered, released), (2, 4));
}

/// TS 24.501 §6.4.3.5 and §5.5.1.3.4: the network does not answer when the phone closes a session.
/// The phone drops the session in the end, and says so once the network answers again.
#[test]
fn everybody_forgets_a_session_that_the_phone_dropped() {
    let mut network = Network::with_steps(
        "\n  silence: {at: 10s, for: 70s, do: drop, who: {interface: n2, from: gnb-1, to: amf}}",
    );
    network.open(1, None);
    network.open(2, None);
    network.run(Duration::from_secs(8));
    network.command(Command::CloseSession(session(1)));
    network.assert_sessions_of_core(&[1, 2]);

    // Five times T3582, and T3510 and T3511 for the update.
    let log = network.run(Duration::from_secs(120));
    let updated = Event::Phone(ue::Event::RegistrationUpdated);
    assert!(log.reports.contains(&updated), "{:?}", log.reports);
    let left: Vec<_> = network.sessions_of_phone().into_keys().collect();
    assert_eq!(left, [session(2)]);
    network.assert_sessions_of_core(&[2]);
    // The other session goes on.
    let log = network.command(Command::Ping {
        session: session(2),
        to: HOST_ON_INTERNET,
    });
    let answered = |event: &Event| matches!(event, Event::Phone(ue::Event::PingAnswered { .. }));
    assert!(log.reports.iter().any(answered), "{:?}", log.reports);
    network.assert_sessions(&[2]);
}
