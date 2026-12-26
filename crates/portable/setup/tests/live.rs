//! A core for radios outside. The radio here is our own in another scheduler, so everything
//! between the two crosses the border of both.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_codec::ngap::NodeName;
use rusty_core_crypto::Profile;
use rusty_core_gnb::{self as gnb, Gnb};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::{Configuration, KeyFile};
use rusty_core_setup::{AMF, AnyNode, Between, Event, LiveCore, Measurement, Message, Timer, UPF};
use rusty_core_sim::{Outbound, Seed, Sim};
use rusty_core_types::{PduSessionId, Supi};
use rusty_core_ue::{self as ue, Command, ConcealmentKey, Phone};

const CONFIGURATION: &str = "
format: 1
network: {plmn: 999-70, slices: [1, 2]}
n3: {address: 192.0.2.7}
";
const KEYS: &str = "
format: 1
home_network:
  - {id: 7, profile: b, private_key: 1111111111111111111111111111111111111111111111111111111111111111}
subscribers:
  - {supi: imsi-999700000000001, k: 00112233445566778899001122334455, opc: 63bfa50ee6523365ff14c1f45f88737d}
  - {supi: imsi-999700000000002, k: 00112233445566778899001122334455, opc: 63bfa50ee6523365ff14c1f45f88737d, slices: [2]}
";

const GNB: NodeId = NodeId::new(100, 1);
const PHONE: NodeId = NodeId::new(200, 1);
const GNB_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 33);

type Core = LiveCore<Seed>;

/// What was measured in the core.
#[derive(Default)]
struct Measured(BTreeMap<String, u64>);

impl Observer<AnyNode> for Measured {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Measured(measured)) = event.kind
            && measured.what.is_counter()
        {
            let sum = self.0.entry(measured.what.name().to_owned()).or_default();
            *sum += measured.value;
        }
    }
}

/// The core, and the radio outside of it.
struct Lab {
    core: Core,
    radio: Sim<AnyNode, Between>,
    /// The number of the connection of the gNB.
    connection: u32,
    measured: Measured,
}

impl Lab {
    fn new(supi: &str) -> Self {
        let configuration = Configuration::parse(CONFIGURATION).unwrap();
        let keys = KeyFile::parse(KEYS, &configuration).unwrap();
        let core = Core::new(&configuration, &keys, Seed(1), 1_800_000_000).unwrap();

        let mut radio = Sim::with_hook(2, Between::default());
        radio.open_group(AMF.group());
        radio.open_group(UPF.group());
        let gnb = Gnb::new(gnb::Config {
            amf: AMF,
            name: NodeName::try_from("gnb-1").unwrap(),
            id: "000001/24".parse().unwrap(),
            plmn: configuration.plmn,
            tracking_area: "000001".parse().unwrap(),
            slices: configuration.slices.clone(),
            n3_address: GNB_ADDRESS,
            upfs: BTreeMap::from([(configuration.n3_address, UPF)]),
        });
        radio
            .insert(GNB, AnyNode::Gnb(gnb.unwrap()), Time::ZERO)
            .unwrap();
        let supi: Supi = supi.parse().unwrap();
        let (id, key) = keys.home_network.first_key_value().unwrap();
        let public_key = key.private_key.public_key(Profile::B).unwrap();
        let phone = Phone::new(ue::Config {
            gnb: GNB,
            supi,
            network: configuration.plmn,
            k: keys.subscribers[&supi].k.clone(),
            opc: keys.subscribers[&supi].opc.clone(),
            concealment_key: ConcealmentKey::new(*id, public_key).ok(),
        });
        let phone = AnyNode::Phone(Box::new(phone.unwrap()));
        radio.insert(PHONE, phone, Time::ZERO).unwrap();
        Self {
            core,
            radio,
            connection: 0,
            measured: Measured::default(),
        }
    }

    /// Runs both for this long, and carries their messages in steps of a millisecond.
    fn run(&mut self, time: Duration) {
        let end = self.radio.now().after(time);
        while self.radio.now() < end {
            let now = self.radio.now().after(Duration::from_millis(1));
            self.radio.run_until(now, &mut ());
            for Outbound { from, to, message } in self.radio.take_outbound() {
                assert_eq!(from, GNB);
                let peer = match message {
                    Message::N2(_) | Message::N2Lost => Core::n2_peer(self.connection),
                    _ => Core::n3_peer(GNB_ADDRESS),
                };
                self.core.sim.send(peer, to, message, &mut self.measured);
            }
            self.core.sim.run_until(now, &mut self.measured);
            for Outbound { from, to, message } in self.core.sim.take_outbound() {
                match message {
                    Message::N2(_) => assert_eq!(Core::n2_connection(to), Some(self.connection)),
                    _ => assert_eq!(Core::n3_address(to), Some(GNB_ADDRESS)),
                }
                self.radio.send(from, GNB, message, &mut ());
            }
        }
    }

    fn tell(&mut self, command: Command) {
        self.radio.send(PHONE, PHONE, command.into(), &mut ());
    }

    fn phone(&self) -> &Phone {
        match self.radio.node(PHONE) {
            Some(AnyNode::Phone(phone)) => phone,
            other => panic!("{other:?}"),
        }
    }

    fn sessions(&self) -> usize {
        self.phone().data_sessions().count()
    }
}

fn open_session() -> Command {
    Command::OpenSession {
        session: PduSessionId::new(1).unwrap(),
        session_type: rusty_core_codec::session::SessionType::Ipv4,
        dnn: Some("internet".parse().unwrap()),
    }
}

fn ping() -> Command {
    Command::Ping {
        session: PduSessionId::new(1).unwrap(),
        to: Ipv4Addr::new(198, 51, 100, 1),
    }
}

#[test]
fn a_phone_outside_registers_and_its_ping_is_answered() {
    let mut lab = Lab::new("imsi-999700000000001");
    lab.run(Duration::from_millis(100));
    lab.tell(Command::Register);
    lab.run(Duration::from_millis(500));
    assert!(lab.phone().is_registered());
    lab.tell(open_session());
    lab.run(Duration::from_millis(500));
    assert_eq!(lab.sessions(), 1);
    for _ in 0..3 {
        lab.tell(ping());
    }
    lab.run(Duration::from_secs(1));
    assert_eq!(lab.phone().answered_pings(), 3);

    let measured = |what: Measurement| lab.measured.0[what.name()];
    assert_eq!(measured(Measurement::Registrations), 1);
    assert_eq!(measured(Measurement::SessionCreations), 1);
    assert_eq!(measured(Measurement::PacketsIn), 3);
    assert_eq!(measured(Measurement::PacketsOut), 3);
}

/// Each connection is a new gNB for the AMF, and the phone goes on where it was.
#[test]
fn a_gnb_that_lost_its_connection_comes_back() {
    let mut lab = Lab::new("imsi-999700000000001");
    lab.run(Duration::from_millis(100));
    lab.tell(Command::Register);
    lab.run(Duration::from_millis(500));

    lab.core
        .sim
        .send(Core::n2_peer(0), AMF, Message::N2Lost, &mut ());
    lab.radio.send(AMF, GNB, Message::N2Lost, &mut ());
    lab.connection = 1;
    lab.run(Duration::from_secs(20));
    let Some(AnyNode::Amf(amf)) = lab.core.sim.node(AMF) else {
        panic!("there is an AMF");
    };
    assert!(amf.gnb(Core::n2_peer(0)).is_none());
    assert!(amf.gnb(Core::n2_peer(1)).is_some());

    lab.tell(Command::Register);
    lab.run(Duration::from_secs(1));
    lab.tell(open_session());
    lab.run(Duration::from_secs(1));
    lab.tell(ping());
    lab.run(Duration::from_secs(1));
    assert_eq!(lab.phone().answered_pings(), 1);
}

#[test]
fn a_subscriber_gets_only_its_slices() {
    let mut lab = Lab::new("imsi-999700000000002");
    lab.run(Duration::from_millis(100));
    lab.tell(Command::Register);
    lab.run(Duration::from_millis(500));
    let Some(AnyNode::Amf(amf)) = lab.core.sim.node(AMF) else {
        panic!("there is an AMF");
    };
    let registration = amf
        .registration("imsi-999700000000002".parse().unwrap())
        .unwrap();
    let slices: Vec<_> = registration
        .allowed_slices
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(slices, ["2"]);
}
