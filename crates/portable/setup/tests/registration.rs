//! A phone registers with the whole core, through the real gNB. The test plays the
//! phone, with the keys that the scenario gives it.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows it in tests, but not in what tests call"
)]

use rusty_core_amf::{self as amf, Failure};
use rusty_core_codec::{
    nas::{
        self, AuthenticationChallenge, AuthenticationFailure, AuthenticationReject,
        AuthenticationRequest, AuthenticationResponse, GmmCause, MobileIdentity, NasContainer,
        RegistrationComplete, RegistrationKind, RegistrationReject, RegistrationRequest,
        SecurityContext, SecurityModeComplete, Side, UeSecurityCapability,
    },
    ngap::{NasPdu, RrcEstablishmentCause},
    sbi::Challenge,
};
use rusty_core_crypto::{
    Milenage,
    key::{KAmf, KAusf, KSeaf, ResStar},
};
use rusty_core_gnb::{Downlink, Uplink};
use rusty_core_node::{EventKind, NodeId, Observer, RunEvent, Time};
use rusty_core_scenario::Scenario;
use rusty_core_setup::{
    AnyNode, Between, Event, Message, SimKeys, Simulation, Timer, nas_ciphering,
};
use rusty_core_sim::Sim;
use rusty_core_types::Supi;
use rusty_core_udm::Udm;

const ONE_REGISTRATION: &str = include_str!("../../../../scenarios/one-registration.yaml");
const PHONE: NodeId = NodeId::new(1000, 1);
const NETWORK: &str = "5G:mnc070.mcc999.3gppnetwork.org";
const IMSI: &str = "999700000000001";

fn supi() -> Supi {
    format!("imsi-{IMSI}").parse().unwrap()
}

/// The scenario with more lines about its phone.
fn with_phone(lines: &str) -> String {
    let line = "    gnb: gnb-1\n";
    ONE_REGISTRATION.replace(line, &format!("{line}{lines}"))
}

/// What reached the phone, what the nodes reported, and everything as text.
#[derive(Default)]
struct Log {
    received: Vec<Downlink>,
    failures: Vec<Failure>,
    all: Vec<String>,
}

impl Observer<AnyNode> for Log {
    fn event(&mut self, event: &RunEvent<'_, Message, Timer, Event>) {
        self.all.push(format!("{event:?}"));
        match event.kind {
            EventKind::Sent { to: PHONE, message } => {
                if let Message::Downlink(downlink) = message.with_keys() {
                    self.received.push(downlink.clone());
                }
            }
            EventKind::Reported(Event::Amf(amf::Event::NotRegistered { reason, .. })) => {
                self.failures.push(*reason);
            }
            _ => {}
        }
    }
}

impl Log {
    fn nas(&self) -> &[u8] {
        match self.received.first() {
            Some(Downlink::Nas(NasPdu(octets))) => octets,
            other => panic!("no NAS message but {other:?}"),
        }
    }

    fn plain(&self) -> nas::Message {
        nas::Message::decode(self.nas()).unwrap()
    }

    fn assert_refused(&self, message: impl Into<nas::Message>) {
        assert_eq!(self.plain(), message.into());
        assert_eq!(self.received[1..], [Downlink::Release]);
    }
}

/// The core, and what the scenario says about the phone.
struct Core {
    sim: Sim<AnyNode, Between>,
    amf: NodeId,
    udm: NodeId,
    gnb: NodeId,
    scenario: Scenario,
}

impl Core {
    /// `phone` are more lines about the phone. The simulated phone of the scenario does
    /// nothing, because time stands still. The test takes its place.
    fn new(phone: &str) -> Self {
        let scenario = Scenario::parse(&with_phone(phone)).unwrap();
        let Simulation { sim, names, .. } = Simulation::new(&scenario).unwrap();
        let named = |name| *names.iter().find(|(_, other)| *other == name).unwrap().0;
        let mut core = Self {
            sim,
            amf: named("amf"),
            udm: named("udm"),
            gnb: named("gnb-1"),
            scenario,
        };
        core.run();
        core
    }

    fn run(&mut self) -> Log {
        let mut log = Log::default();
        self.sim.run_until(self.sim.now(), &mut log);
        log
    }

    fn send(&mut self, uplink: Uplink) -> Log {
        let message = Message::Uplink(uplink);
        self.sim.send(PHONE, self.gnb, message, &mut ());
        self.run()
    }

    fn connect(&mut self) -> Log {
        self.send(Uplink::Connect {
            cause: RrcEstablishmentCause::MoSignalling,
            s_tmsi: None,
            nas: NasPdu(encoded(request())),
            attempt: None,
            can_use_two: false,
        })
    }

    fn say(&mut self, octets: Vec<u8>) -> Log {
        self.send(Uplink::Nas(NasPdu(octets)))
    }

    fn amf(&self) -> &amf::Amf {
        match self.sim.node(self.amf) {
            Some(AnyNode::Amf(amf)) => amf,
            _ => panic!("no AMF"),
        }
    }

    fn udm(&self) -> &Udm {
        match self.sim.node(self.udm) {
            Some(AnyNode::Udm(udm)) => udm,
            _ => panic!("no UDM"),
        }
    }

    /// The phone answers the challenge like a real one (TS 33.501 §6.1.3.2.0). Returns
    /// its side of the protection, or `None` if it does not trust the challenge.
    fn answer(&self, challenge: &nas::Message) -> Option<(nas::Message, SecurityContext)> {
        let nas::Message::AuthenticationRequest(AuthenticationRequest {
            challenge: AuthenticationChallenge::FiveGAka(Challenge { rand, autn }),
            abba,
            ..
        }) = challenge
        else {
            panic!("unexpected {challenge:?}");
        };
        let SimKeys { k, opc } = SimKeys::derive(self.scenario.seed, supi());
        let sim = Milenage::new(&k, &opc);
        let hidden: [u8; 6] = autn[..6].try_into().unwrap();
        let sqn = sim.f5(rand).mask(hidden);
        if sim.f1(rand, sqn, [autn[6], autn[7]]).as_bytes() != &autn[8..] {
            return None;
        }
        let (ck, ik) = (sim.f3(rand), sim.f4(rand));
        let res = sim.f2(rand);
        let res_star = ResStar::derive(&ck, &ik, NETWORK, rand, &res).unwrap();
        let k_ausf = KAusf::derive(&ck, &ik, NETWORK, hidden).unwrap();
        let k_seaf = KSeaf::derive(&k_ausf, NETWORK).unwrap();
        let k_amf = KAmf::derive(&k_seaf, IMSI, abba).unwrap();
        let res_star = *res_star.as_bytes();
        let ciphering = nas_ciphering(&self.scenario);
        let security = SecurityContext::new(Side::Phone, &k_amf, ciphering);
        Some((AuthenticationResponse::ResStar(res_star).into(), security))
    }

    /// Registers the phone. Returns what the core did.
    fn register(&mut self) -> Vec<String> {
        let mut logs = vec![self.connect()];
        let (answer, mut phone) = self.answer(&logs[0].plain()).unwrap();
        logs.push(self.say(encoded(answer)));
        let command = phone.open(logs[1].nas());
        assert!(matches!(command, Ok(nas::Message::SecurityModeCommand(_))));

        let complete = SecurityModeComplete {
            container: Some(NasContainer(encoded(request()))),
        };
        logs.push(self.say(phone.protect(&complete.into()).unwrap()));
        let Ok(nas::Message::RegistrationAccept(accept)) = phone.open(logs[2].nas()) else {
            panic!("not accepted");
        };
        assert_eq!(
            accept.allowed_slices,
            Some(self.scenario.network.slices.clone())
        );

        logs.push(self.say(phone.protect(&RegistrationComplete.into()).unwrap()));
        let registration = self.amf().registration(supi()).unwrap();
        assert_eq!(Some(registration.guti), accept.guti);
        logs.into_iter().flat_map(|log| log.all).collect()
    }
}

fn request() -> RegistrationRequest {
    RegistrationRequest {
        kind: RegistrationKind::Initial,
        follow_on: false,
        key_set: None,
        identity: MobileIdentity::Suci("suci-0-999-70-0-0-0-0000000001".parse().unwrap()),
        security_capability: Some(UeSecurityCapability::nr(0xA0, 0x20)),
        requested_slices: None,
        reads_extended_refusals: false,
        sessions: None,
        container: None,
    }
}

fn encoded(message: impl Into<nas::Message>) -> Vec<u8> {
    message.into().encode().unwrap()
}

#[test]
fn a_phone_registers_with_a_suci() {
    let mut core = Core::new("");
    core.register();
    let guami = Some("999-70-010041".parse().unwrap());
    assert_eq!(core.udm().serving_amf(supi()), guami);
}

#[test]
fn a_phone_with_a_wrong_key_is_refused() {
    let mut core = Core::new("    subscription: wrong_key\n");
    let challenge = core.connect().plain();
    assert!(core.answer(&challenge).is_none());

    let cause = GmmCause::MacFailure;
    let log = core.say(encoded(AuthenticationFailure { cause, auts: None }));

    log.assert_refused(AuthenticationReject::default());
    assert_eq!(log.failures, [Failure::Authentication]);
    assert_eq!(core.amf().connected_phones(), 0);
    let network = NETWORK.parse().unwrap();
    let recorded = core.udm().last_authentication(supi(), network);
    assert!(!recorded.unwrap().success);
}

/// A phone that has the wrong key and does not notice, or pretends not to.
#[test]
fn a_phone_that_guesses_the_answer_is_refused() {
    let mut core = Core::new("");
    core.connect();
    let guess = AuthenticationResponse::ResStar([0; 16]);
    let log = core.say(encoded(guess));
    log.assert_refused(AuthenticationReject::default());
    assert_eq!(core.amf().connected_phones(), 0);
}

#[test]
fn an_unknown_phone_is_refused() {
    let mut core = Core::new("    subscription: unknown\n");
    let log = core.connect();
    let cause = GmmCause::IllegalUe;
    log.assert_refused(RegistrationReject::new(cause));
    assert_eq!(log.failures, [Failure::Rejected(cause)]);
    assert_eq!(core.amf().connected_phones(), 0);
}

#[test]
fn a_phone_can_register_again_from_the_start() {
    let mut core = Core::new("");
    core.register();
    let first = core.amf().registration(supi()).unwrap().guti;
    core.register();
    assert_ne!(core.amf().registration(supi()).unwrap().guti, first);
    assert_eq!(core.amf().connected_phones(), 1);
}

#[test]
fn the_same_registration_happens_the_same_way() {
    let [first, second] = [(); 2].map(|()| Core::new("").register());
    assert_eq!(first, second);
}

/// What the gNB sent to the old connections is still on its way when the phones connect again.
#[test]
fn phones_that_register_again_do_not_answer_old_messages() {
    const TRAFFIC: &str = include_str!("../../../../scenarios/traffic.yaml");
    // How long the radio takes, and when the phones register again, in milliseconds after they did first.
    for (delay, again) in [(4, 3), (50, 10), (50, 80), (50, 130)] {
        let steps = format!(
            "timeline:\n  slow: {{at: 0s, do: delay, by: {delay}ms, who: {{interface: radio}}}}\n  \
             again: {{at: {}ms, who: cameras, do: register}}",
            1000 + again
        );
        let yaml = TRAFFIC.replace("timeline:", &steps);
        let scenario = Scenario::parse(&yaml).unwrap();
        let mut simulation = Simulation::new(&scenario).unwrap();
        let mut log = Log::default();
        simulation
            .sim
            .run_until(Time::from_nanos(8_000_000_000), &mut log);
        // The core gives up what the phones have dropped, and nothing else.
        let others = log.failures.iter();
        let others: Vec<_> = others
            .filter(|failure| !matches!(failure, Failure::ConnectionLost(_)))
            .collect();
        assert!(others.is_empty(), "{delay} ms, {again} ms: {others:?}");
        let heard = |event: &&String| event.contains("Heard(1)");
        assert!(log.all.iter().any(|event| heard(&event)));
        let mut nodes = simulation.sim.nodes();
        assert!(nodes.all(|(_, node)| match node {
            AnyNode::Phone(phone) => phone.is_registered(),
            _ => true,
        }));
    }
}
