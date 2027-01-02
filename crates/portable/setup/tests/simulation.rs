//! The real core, gNBs and phones in one simulation.

use std::net::Ipv4Addr;
use std::time::Duration;

use rusty_core_amf::{self as amf, Amf};
use rusty_core_codec::{
    nas::{self, AuthenticationRequest, GmmCause, KeySet, sm::SmCause},
    ngap::{
        self, Cause, CauseMisc, InitialContextSetupRequest, KGnb, NasPdu, RrcEstablishmentCause,
        UeSecurityCapabilities,
    },
    sbi::{
        Challenge, RequestId, Response,
        nausf::{self, Confirmation},
        nudm,
    },
    session::SessionType,
};
use rusty_core_crypto::{
    Milenage, NasAlgorithm,
    key::{KAmf, KNasEnc, KNasInt, KSeaf},
};
use rusty_core_data_network as data_network;
use rusty_core_gnb::{self as gnb, Downlink, Uplink};
use rusty_core_node::{EventKind, HideKeys, Input, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, Event, Expected, Message, SimKeys, Simulation, StepEvent, StepName, Timer,
    home_network_key, subscribers,
};
use rusty_core_sim::Sim;
use rusty_core_smf as smf;
use rusty_core_types::{
    PduSessionId, Suci,
    collections::{BTreeMap, BTreeSet},
};
use rusty_core_ue::{self as ue, Command};

const TWO_GROUPS: &str = include_str!("../../../../scenarios/two-groups.yaml");
const ONE_GNB: &str = include_str!("../../../../scenarios/one-gnb.yaml");
const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
/// How many nodes a scenario always has.
const CORE: usize = 7;
const PHONE: NodeId = NodeId::new(1000, 1);

/// What nodes reported apart from measurements, and everything as somebody would show and store it.
#[derive(Default)]
struct Log {
    reports: Vec<Event>,
    all: Vec<String>,
}

impl Log {
    fn append(&mut self, later: Self) {
        self.reports.extend(later.reports);
        self.all.extend(later.all);
    }
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.all.push(format!("{event:?}"));
        let stored = match event.kind {
            EventKind::Sent { message, .. }
            | EventKind::Input(Input::Message { message, .. })
            | EventKind::Lost(Input::Message { message, .. }) => {
                Some(serde_json::to_string(&message.without_keys()))
            }
            EventKind::TimerSet { timer, .. }
            | EventKind::Input(Input::Timer(timer))
            | EventKind::Lost(Input::Timer(timer)) => Some(serde_json::to_string(timer)),
            EventKind::Reported(report) => Some(serde_json::to_string(report)),
            EventKind::Input(Input::Start)
            | EventKind::Lost(Input::Start)
            | EventKind::TimerCancelled { .. }
            | EventKind::Fault { .. } => None,
        };
        if let Some(stored) = stored {
            self.all
                .push(stored.expect("messages, timers and reports can be saved"));
        }
        if let EventKind::Reported(report) = event.kind
            && !matches!(report, Event::Measured(_))
        {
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

/// Two seconds are enough for everything that a test starts. The SMF and the UPF check on
/// each other forever, so nothing waits for the end.
fn run(sim: &mut Sim<AnyNode, Between>) -> Log {
    let mut log = Log::default();
    sim.run_until(sim.now().after(Duration::from_secs(2)), &mut log);
    log
}

/// Whether something is still to happen before this time.
fn goes_on(sim: &Sim<AnyNode, Between>, end: Time) -> bool {
    sim.next_time().is_some_and(|next| next < end)
}

fn is_ready(sim: &Sim<AnyNode, Between>, id: NodeId) -> bool {
    matches!(sim.node(id), Some(AnyNode::Gnb(gnb)) if gnb.is_ready())
}

fn is_registered(sim: &Sim<AnyNode, Between>, id: NodeId) -> bool {
    matches!(sim.node(id), Some(AnyNode::Phone(phone)) if phone.is_registered())
}

fn amf(simulation: &Simulation) -> &Amf {
    match simulation.sim.node(node(simulation, "amf")) {
        Some(AnyNode::Amf(amf)) => amf,
        _ => panic!("no AMF"),
    }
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

    let amf = amf(&simulation);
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
        rest: rusty_core_amf::Rest::No,
        name: "amf".try_into().unwrap(),
        guami: "001-01-010041".parse().unwrap(),
        slices: vec!["1".parse().unwrap()],
        gnbs: None,
        limits: None,
        back_off: None,
        ask_gnbs: None,
        ciphering: NasAlgorithm::Aes,
        periodic_update: amf::PERIODIC_UPDATE,
        ausf: node(&original, "ausf"),
        udm: node(&original, "udm"),
        nssf: None,
        eir: None,
        nsacf: None,
        pcf: None,
        smfs: [].into(),
    });
    let mut sim = Sim::with_hook(1, Between::default());
    let gnb = original.sim.node(gnb_node).unwrap().clone();
    let amf = AnyNode::Amf(Box::new(amf.unwrap()));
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

/// The AMF never says when to try again, so the test speaks for it.
#[test]
fn a_gnb_that_was_told_to_wait_tries_again() {
    let original = simulation(ONE_GNB);
    let (amf, gnb) = (node(&original, "amf"), node(&original, "gnb-1"));
    let mut sim = Sim::with_hook(1, Between::default());
    let alone = original.sim.node(gnb).unwrap().clone();
    sim.insert(gnb, alone, Time::ZERO).unwrap();
    sim.run_until(Time::ZERO, &mut ());
    let refusal = ngap::NgSetupFailure {
        cause: Some(Cause::Misc(CauseMisc::Unspecified)),
        time_to_wait: Some(ngap::TimeToWait::Seconds1),
        diagnostics: None,
    };
    let refusal = ngap::Message::from(refusal).encode().unwrap();
    sim.send(amf, gnb, Message::N2(refusal), &mut ());
    sim.run_until(Time::from_nanos(999_999_999), &mut ());

    let mut requests = Requests::default();
    sim.run_until(Time::from_nanos(1_000_000_000), &mut requests);

    assert_eq!(requests.0, 1);
}

/// Counts the NG Setup Requests that gNBs send.
#[derive(Default)]
struct Requests(usize);

impl Observer<AnyNode> for Requests {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Sent { message, .. } = event.kind
            && let Message::N2(octets) = message.without_keys()
        {
            let message = ngap::Message::decode(&octets).expect("valid NGAP").message;
            self.0 += usize::from(matches!(message, ngap::Message::NgSetupRequest(_)));
        }
    }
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
        attempt: None,
        can_use_two: false,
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
    let mut simulation = simulation(ONE_REGISTRATION);
    run(&mut simulation.sim);
    let command = Message::Command(Command::Register);
    let radio = Message::Downlink(Downlink::Release);
    let from_ausf = Message::Nausf(Box::new(nausf::Message::ConfirmResponse(Response {
        overload: None,
        id: RequestId(0),
        result: Err(nausf::Error::ContextNotFound),
    })));

    let removal = Message::from(amf::Command::Deregister {
        supi: "imsi-999700000000001".parse().unwrap(),
        cause: GmmCause::ServicesNotAllowed,
    });

    let release = Message::from(smf::Command::ReleaseSession {
        supi: "imsi-999700000000001".parse().unwrap(),
        session: PduSessionId::new(1).unwrap(),
        cause: SmCause::RegularDeactivation,
    });

    for (name, message) in [
        ("amf", &radio),
        ("ausf", &radio),
        ("udm", &from_ausf),
        ("smf", &radio),
        ("upf", &radio),
        ("internet", &radio),
        ("gnb-1", &from_ausf),
        ("phone-1", &from_ausf),
        ("ausf", &removal),
        ("udm", &removal),
        ("smf", &removal),
        ("upf", &removal),
        ("internet", &removal),
        ("gnb-1", &removal),
        ("phone-1", &removal),
        ("amf", &release),
        ("ausf", &release),
        ("udm", &release),
        ("upf", &release),
        ("internet", &release),
        ("gnb-1", &release),
        ("phone-1", &release),
        ("amf", &command),
        ("ausf", &command),
        ("udm", &command),
        ("gnb-1", &command),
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
    let save =
        |sim: &Sim<AnyNode, Between>| serde_json::to_string(sim).expect("the state can be saved");
    for yaml in [&two_gnbs(), &pings()] {
        let mut original = simulation(yaml).sim;
        loop {
            let mut restored: Sim<AnyNode, Between> =
                serde_json::from_str(&save(&original)).unwrap();
            let mut copy = original.clone();
            assert_eq!(run(&mut restored).all, run(&mut copy).all);
            assert_eq!(save(&restored), save(&copy));
            if !goes_on(&original, Time::from_nanos(3_000_000_000)) {
                break;
            }
            original.step(&mut ());
        }
    }
}

/// The test speaks for the AMF, so that it knows the key.
#[test]
fn the_key_of_a_phone_stays_out_of_what_is_shown_or_stored() {
    let mut simulation = simulation(ONE_GNB);
    let (amf, gnb) = (node(&simulation, "amf"), node(&simulation, "gnb-1"));
    let sim = &mut simulation.sim;
    run(sim);
    let request = InitialContextSetupRequest {
        assistance: None,
        reports: None,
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
        slice_rates: None,
    };
    let octets = ngap::Message::from(request).encode().unwrap();
    let mut log = Log::default();

    // One that arrives, and one that is lost.
    for to in [gnb, PHONE] {
        let message = Message::N2(octets.clone());
        sim.send(amf, to, message, &mut log);
        log.append(run(sim));
    }

    let count = |text: &str| log.all.iter().filter(|line| line.contains(text)).count();
    assert_eq!(count("171,171"), 0, "{:?}", log.all);
    assert_eq!(count("171, 171"), 0, "{:?}", log.all);
    let stored = serde_json::to_string(&Message::N2(octets).without_keys()).unwrap();
    assert_eq!(count(&stored), 4, "{:?}", log.all);
}

/// What a [`Log`] has, and the keys that nodes really sent each other.
#[derive(Default)]
struct KeyLog {
    log: Log,
    /// With EAP-AKA', CK' and IK' instead.
    k_ausf: Vec<[u8; 32]>,
    k_seaf: Vec<[u8; 32]>,
    k_gnb: Vec<[u8; 32]>,
}

impl Observer<AnyNode> for KeyLog {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.log.event(event);
        let EventKind::Sent { message, .. } = event.kind else {
            return;
        };
        match message.with_keys() {
            Message::Nudm(message) => {
                if let nudm::Message::GenerateAuthDataResponse(Response {
                    result: Ok(data), ..
                }) = &**message
                {
                    self.k_ausf.push(match &data.vector {
                        nudm::Vector::FiveGAka(vector) => *vector.k_ausf.as_bytes(),
                        nudm::Vector::EapAkaPrime(vector) => {
                            let keys = [*vector.ck_prime.as_bytes(), *vector.ik_prime.as_bytes()];
                            keys.concat().try_into().expect("twice 16 octets")
                        }
                    });
                }
            }
            Message::Nausf(message) => {
                if let nausf::Message::ConfirmResponse(Response {
                    result: Ok(Confirmation::Success { k_seaf, .. }),
                    ..
                })
                | nausf::Message::ContinueEapResponse(Response {
                    result: Ok(nausf::EapStep::Success { k_seaf, .. }),
                    ..
                }) = &**message
                {
                    self.k_seaf.push(*k_seaf.as_bytes());
                }
            }
            Message::N2(octets) => {
                if let ngap::Message::InitialContextSetupRequest(request) =
                    ngap::Message::decode(octets).expect("valid NGAP").message
                {
                    self.k_gnb.push(*request.key.as_bytes());
                }
            }
            _ => {}
        }
    }
}

/// Whether a line has these octets, in hexadecimal or as a list of numbers.
fn contains(line: &str, key: &[u8]) -> bool {
    let hexadecimal: Vec<_> = key.iter().map(|octet| format!("{octet:02x}")).collect();
    let hexadecimal = hexadecimal.concat();
    let list = format!("{key:?}");
    let list = list.trim_matches(['[', ']']);
    let line = line.to_lowercase();
    [&hexadecimal, list, &list.replace(' ', "")]
        .iter()
        .any(|text| line.contains(text))
}

/// `OPc`, and the keys of TS 33.501 §6.2 that nodes keep or send each other. Snapshots
/// have to contain them. That shows that these are the keys of this run and that the
/// search finds a key.
#[test]
fn no_key_is_shown_or_stored() {
    keys_stay_hidden(&pings(), &["K_AUSF"]);
    let eap = pings().replace(
        "gnb: gnb-1",
        "gnb: gnb-1\n    authentication: eap_aka_prime",
    );
    keys_stay_hidden(&eap, &["CK'", "IK'"]);
}

/// `names` are those of the keys that the UDM gives the AUSF.
fn keys_stay_hidden(yaml: &str, names: &[&str]) {
    let scenario = Scenario::parse(ONE_REGISTRATION).expect("a valid scenario");
    let mut sim = simulation(yaml).sim;
    let mut log = KeyLog::default();
    let mut snapshots = Vec::new();
    while goes_on(&sim, Time::from_nanos(2_000_000_000)) {
        sim.step(&mut log);
        snapshots.push(serde_json::to_string(&sim).expect("the state can be saved"));
    }

    let only = |keys: &[[u8; 32]]| {
        let [key] = keys[..] else {
            panic!("sent {} times", keys.len())
        };
        key
    };
    let (k_ausf, k_seaf, k_gnb) = (only(&log.k_ausf), only(&log.k_seaf), only(&log.k_gnb));
    let supi = scenario.phones["phone-1"].supi;
    let SimKeys { k, opc } = SimKeys::derive(scenario.seed, supi);
    let k_amf = KAmf::derive(&KSeaf::from_bytes(k_seaf), &supi.without_prefix(), &[0, 0]);
    let k_amf = k_amf.expect("short inputs");
    let k_nas_int = KNasInt::derive(&k_amf, NasAlgorithm::Aes);
    let k_nas_enc = KNasEnc::derive(&k_amf, NasAlgorithm::Aes);
    let (_, home_network_key) = home_network_key(&scenario).expect("phones conceal themselves");

    let from_the_udm = names.iter().copied();
    let from_the_udm = from_the_udm.zip(k_ausf.chunks(k_ausf.len() / names.len()));
    let others = [
        ("K", &k.as_bytes()[..]),
        ("OPc", opc.as_bytes()),
        ("K_SEAF", &k_seaf),
        ("K_AMF", k_amf.as_bytes()),
        ("K_NASint", k_nas_int.as_bytes()),
        ("K_NASenc", k_nas_enc.as_bytes()),
        ("K_gNB", &k_gnb),
        (
            "the key of the home network",
            home_network_key.private_key.as_bytes(),
        ),
    ];
    for (name, key) in from_the_udm.chain(others) {
        let in_snapshot = snapshots.iter().any(|snapshot| contains(snapshot, key));
        assert!(in_snapshot, "no snapshot has {name}");
        let leak = log.log.all.iter().find(|line| contains(line, key));
        assert_eq!(leak, None, "{name}");
    }
}

/// N2 can carry the key of a phone.
#[test]
fn debug_output_leaves_out_the_octets_of_n2() {
    let message = Message::N2(vec![0xAB; 3]);
    assert_eq!(format!("{message:?}"), "N2(3 octets)");
}

#[test]
fn a_phone_registers_when_the_timeline_says_so() {
    let unprotected = ONE_REGISTRATION.replace("security:\n", "security:\n    ciphering: nea0\n");
    for (yaml, ciphering) in [
        (ONE_REGISTRATION, NasAlgorithm::Aes),
        (&unprotected, NasAlgorithm::Null),
    ] {
        let mut simulation = simulation(yaml);
        let phone = node(&simulation, "phone-1");
        let sim = &mut simulation.sim;

        let mut log = Log::default();
        sim.run_until(Time::from_nanos(999_999_999), &mut log);
        assert!(
            !log.reports
                .iter()
                .any(|event| matches!(event, Event::Phone(_)))
        );
        let reports = run(sim).reports;

        assert!(is_registered(sim, phone));
        let secured = Event::Phone(ue::Event::Secured { ciphering });
        assert!(reports.contains(&secured), "{reports:?}");
        let supi = "imsi-999700000000001".parse().unwrap();
        let registration = amf(&simulation).registration(supi);
        let guti = Some(registration.expect("the core knows the phone").guti);
        let registered = Event::Phone(ue::Event::Registered { guti });
        assert!(reports.contains(&registered), "{reports:?}");
        assert_eq!(simulation.expected().registered, [phone].into());
    }
}

/// `ONE_REGISTRATION` with these steps after the registration.
fn with_steps(steps: &[&str]) -> String {
    // They are in this order if they are at the same time.
    let steps = (100..).zip(steps);
    let steps: Vec<_> = steps
        .map(|(number, step)| format!("  s{number}: {{who: phone-1, {step}}}\n"))
        .collect();
    ONE_REGISTRATION.replace("\ncapture:", &format!("{}\ncapture:", steps.concat()))
}

/// The commands that phones get.
#[derive(Default)]
struct Commands(Vec<(u64, Command)>);

impl Observer<AnyNode> for Commands {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Input(Input::Message { message, .. }) = event.kind
            && let Message::Command(command) = message.with_keys()
        {
            self.0.push((event.time.as_nanos(), command.clone()));
        }
    }
}

#[test]
fn a_phone_asks_for_data_sessions_when_the_timeline_says_so() {
    let id = |number| PduSessionId::new(number).unwrap();
    let open = |session, session_type, dnn: Option<&str>| Command::OpenSession {
        session: id(session),
        session_type,
        dnn: dnn.map(|dnn| dnn.parse().unwrap()),
    };
    let mut simulation = simulation(&with_steps(&[
        "at: 1100ms, do: open_session",
        "at: 1200ms, do: open_session, session: 2, session_type: ipv6, dnn: ims",
        "at: 1300ms, do: open_session, session: 3, session_type: ipv4v6",
        "at: 1400ms, do: open_session, session: 4, session_type: ethernet",
        "at: 1500ms, do: open_session, session: 5, session_type: unstructured",
        "at: 1600ms, do: close_session, session: 2",
    ]));
    let phone = node(&simulation, "phone-1");

    let mut commands = Commands::default();
    let end = Time::from_nanos(2_000_000_000);
    simulation.sim.run_until(end, &mut commands);

    let expected = [1, 3, 4, 5].map(|session| (phone, id(session)));
    assert_eq!(simulation.expected().sessions, expected.into());
    let expected = [
        (1000, Command::Register),
        (1100, open(1, SessionType::Ipv4, None)),
        (1200, open(2, SessionType::Ipv6, Some("ims"))),
        (1300, open(3, SessionType::Ipv4v6, None)),
        (1400, open(4, SessionType::Ethernet, None)),
        (1500, open(5, SessionType::Unstructured, None)),
        (1600, Command::CloseSession(id(2))),
    ];
    let expected = expected.map(|(millis, command)| (millis * 1_000_000, command));
    assert_eq!(commands.0, expected);
}

/// What should come out of this scenario after two seconds.
fn expected(yaml: &str) -> Expected {
    let mut simulation = simulation(yaml);
    run(&mut simulation.sim);
    simulation.expected().clone()
}

#[test]
fn knows_which_data_sessions_should_be_open_at_the_end() {
    let open = "at: 1500ms, do: open_session";
    for step in ["register", "deregister", "switch_off", "network_deregister"] {
        let ended = expected(&with_steps(&[open, &format!("at: 1600ms, do: {step}")]));
        assert_eq!(ended.sessions, [].into(), "{step}");
        assert_eq!(ended.registered.len(), usize::from(step == "register"));
    }
    // The phone may not have noticed yet, which `validate` accepts.
    let late = with_steps(&[
        "at: 1500ms, do: network_deregister",
        "at: 1500ms, do: open_session",
    ]);
    assert_eq!(expected(&late).sessions, [].into());
    // The other phones keep theirs, whether they come before or after it.
    let phones = "phones:
  phone-0: {supi: imsi-999700000000000, gnb: gnb-1}
  phone-2: {supi: imsi-999700000000002, gnb: gnb-1}";
    let steps = "timeline:
  o1: {at: 100ms, who: phone-0, do: register}
  o2: {at: 100ms, who: phone-2, do: register}
  o3: {at: 200ms, who: phone-0, do: open_session, session: 15}
  o4: {at: 200ms, who: phone-2, do: open_session}";
    let several = with_steps(&[
        open,
        "at: 1500ms, do: open_session, session: 15",
        "at: 1600ms, do: register",
    ]);
    let mut several = simulation(
        &several
            .replace("phones:", phones)
            .replace("timeline:", steps),
    );
    run(&mut several.sim);
    let open = [("phone-0", 15), ("phone-2", 1)]
        .map(|(phone, session)| (node(&several, phone), PduSessionId::new(session).unwrap()));
    assert_eq!(several.expected().sessions, open.into());
    let yaml = with_steps(&["at: 1500ms, do: open_session"]);
    let refused = yaml.replace("gnb: gnb-1", "gnb: gnb-1\n    subscription: wrong_key");
    assert_eq!(expected(&refused).sessions, [].into());
}

/// Every order of up to `length` of these steps.
fn orders<'a>(steps: &[&'a str], length: usize) -> Vec<Vec<&'a str>> {
    let mut orders = vec![vec![]];
    let mut start = 0;
    for _ in 0..length {
        let longest = orders[start..].to_vec();
        start = orders.len();
        for order in longest {
            orders.extend(steps.iter().map(|step| [&order[..], &[*step]].concat()));
        }
    }
    orders
}

/// What a registered phone does before several steps at the same moment.
#[derive(Clone, Copy, Debug)]
struct Before {
    opens_session: bool,
    sleeps: bool,
}

const BEFORE: [Before; 4] = [
    Before {
        opens_session: false,
        sleeps: false,
    },
    Before {
        opens_session: true,
        sleeps: false,
    },
    Before {
        opens_session: false,
        sleeps: true,
    },
    Before {
        opens_session: true,
        sleeps: true,
    },
];

/// The run right after these steps. `None` if `validate` refuses them, for example to close what nobody
/// opened.
fn after_steps_at_once(before: Before, order: &[&str]) -> Option<Simulation> {
    let at = if before.sleeps { 5000 } else { 1600 };
    let open = before
        .opens_session
        .then_some("at: 1500ms, do: open_session");
    let steps = order.iter().map(|step| format!("at: {at}ms, do: {step}"));
    let steps: Vec<_> = open.map(str::to_owned).into_iter().chain(steps).collect();
    let mut yaml = with_steps(&Vec::from_iter(steps.iter().map(String::as_str)));
    if before.sleeps {
        let gnb = "tracking_area: \"000001\"\n";
        assert!(yaml.contains(gnb));
        yaml = yaml.replace(gnb, &format!("{gnb}    inactivity_timer: 1s\n"));
        yaml = yaml.replace("stop:\n  at: 2s", "stop:\n  at: 17s");
    }
    Scenario::parse(&yaml).ok()?;
    let mut simulation = simulation(&yaml);
    // A phone that slept has the time to ask again for a session that it should not have.
    let after = if before.sleeps { 11_000 } else { 400 };
    let end = Time::from_nanos((at + after) * 1_000_000);
    simulation.sim.run_until(end, &mut ());
    Some(simulation)
}

/// Every order of up to four steps of a registered phone, with and without a session
/// before them, awake and asleep. The run decides what is right.
#[test]
fn knows_what_steps_at_the_same_time_do_to_a_data_session() {
    const STEPS: [&str; 5] = [
        "register",
        "open_session",
        "close_session",
        "network_close_session",
        "ping",
    ];
    let orders = orders(&STEPS, 4);
    let mut outcomes = [0; 2];
    for before in BEFORE {
        for order in &orders {
            let Some(simulation) = after_steps_at_once(before, order) else {
                continue;
            };
            let id = node(&simulation, "phone-1");
            let Some(AnyNode::Phone(phone)) = simulation.sim.node(id) else {
                panic!("no phone");
            };
            // A phone that sleeps does not hear that the network released a session.
            let in_core = simulation.sessions_in_core();
            let open: BTreeSet<_> = phone
                .data_sessions()
                .filter(|(number, _)| in_core.contains(&(phone.supi(), *number)))
                .map(|(number, _)| (id, number))
                .collect();
            let expected = &simulation.expected().sessions;
            assert_eq!(*expected, open, "{before:?} {order:?}");
            assert_eq!(simulation.outcome().1, [""; 0], "{before:?} {order:?}");
            assert!(phone.is_registered(), "{before:?} {order:?}");
            outcomes[open.len()] += 1;
        }
    }
    assert!(outcomes.iter().all(|count| *count > 10), "{outcomes:?}");
}

/// The phone still takes the session for open, so it does not ask for it.
#[test]
fn a_run_fails_if_only_the_phone_still_has_the_session_that_it_should_open() {
    let yaml = with_steps(&[
        "at: 1500ms, do: open_session",
        "at: 5s, do: network_close_session",
        "at: 6s, do: open_session",
    ]);
    let gnb = "tracking_area: \"000001\"\n";
    let yaml = yaml.replace(gnb, &format!("{gnb}    inactivity_timer: 1s\n"));
    let mut simulation = simulation(&yaml.replace("stop:\n  at: 2s", "stop:\n  at: 7s"));
    simulation
        .sim
        .run_until(Time::from_nanos(7_000_000_000), &mut ());
    let failed = "the core does not have data session 1 of phone-1 any more";
    assert_eq!(simulation.outcome().1, [failed]);
}

/// The session should end and does not exist, because the core refused it. The phone asks at once, and again
/// after that fails too.
#[test]
fn asks_again_for_a_session_that_it_lacks_when_it_should_close_and_open_it() {
    for close in ["close_session", "network_close_session"] {
        let yaml = with_steps(&[
            "at: 1500ms, for: 60s, who: {interface: n4}, do: drop",
            "at: 2s, do: open_session",
            &format!("at: 40s, do: {close}"),
            "at: 40s, do: open_session",
        ]);
        let yaml = yaml.replace("who: phone-1, at: 1500ms, for", "at: 1500ms, for");
        let mut simulation = simulation(&yaml.replace("stop:\n  at: 2s", "stop:\n  at: 300s"));
        simulation
            .sim
            .run_until(Time::from_nanos(300_000_000_000), &mut ());
        assert_eq!(simulation.sessions_in_core().len(), 1, "{close}");
    }
}

/// Such a phone registers a moment later than it is told to. The run decides what is right.
#[test]
fn knows_what_a_phone_that_misbehaved_at_the_same_time_does_with_a_data_session() {
    const STEPS: [&str; 5] = [
        "register",
        "open_session",
        "close_session",
        "network_close_session",
        "network_deregister",
    ];
    let mut outcomes = [0; 2];
    for how in ["replay", "flood", "malformed", "wrong_keys", "take_over"] {
        for order in orders(&STEPS, 3) {
            let first = ["at: 1500ms, do: open_session".to_owned()].into_iter();
            let steps = [how, "register"].into_iter().chain(order);
            let steps = first.chain(steps.map(|step| format!("at: 1600ms, do: {step}")));
            let steps: Vec<_> = steps.collect();
            let yaml = with_steps(&Vec::from_iter(steps.iter().map(String::as_str)));
            // `validate` refuses to close what nobody opened.
            if Scenario::parse(&yaml).is_err() {
                continue;
            }
            let mut simulation = simulation(&yaml);
            let id = node(&simulation, "phone-1");
            let end = Time::from_nanos(2_000_000_000);
            simulation.sim.run_until(end, &mut ());
            let Some(AnyNode::Phone(phone)) = simulation.sim.node(id) else {
                panic!("no phone");
            };
            let open: BTreeSet<_> = phone
                .data_sessions()
                .map(|(number, _)| (id, number))
                .collect();
            assert_eq!(simulation.expected().sessions, open, "{steps:?}");
            assert!(phone.is_registered(), "{steps:?}");
            outcomes[open.len()] += 1;
        }
    }
    assert!(outcomes.iter().all(|count| *count > 10), "{outcomes:?}");
}

/// `ONE_REGISTRATION` with a data session and two pings.
fn pings() -> String {
    with_steps(&[
        "at: 1100ms, do: open_session",
        "at: 1200ms, do: ping",
        "at: 1300ms, do: ping",
    ])
}

#[test]
fn a_ping_goes_through_the_core_and_back() {
    let mut simulation = simulation(&pings());
    let phone = node(&simulation, "phone-1");

    let mut log = Log::default();
    let sim = &mut simulation.sim;
    sim.run_until(Time::from_nanos(1_100_000_000), &mut ());
    sim.run_until(Time::from_nanos(1_200_000_000), &mut log);

    let from = Ipv4Addr::new(10, 0, 0, 1);
    let step = StepName {
        step: "s101".to_owned(),
        fault: false,
    };
    let answered = [
        Event::Step(StepEvent::Began {
            step,
            members: Some(1),
            follows: None,
            event: None,
            wait_ns: None,
            for_ns: None,
        }),
        Event::DataNetwork(data_network::Event::PingAnswered { from }),
        Event::Phone(ue::Event::PingAnswered {
            session: PduSessionId::new(1).unwrap(),
            by: Ipv4Addr::new(198, 51, 100, 1),
            after: Duration::ZERO,
        }),
    ];
    assert_eq!(log.reports, answered);
    run(sim);
    let expected = &simulation.expected().answered_pings;
    assert_eq!(*expected, [(phone, 2)].into());
    let Some(AnyNode::Phone(phone)) = simulation.sim.node(phone) else {
        panic!("no phone");
    };
    assert_eq!(phone.answered_pings(), 2);
}

/// It has one before and after, so nothing else is in the way.
#[test]
fn a_phone_without_a_data_session_gets_no_answer() {
    let session = PduSessionId::new(1).unwrap();
    let mut simulation = simulation(&with_steps(&[
        "at: 1100ms, do: ping",
        "at: 1200ms, do: open_session",
        "at: 1300ms, do: ping",
        "at: 1400ms, do: ping, session: 2",
        "at: 1500ms, do: close_session",
        "at: 1600ms, do: ping",
    ]));
    let phone = node(&simulation, "phone-1");

    let reports = run(&mut simulation.sim).reports;
    let expected = &simulation.expected().answered_pings;
    assert_eq!(*expected, [(phone, 1)].into());

    let count = |wanted: fn(&ue::Event) -> bool| {
        let events = reports.iter();
        let mut events =
            events.filter(|event| matches!(event, Event::Phone(event) if wanted(event)));
        (events.next().cloned(), events.count())
    };
    let answered = count(|event| matches!(event, ue::Event::PingAnswered { .. }));
    assert_eq!(answered.1, 0, "only one");
    assert!(answered.0.is_some());
    let not_sent = count(|event| matches!(event, ue::Event::PingNotSent { .. }));
    let reason = ue::SendFailure::NotOpen;
    let first = Event::Phone(ue::Event::PingNotSent { session, reason });
    assert_eq!(not_sent, (Some(first), 2));
}

/// Every order of a ping and up to two other steps of a registered phone, with and without a
/// session before them, awake and asleep. The run decides what is right.
#[test]
fn knows_what_steps_at_the_same_time_do_to_a_ping() {
    const STEPS: [&str; 8] = [
        "ping",
        "register",
        "open_session",
        "close_session",
        "network_close_session",
        "deregister",
        "switch_off",
        "network_deregister",
    ];
    let mut orders = orders(&STEPS, 3);
    orders.retain(|order| order.contains(&"ping"));
    let mut outcomes = [0; 4];
    for before in BEFORE {
        for order in &orders {
            let Some(simulation) = after_steps_at_once(before, order) else {
                continue;
            };
            let id = node(&simulation, "phone-1");
            let Some(AnyNode::Phone(phone)) = simulation.sim.node(id) else {
                panic!("no phone");
            };
            let answers = phone.answered_pings();
            let expected = simulation.expected().answered_pings.get(&id).copied();
            assert_eq!(expected.unwrap_or(0), answers, "{before:?} {order:?}");
            assert_eq!(
                simulation.expected().uncounted_pings,
                [].into(),
                "{before:?} {order:?}"
            );
            outcomes[usize::try_from(answers).unwrap()] += 1;
        }
    }
    assert!(outcomes.iter().all(|count| *count > 0), "{outcomes:?}");
}

#[test]
fn expects_answers_only_for_phones_that_the_core_accepts() {
    let refused = pings().replace("gnb: gnb-1", "gnb: gnb-1\n    subscription: wrong_key");
    assert_eq!(expected(&refused).answered_pings, [].into());
}

#[test]
fn every_node_on_n3_and_n4_has_an_address() {
    let slices: Vec<_> = (1..=16).map(|slice| format!("\"{slice}\"")).collect();
    let yaml = two_gnbs().replace("[\"1\"]", &format!("[{}]", slices.join(", ")));
    let simulation = simulation(&yaml);
    let address = |name| simulation.addresses[&node(&simulation, name)];
    let addresses = ["smf", "upf", "gnb-1", "gnb-2"].map(address);
    let expected = [
        [172, 16, 0, 1],
        [172, 16, 0, 2],
        [10, 128, 0, 1],
        [10, 128, 0, 2],
    ];
    assert_eq!(addresses, expected.map(Ipv4Addr::from));
}

/// The radio fails, and neither the gNB nor the core notices before the phone connects
/// again.
#[test]
fn a_phone_that_comes_back_uses_the_keys_that_it_has() {
    let mut simulation = simulation(ONE_REGISTRATION);
    let (gnb, phone) = (node(&simulation, "gnb-1"), node(&simulation, "phone-1"));
    let supi = "imsi-999700000000001".parse().unwrap();
    run(&mut simulation.sim);
    for _ in 0..3 {
        let before = amf(&simulation).registration(supi).unwrap().guti;
        let sim = &mut simulation.sim;
        for (from, message) in [
            (gnb, Message::Downlink(Downlink::Release)),
            (PHONE, Message::Command(Command::Register)),
        ] {
            sim.send(from, phone, message, &mut ());
        }

        let reports = run(sim).reports;

        let has = |wanted: fn(&Event) -> bool| reports.iter().any(wanted);
        assert!(has(|event| matches!(
            event,
            Event::Amf(amf::Event::Recognized(_))
        )));
        assert!(!has(|event| matches!(event, Event::Ausf(_))), "{reports:?}");
        assert!(is_registered(sim, phone));
        let after = amf(&simulation).registration(supi).unwrap().guti;
        assert_ne!(after, before);
        let guti = Some(after);
        let registered = Event::Phone(ue::Event::Registered { guti });
        assert!(reports.contains(&registered), "{reports:?}");
        assert_eq!(amf(&simulation).connected_phones(), 1);
    }
}

#[test]
fn a_phone_that_the_core_refuses_learns_why() {
    for (subscription, failure) in [
        ("wrong_key", ue::Failure::AuthenticationRejected),
        ("unknown", ue::Failure::Rejected(GmmCause::IllegalUe)),
    ] {
        for method in ["5g_aka", "eap_aka_prime"] {
            let line = format!(
                "gnb: gnb-1\n    subscription: {subscription}\n    authentication: {method}"
            );
            let mut simulation = simulation(&ONE_REGISTRATION.replace("gnb: gnb-1", &line));
            let phone = node(&simulation, "phone-1");

            let reports = run(&mut simulation.sim).reports;
            assert_eq!(simulation.expected().registered, [].into());

            assert!(!is_registered(&simulation.sim, phone));
            assert_eq!(amf(&simulation).connected_phones(), 0);
            let failed = Event::Phone(ue::Event::RegistrationFailed(failure));
            assert!(reports.contains(&failed), "{reports:?}");
        }
    }
}

/// Each phone gets a challenge from what the core knows about it.
#[test]
fn a_phone_believes_the_core_only_if_both_have_the_same_key() {
    let wrong = ONE_REGISTRATION.replace("gnb: gnb-1", "gnb: gnb-1\n    subscription: wrong_key");
    let refused = ue::Event::ChallengeRefused(GmmCause::MacFailure);
    for (yaml, expected_event) in [
        (ONE_REGISTRATION, ue::Event::NetworkAuthenticated),
        (&wrong, refused),
    ] {
        let scenario = Scenario::parse(yaml).expect("a valid scenario");
        let simulation = Simulation::new(&scenario).expect("a scenario that can run");
        let (gnb, phone) = (node(&simulation, "gnb-1"), node(&simulation, "phone-1"));
        let is_valid = expected_event == ue::Event::NetworkAuthenticated;
        let expected = self::expected(yaml);
        assert_eq!(expected.registered.contains(&phone), is_valid);

        // The phone alone, so that the test can speak for the network.
        let mut sim = Sim::with_hook(1, Between::default());
        let alone = simulation.sim.node(phone).unwrap().clone();
        sim.insert(phone, alone, Time::ZERO).unwrap();
        sim.send(PHONE, phone, Message::Command(Command::Register), &mut ());
        sim.run_until(Time::ZERO, &mut ());
        let known = subscribers(&scenario).unwrap().into_values().next();
        let challenge = challenge(&known.unwrap().authentication);
        let challenge = Downlink::Nas(NasPdu(challenge.encode().unwrap()));
        sim.send(gnb, phone, Message::Downlink(challenge), &mut ());
        let mut log = Log::default();
        sim.run_until(Time::ZERO, &mut log);

        assert_eq!(log.reports, [Event::Phone(expected_event)]);
    }
}

/// The N2 messages of a run.
#[derive(Default)]
struct N2(Vec<Vec<u8>>);

impl Observer<AnyNode> for N2 {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Sent { message, .. } = event.kind
            && let Message::N2(octets) = message.without_keys()
        {
            self.0.push(octets);
        }
    }
}

#[test]
fn a_phone_hides_its_identity_if_the_scenario_wants_that() {
    // The end of 0000000001, two digits in each octet.
    let msin = [0, 0, 0, 0, 0x10];
    for (concealment, scheme) in [("none", 0), ("profile_a", 1), ("profile_b", 2)] {
        let word = format!("concealment: {concealment}");
        let yaml = ONE_REGISTRATION.replace("concealment: profile_a", &word);
        assert!(yaml.contains(&word));
        let [first, again, other] =
            [&yaml, &yaml, &yaml.replace("seed: 1", "seed: 2")].map(|yaml| {
                let mut simulation = simulation(yaml);
                let phone = node(&simulation, "phone-1");
                let mut n2 = N2::default();
                let end = Time::from_nanos(2_000_000_000);
                simulation.sim.run_until(end, &mut n2);
                assert!(is_registered(&simulation.sim, phone), "{concealment}");
                n2.0
            });

        assert_eq!(first, again);
        let sucis = [&first, &other].map(|n2| {
            let mut found = n2.iter().filter_map(|octets| suci(octets));
            found.next().expect("the phone sends a SUCI")
        });
        for suci in &sucis {
            let text = format!("suci-0-999-70-0-{scheme}-");
            assert!(suci.to_string().starts_with(&text), "{suci}");
        }
        let is_open = concealment == "none";
        assert_eq!(sucis[0] == sucis[1], is_open);
        let has_msin = |octets: &Vec<u8>| octets.windows(msin.len()).any(|part| part == msin);
        assert_eq!(first.iter().any(has_msin), is_open, "{concealment}");
    }
}

/// The SUCI in the first message of a phone.
fn suci(n2: &[u8]) -> Option<Suci> {
    let message = ngap::Message::decode(n2).expect("valid NGAP").message;
    let ngap::Message::InitialUeMessage(message) = message else {
        return None;
    };
    match nas::Message::decode(&message.nas.0) {
        Ok(nas::Message::RegistrationRequest(request)) => match request.identity {
            nas::MobileIdentity::Suci(suci) => Some(suci),
            _ => None,
        },
        _ => None,
    }
}

fn challenge(known: &rusty_core_udm::Authentication) -> nas::Message {
    let milenage = Milenage::new(&known.k, &known.opc);
    let (rand, sqn, amf) = ([3; 16], [0, 0, 0, 0, 0, 0x21], [0x80, 0]);
    let hidden = milenage.f5(&rand).mask(sqn);
    let code = milenage.f1(&rand, sqn, amf);
    let autn = [&hidden[..], &amf, code.as_bytes()].concat();
    let request = AuthenticationRequest {
        key_set: KeySet::native(0).expect("a valid number"),
        abba: vec![0, 0],
        challenge: nas::AuthenticationChallenge::FiveGAka(Challenge {
            rand,
            autn: autn.try_into().expect("16 octets"),
        }),
    };
    request.into()
}

/// These numbers do not fit in 32 bits and differ in what a careless conversion
/// drops: the highest digits, the lowest one and a zero in front.
#[test]
fn every_phone_is_a_node_of_its_own() {
    let phones = |supis: &[&str], plmn: &str| {
        let mut text = String::new();
        for (number, supi) in supis.iter().enumerate() {
            let phone = format!("  phone-{number}:\n    supi: imsi-{supi}\n    gnb: gnb-1\n");
            text.push_str(&phone);
        }
        let start = ONE_REGISTRATION.find("  phone-1:").unwrap();
        let yaml = format!(
            "{}{text}timeline: {{}}\n{}",
            &ONE_REGISTRATION[..start],
            &ONE_REGISTRATION[ONE_REGISTRATION.find("capture:").unwrap()..]
        );
        simulation(&yaml.replace("999-70", plmn))
    };
    let many = phones(
        &[
            "999709999999999",
            "999700000000000",
            "999700000000001",
            "99970000000001",
        ],
        "999-70",
    );
    assert_eq!(many.names.len(), CORE + 4);
    let zeros = phones(&["001010000000001", "00101000000001"], "001-01");
    assert_eq!(zeros.names.len(), CORE + 2);
}

/// The commands that phones get, by phone.
#[derive(Default)]
struct CommandsByPhone(BTreeMap<NodeId, Vec<(u64, Command)>>);

impl Observer<AnyNode> for CommandsByPhone {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        if let EventKind::Input(Input::Message { message, .. }) = event.kind
            && let Message::Command(command) = message.with_keys()
        {
            let commands = self.0.entry(event.node).or_default();
            commands.push((event.time.as_nanos(), command.clone()));
        }
    }
}

#[test]
fn the_phones_of_groups_register_and_open_sessions() {
    let mut original = simulation(TWO_GROUPS);
    let end = Time::from_nanos(10_000_000_000);
    let mut commands = CommandsByPhone::default();

    original.sim.run_until(end, &mut commands);
    let expected = original.expected();
    assert_eq!(expected.registered.len(), 50);
    assert_eq!(expected.sessions.len(), 50);

    let phones = original.sim.nodes().filter_map(|(id, node)| match node {
        AnyNode::Phone(phone) => Some((id, phone)),
        _ => None,
    });
    let mut open = BTreeSet::new();
    for (id, phone) in phones {
        assert!(phone.is_registered());
        open.extend(phone.data_sessions().map(|(session, _)| (id, session)));
    }
    assert_eq!(open, expected.sessions);

    // Phones of one group get the same commands, whatever the other one does.
    let mut changed = simulation(&TWO_GROUPS.replace("count: 30", "count: 5"));
    let mut others = CommandsByPhone::default();
    changed.sim.run_until(end, &mut others);
    assert_eq!(others.0.len(), 25);
    for (phone, expected) in &others.0 {
        assert_eq!(commands.0.get(phone), Some(expected));
    }
}

/// `validate` refuses a time of zero, which would be too early.
#[test]
fn a_group_can_open_its_sessions_right_after_it_registers() {
    let yaml = TWO_GROUPS
        .replace("open_session_after: 500ms", "open_session_after: 1ns")
        .replace("open_session_after: 1s", "open_session_after: 1ns");
    assert_eq!(yaml.matches("after: 1ns").count(), 2);
    let mut simulation = simulation(&yaml);
    let end = Time::from_nanos(10_000_000_000);
    simulation.sim.run_until(end, &mut ());

    let phones = simulation.sim.nodes().filter_map(|(id, node)| match node {
        AnyNode::Phone(phone) => Some((id, phone)),
        _ => None,
    });
    let open: BTreeSet<_> = phones
        .flat_map(|(id, phone)| phone.data_sessions().map(move |(session, _)| (id, session)))
        .collect();
    assert_eq!(open.len(), 50);
    assert_eq!(open, simulation.expected().sessions);
}

/// Otherwise the gNB would turn the phone away. What is wrong with a link is so before that.
#[test]
fn steps_at_the_start_find_a_network_that_works() {
    let steps = [
        "at: 0s, do: register",
        "at: 100ms, do: open_session",
        "at: 200ms, do: ping",
    ];
    let mut works = simulation(&with_steps(&steps));
    run(&mut works.sim);
    let phone = node(&works, "phone-1");
    assert!(is_registered(&works.sim, phone));
    let Some(AnyNode::Phone(node)) = works.sim.node(phone) else {
        panic!("no phone");
    };
    assert_eq!(node.answered_pings(), 1);

    let lossy = with_steps(&[steps[0], "at: 0s, do: drop, for: 1s"]).replace(
        "who: phone-1, at: 0s, do: drop",
        "who: {interface: n2}, at: 0s, do: drop",
    );
    let mut lossy = simulation(&lossy);
    let mut log = Log::default();
    lossy.sim.run_until(Time::ZERO, &mut log);
    assert!(!is_ready(&lossy.sim, self::node(&lossy, "gnb-1")));
    let began = log.reports.iter().filter_map(|report| match report {
        Event::Step(StepEvent::Began { step, .. }) => Some(step.step.as_str()),
        _ => None,
    });
    assert_eq!(began.collect::<Vec<_>>(), ["s101", "s100"]);
}

/// Also for links. What would only be undone when the run stops is not.
#[test]
fn steps_at_the_same_moment_go_in_the_order_of_their_names() {
    let link = "at: 1500ms, do: delay, by: 1ms";
    let yaml = with_steps(&[
        "at: 1500ms, do: open_session",
        &format!("{link}, for: 100ms"),
        "at: 1600ms, do: close_session",
        &format!("{link}, for: 500ms"),
    ]);
    let yaml = yaml.replace(
        &format!("who: phone-1, {link}"),
        &format!("who: {{interface: n4}}, {link}"),
    );
    assert!(yaml.contains("stop:\n  at: 2s"), "{yaml}");
    let mut simulation = simulation(&yaml);
    let log = run(&mut simulation.sim);
    let said = log.reports.iter().filter_map(|report| match report {
        Event::Step(StepEvent::Began { step, .. }) => Some(format!("{} begins", step.step)),
        Event::Step(StepEvent::Undone(step)) => Some(format!("{} is undone", step.step)),
        _ => None,
    });
    let expected = [
        "join begins",
        "s100 begins",
        "s101 begins",
        "s103 begins",
        "s101 is undone",
        "s102 begins",
    ];
    assert_eq!(said.collect::<Vec<_>>(), expected);
}
