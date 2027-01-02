//! A core for radios outside. The radio here is our own in another scheduler, so everything
//! between the two crosses the border of both.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use rusty_core_amf as amf;
use rusty_core_codec::icmp::Echo;
use rusty_core_codec::load::port_of;
use rusty_core_codec::ngap::{self, RanUeNgapId};
use rusty_core_codec::session::{Ambr, BitRate, Protected};
use rusty_core_codec::stream::{First, Key, ORDER_PORT, Order, Schedule, Size, Stream};
use rusty_core_codec::traffic::IpPacket;
use rusty_core_data_network as data_network;
use rusty_core_node::{EventKind, Observer, RunEvent, Time};
use rusty_core_scenario::{Configuration, KeyFile};
use rusty_core_setup::{
    AMF, AnyNode, Between, Event, INTERNET, LiveCore, Measurement, Message, Timer, UPF,
    outside_address,
};
use rusty_core_sim::{Outbound, Seed, Sim};
use rusty_core_types::{Random, collections::BTreeMap};
use rusty_core_ue::{Command, Phone};
use rusty_core_upf as upf;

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

const GNB_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 33);

mod radio;

use radio::{GNB, PHONE, open_session, ping};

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

/// Counts the packets that the UPF drops because of who sent them.
#[derive(Default)]
struct FromStrangers(usize);

impl Observer<AnyNode> for FromStrangers {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Upf(upf::Event::Dropped { reason, .. })) = event.kind
            && *reason == upf::DropReason::WrongSender
        {
            self.0 += 1;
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
    /// The latest packet of the phone in its tunnel.
    uplink: Option<Message>,
    /// How many packets left for a real network.
    on_n6: usize,
    /// What the gNB told the AMF.
    on_n2: Vec<ngap::Message>,
}

impl Lab {
    fn new(supi: &str) -> Self {
        Self::with(supi, "")
    }

    /// With something more in the configuration.
    fn with(supi: &str, more: &str) -> Self {
        Self::configured(supi, &format!("{CONFIGURATION}{more}"))
    }

    fn configured(supi: &str, configuration: &str) -> Self {
        let configuration = Configuration::parse(configuration).unwrap();
        let keys = KeyFile::parse(KEYS, &configuration).unwrap();
        let core = Core::new(&configuration, &keys, Seed(1), 1_800_000_000).unwrap();

        let radio = radio::radio(&configuration, &keys, supi, GNB_ADDRESS);
        Self {
            core,
            radio,
            connection: 0,
            measured: Measured::default(),
            uplink: None,
            on_n6: 0,
            on_n2: Vec::new(),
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
                match &message {
                    Message::N3(_) => self.uplink = Some(message.clone()),
                    Message::N2(octets) => {
                        self.on_n2
                            .push(ngap::Message::decode(octets).unwrap().message);
                    }
                    _ => {}
                }
                let peer = match message {
                    Message::N2(_) | Message::N2Lost => Core::n2_peer(self.connection),
                    _ => Core::n3_peer(GNB_ADDRESS),
                };
                self.core.sim.send(peer, to, message, &mut self.measured);
            }
            self.core.sim.run_until(now, &mut self.measured);
            for Outbound { from, to, message } in self.core.sim.take_outbound() {
                match message {
                    // A host in a real network answers.
                    Message::N6(ref packet) => {
                        assert_eq!((from, to), (UPF, INTERNET));
                        let ping = Echo::decode(&packet.octets).unwrap();
                        let answer = IpPacket {
                            octets: ping.reply().encode().unwrap(),
                            stands_for: None,
                            departure: None,
                        };
                        let sim = &mut self.core.sim;
                        sim.send(INTERNET, UPF, Message::N6(answer), &mut self.measured);
                        self.on_n6 += 1;
                        continue;
                    }
                    Message::N2(_) => assert_eq!(Core::n2_connection(to), Some(self.connection)),
                    _ => assert_eq!(outside_address(to), Some(GNB_ADDRESS)),
                }
                self.radio.send(from, GNB, message, &mut ());
            }
        }
    }

    fn tell(&mut self, command: Command) {
        radio::tell(&mut self.radio, command);
    }

    fn phone(&self) -> &Phone {
        radio::phone(&self.radio)
    }

    fn sessions(&self) -> usize {
        self.phone().data_sessions().count()
    }
}

#[test]
fn packets_leave_only_for_an_open_data_network() {
    for (more, leave) in [("", 0), ("n6: {access: sockets}", 2)] {
        let mut lab = Lab::with("imsi-999700000000001", more);
        assert_eq!(lab.core.names[&INTERNET], "internet");
        lab.run(Duration::from_millis(100));
        lab.tell(Command::Register);
        lab.run(Duration::from_millis(500));
        lab.tell(open_session());
        lab.run(Duration::from_millis(500));
        for _ in 0..2 {
            lab.tell(ping());
        }
        lab.run(Duration::from_secs(1));
        assert_eq!((lab.phone().answered_pings(), lab.on_n6), (2, leave));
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
    let rate = BitRate::new(1_000_000_000).unwrap();
    let limit = Ambr {
        downlink: rate,
        uplink: rate,
    };
    let Some(AnyNode::Gnb(gnb)) = lab.radio.node(GNB) else {
        panic!("no gNB");
    };
    assert_eq!(gnb.limit(PHONE), Some(limit));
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

/// Counts what the simulated host drops.
struct DroppedByHost(usize);

impl Observer<AnyNode> for DroppedByHost {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::DataNetwork(data_network::Event::Dropped)) = event.kind {
            self.0 += 1;
        }
    }
}

/// Phones outside could make it remember and send more than there is room and time for.
#[test]
fn the_host_begins_no_traffic_for_phones_outside() {
    let mut lab = Lab::new("imsi-999700000000001");
    let order = Order {
        source: SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), port_of(0)),
        destination: SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 1), ORDER_PORT),
        schedule: Schedule {
            stream: Stream {
                every: Random::Fixed(1_000_000_000),
                first: First::Every,
                uplink: None,
                downlink: Some(Size::Octets(Random::Fixed(100))),
            },
            key: Key::new(1, 1),
            start: Duration::ZERO,
            until: Duration::from_secs(60),
            real: true,
            number: 0,
            burst: 0,
            revision: 0,
            is_habit: false,
        },
    };
    let packet = order.encode();
    assert_eq!(Order::decode(&packet.octets), Some(order));
    let mut dropped = DroppedByHost(0);
    let sim = &mut lab.core.sim;
    sim.send(UPF, INTERNET, Message::N6(packet), &mut dropped);
    sim.run_until(Time::ZERO.after(Duration::from_secs(1)), &mut dropped);
    assert_eq!(dropped.0, 1);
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

/// N4 stays inside the process, but the recording shows its addresses.
#[test]
fn the_smf_has_another_address_than_the_upf() {
    for address in ["192.0.2.7", "172.16.0.1"] {
        let yaml = CONFIGURATION.replace("192.0.2.7", address);
        let configuration = Configuration::parse(&yaml).unwrap();
        let keys = KeyFile::parse(KEYS, &configuration).unwrap();
        let core = Core::new(&configuration, &keys, Seed(1), 0).unwrap();
        let addresses: Vec<_> = core.addresses.values().collect();
        assert_ne!(addresses[0], addresses[1]);
    }
}

#[test]
fn only_gnbs_on_the_list_serve_phones() {
    for (id, is_served) in [("000001/24", true), ("000002/24", false)] {
        let gnbs = format!("gnbs: [{{id: {id}, addresses: [{GNB_ADDRESS}]}}]");
        let mut lab = Lab::with("imsi-999700000000001", &gnbs);
        lab.run(Duration::from_millis(100));
        lab.tell(Command::Register);
        lab.run(Duration::from_millis(500));
        lab.tell(open_session());
        lab.run(Duration::from_millis(500));
        lab.tell(ping());
        lab.run(Duration::from_millis(500));
        assert_eq!(lab.phone().is_registered(), is_served, "{id}");
        assert_eq!(lab.phone().answered_pings(), u64::from(is_served), "{id}");
    }
}

/// Another address is a stranger for the tunnel of this phone, also if it is on the list.
#[test]
fn nobody_else_sends_in_the_tunnel_of_a_phone() {
    let other = Ipv4Addr::new(192, 0, 2, 34);
    let listed = format!("gnbs: [{{id: 000001/24, addresses: [{GNB_ADDRESS}, {other}]}}]");
    for gnbs in ["", &listed] {
        let mut lab = Lab::with("imsi-999700000000001", gnbs);
        lab.run(Duration::from_millis(100));
        for command in [Command::Register, open_session(), ping()] {
            lab.tell(command);
            lab.run(Duration::from_millis(500));
        }
        assert_eq!(lab.phone().answered_pings(), 1);
        let copy = lab.uplink.unwrap();
        for (from, dropped) in [(GNB_ADDRESS, 0), (other, 1)] {
            let mut strangers = FromStrangers::default();
            let sim = &mut lab.core.sim;
            sim.send(Core::n3_peer(from), UPF, copy.clone(), &mut strangers);
            // It waits a second for the phone to move there.
            sim.run_until(sim.now().after(Duration::from_secs(1)), &mut strangers);
            assert_eq!(strangers.0, dropped, "{from}");
        }
    }
}

/// Counts those whom the AMF refuses.
#[derive(Default)]
struct Refused(usize);

impl Observer<AnyNode> for Refused {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Reported(Event::Amf(
            amf::Event::PhoneTurnedAway(_) | amf::Event::GnbRefused { .. },
        )) = event.kind
        {
            self.0 += 1;
        }
    }
}

#[test]
fn the_configured_limits_apply() {
    for (limit, expected) in [
        ("gnbs: 3", 1),
        ("new_phones: 2", 2),
        ("new_phones_at_gnb: 1", 2),
        ("gnbs: 4", 0),
    ] {
        let limits = format!("n2: {{limits: {{{limit}}}}}");
        let mut lab = Lab::with("imsi-999700000000001", &limits);
        lab.run(Duration::from_millis(100));
        lab.tell(Command::Register);
        lab.run(Duration::from_millis(500));
        assert!(lab.phone().is_registered());

        // Three more gNBs, three more phones at the first gNB and one at the second. None of the
        // phones ever answers.
        let mut refused = Refused::default();
        let sim = &mut lab.core.sim;
        let mut send = |peer, message: ngap::Message| {
            let message = Message::N2(message.encode().unwrap());
            sim.send(Core::n2_peer(peer), AMF, message, &mut refused);
        };
        for message in &lab.on_n2 {
            match message {
                ngap::Message::NgSetupRequest(setup) => {
                    for number in 1..=3 {
                        let mut setup = setup.clone();
                        setup.gnb.gnb = format!("00000{}/24", number + 1).parse().unwrap();
                        send(number, setup.into());
                    }
                }
                ngap::Message::InitialUeMessage(first) => {
                    for (number, peer) in [(900, 0), (901, 0), (902, 0), (903, 1)] {
                        let mut first = first.clone();
                        first.ran_ue_id = RanUeNgapId(number);
                        send(peer, first.into());
                    }
                }
                _ => {}
            }
        }
        sim.run_until(sim.now(), &mut refused);
        assert_eq!(refused.0, expected, "{limit}");
    }
}

/// TS 38.413 §8.2.1.2: a gNB has to say what it does if the core only prefers something.
#[test]
fn a_gnb_outside_is_told_how_to_protect_packets() {
    let weak = "slices: [1, 2], user_traffic: {integrity: preferred, ciphering: not_needed}";
    let only_integrity = Protected {
        integrity: true,
        ciphering: false,
    };
    for (more, expected) in [("slices: [1, 2]", None), (weak, Some(only_integrity))] {
        let configuration = CONFIGURATION.replace("slices: [1, 2]", more);
        let mut lab = Lab::configured("imsi-999700000000001", &configuration);
        lab.run(Duration::from_millis(100));
        lab.tell(Command::Register);
        lab.run(Duration::from_secs(1));
        lab.tell(open_session());
        lab.run(Duration::from_secs(1));
        assert_eq!(lab.sessions(), 1);
        let answer = lab.on_n2.iter().find_map(|message| match message {
            ngap::Message::PduSessionResourceSetupResponse(answer) => answer.set_up.clone(),
            _ => None,
        });
        let answer = ngap::SetupResponseTransfer::decode(&answer.unwrap()[0].transfer.0);
        assert_eq!(answer.unwrap().protected, expected);
    }
}
