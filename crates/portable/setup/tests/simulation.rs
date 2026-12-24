//! The real AMF and the real simulated gNB in one simulation.

use rusty_core_amf::{self as amf, Amf};
use rusty_core_codec::{
    ngap::{
        self, Cause, CauseMisc, InitialContextSetupRequest, KGnb, NasPdu, RrcEstablishmentCause,
        UeSecurityCapabilities,
    },
    sbi::{RequestId, Response, nausf},
};
use rusty_core_crypto::NasAlgorithm;
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_node::{EventKind, HideKeys, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{AnyNode, Event, Message, SetupError, Simulation, Timer};
use rusty_core_sim::Sim;

const ONE_GNB: &str = include_str!("../../../../scenarios/one-gnb.yaml");
const ONE_PHONE: &str = include_str!("../../../../scenarios/one-phone.yaml");
const PHONE: NodeId = NodeId::new(1000, 1);

/// What nodes reported, and everything as somebody would show and store it.
#[derive(Default)]
struct Log {
    reports: Vec<Event>,
    all: Vec<String>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.all.push(format!("{event:?}"));
        if let EventKind::Sent { message, .. }
        | EventKind::Input(Input::Message { message, .. })
        | EventKind::Lost(Input::Message { message, .. }) = event.kind
        {
            let message = message.without_keys();
            let stored = serde_json::to_string(&message);
            self.all.push(stored.expect("a message can be saved"));
        }
        if let EventKind::Reported(report) = event.kind {
            self.reports.push(report.clone());
        }
    }
}

fn simulation(yaml: &str) -> Simulation {
    let scenario = Scenario::parse(yaml).expect("a valid scenario");
    Simulation::new(&scenario).expect("a scenario that can run")
}

fn node(simulation: &Simulation, name: &str) -> NodeId {
    let mut names = simulation.names.iter();
    let found = names.find(|(_, other)| *other == name);
    *found.expect("a node with this name").0
}

fn run(sim: &mut Sim<AnyNode>) -> Log {
    let mut log = Log::default();
    while sim.step(&mut log) {}
    log
}

fn is_ready(sim: &Sim<AnyNode>, id: NodeId) -> bool {
    matches!(sim.node(id), Some(AnyNode::Gnb(gnb)) if gnb.is_ready())
}

/// The gNB IDs differ only in their size, so they must not become the same node.
fn two_gnbs() -> String {
    let second = "  gnb-2:\n    id: 0000001/25\n    tracking_area: \"000002\"\n\nphones:";
    ONE_GNB.replace("\nphones:", second)
}

#[test]
fn every_gnb_connects_to_the_amf() {
    let mut simulation = simulation(&two_gnbs());

    run(&mut simulation.sim);

    let amf = simulation.sim.node(node(&simulation, "amf"));
    let Some(AnyNode::Amf(amf)) = amf else {
        panic!("no AMF")
    };
    for (name, id) in [("gnb-1", "000001/24"), ("gnb-2", "0000001/25")] {
        let node = node(&simulation, name);
        assert!(is_ready(&simulation.sim, node), "{name}");
        assert_eq!(amf.gnb(node).map(|gnb| gnb.id), Some(id.parse().unwrap()));
    }
}

/// A scenario has one network, so the test changes the network of the AMF.
#[test]
fn a_gnb_of_another_network_is_refused_and_stays_down() {
    let original = simulation(ONE_GNB);
    let (amf_node, gnb_node) = (node(&original, "amf"), node(&original, "gnb-1"));
    let amf = Amf::new(amf::Config {
        name: "amf".try_into().unwrap(),
        guami: "001-01-010041".parse().unwrap(),
        slices: vec!["1".parse().unwrap()],
        ciphering: NasAlgorithm::Aes,
        ausf: node(&original, "ausf"),
        udm: node(&original, "udm"),
    });
    let mut sim = Sim::new(1);
    let gnb = original.sim.node(gnb_node).unwrap().clone();
    let amf = AnyNode::Amf(amf.unwrap());
    sim.insert(amf_node, amf, Time::ZERO).unwrap();
    sim.insert(gnb_node, gnb, Time::ZERO).unwrap();

    let reports = run(&mut sim).reports;

    assert!(!is_ready(&sim, gnb_node));
    let unknown = Cause::Misc(CauseMisc::UnknownPlmnOrSnpn);
    assert!(
        matches!(
            &reports[..],
            [
                Event::Amf(amf::Event::GnbRefused { cause, .. }),
                Event::Gnb(gnb::Event::SetupRefused { cause: Some(told), retry_after: None }),
            ] if *cause == unknown && *told == unknown
        ),
        "{reports:?}"
    );
}

/// This one is cut short. The registration of a phone is tested in registration.rs.
#[test]
fn a_phone_whose_first_message_is_broken_is_released() {
    let mut simulation = simulation(ONE_GNB);
    let gnb = node(&simulation, "gnb-1");
    run(&mut simulation.sim);

    let connect = Uplink::Connect {
        cause: RrcEstablishmentCause::MoSignalling,
        s_tmsi: None,
        nas: NasPdu(vec![0x7E, 0, 0x41]),
    };
    let sim = &mut simulation.sim;
    sim.send(PHONE, gnb, Message::Uplink(connect), &mut ());
    let reports = run(sim).reports;

    assert!(
        matches!(
            &reports[..],
            [
                Event::Gnb(gnb::Event::PhoneConnected { phone: PHONE, .. }),
                Event::Amf(amf::Event::PhoneConnected { .. }),
                Event::Amf(amf::Event::UnreadableNas { .. }),
                Event::Amf(amf::Event::NotRegistered { .. }),
                Event::Gnb(gnb::Event::PhoneReleased { phone: PHONE, .. }),
                Event::Amf(amf::Event::PhoneReleased(_)),
            ]
        ),
        "{reports:?}"
    );
}

#[test]
fn nodes_drop_what_is_not_for_them() {
    let mut simulation = simulation(ONE_GNB);
    run(&mut simulation.sim);
    let radio = Message::Downlink(Downlink::Release);
    let from_ausf = Message::Nausf(nausf::Message::ConfirmResponse(Response {
        id: RequestId(0),
        result: Err(nausf::Error::ContextNotFound),
    }));

    for (name, message) in [
        ("amf", &radio),
        ("ausf", &radio),
        ("udm", &from_ausf),
        ("gnb-1", &from_ausf),
    ] {
        let to = node(&simulation, name);
        let sim = &mut simulation.sim;
        sim.send(PHONE, to, message.clone(), &mut ());
        let reports = run(sim).reports;
        assert_eq!(reports, [Event::Misdirected { from: PHONE }], "{name}");
    }
}

#[test]
fn a_saved_run_continues_as_if_nothing_happened() {
    let save = |sim: &Sim<AnyNode>| serde_json::to_string(sim).expect("the state can be saved");
    let mut original = simulation(&two_gnbs()).sim;
    loop {
        let mut restored: Sim<AnyNode> = serde_json::from_str(&save(&original)).unwrap();
        let mut copy = original.clone();
        assert_eq!(run(&mut restored).all, run(&mut copy).all);
        assert_eq!(save(&restored), save(&copy));
        if !original.step(&mut ()) {
            break;
        }
    }
}

#[test]
fn refuses_what_it_would_have_to_leave_out() {
    let capture = ONE_GNB.replace("interfaces: []", "interfaces: [n2]");
    let keys = ONE_GNB.replace("interfaces: []", "interfaces: []\n  export_keys: true");
    for (yaml, section) in [
        (ONE_PHONE, "phones"),
        (&capture, "capture"),
        (&keys, "capture"),
    ] {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        assert_eq!(
            Simulation::new(&scenario).err(),
            Some(SetupError::NotSupported(section))
        );
    }
}

/// The AMF does not set up phones yet, so the test speaks for it.
#[test]
fn the_key_of_a_phone_stays_out_of_what_is_shown_or_stored() {
    let mut simulation = simulation(ONE_GNB);
    let (amf, gnb) = (node(&simulation, "amf"), node(&simulation, "gnb-1"));
    let sim = &mut simulation.sim;
    run(sim);
    let request = InitialContextSetupRequest {
        amf_ue_id: 1.try_into().unwrap(),
        ran_ue_id: 0.into(),
        guami: "999-70-010041".parse().unwrap(),
        allowed_slices: vec!["1".parse().unwrap()],
        security_capabilities: UeSecurityCapabilities {
            nr_encryption: 0,
            nr_integrity: 0,
            eutra_encryption: 0,
            eutra_integrity: 0,
        },
        key: KGnb::from_bytes([0xAB; 32]),
        nas: None,
    };
    let octets = ngap::Message::from(request).encode().unwrap();
    let mut log = Log::default();

    // One that arrives, and one that is lost.
    for to in [gnb, PHONE] {
        let message = Message::N2(octets.clone());
        sim.send(amf, to, message, &mut log);
        while sim.step(&mut log) {}
    }

    let count = |text: &str| log.all.iter().filter(|line| line.contains(text)).count();
    assert_eq!(count("171,171"), 0, "{:?}", log.all);
    assert_eq!(count("171, 171"), 0, "{:?}", log.all);
    let stored = serde_json::to_string(&Message::N2(octets).without_keys()).unwrap();
    assert_eq!(count(&stored), 4, "{:?}", log.all);
}

/// N2 can carry the key of a phone.
#[test]
fn debug_output_leaves_out_the_octets_of_n2() {
    let message = Message::N2(vec![0xAB; 3]);
    assert_eq!(format!("{message:?}"), "N2(3 octets)");
}
